//! The native window: custom frame (no OS title bar, DWM shadow and snap
//! layouts kept), DPI, input translation and the message loop.
//!
//! The app implements [`Handler`]. It lives in a thread-local RefCell; the
//! window procedure borrows it per message. Anything that runs a nested
//! message loop (file dialogs, DestroyWindow, SetWindowPos...) is queued
//! with [`defer`] and runs after the borrow is released.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::Ime::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::gfx::Rect;

pub const COPYDATA_OPEN: usize = 0x4E50_5253; // 'NPRS'
const WM_APP_REPAINT: u32 = WM_APP + 1;
const WM_APP_WAKE: u32 = WM_APP + 2;

/// Lets a background thread nudge the UI thread (`Event::Wake`): results
/// from git, diffs and agents are drained from channels on wake.
#[derive(Clone, Copy)]
pub struct Waker(isize);

impl Waker {
    pub fn new(hwnd: HWND) -> Waker {
        Waker(hwnd.0 as isize)
    }

    pub fn wake(&self) {
        unsafe {
            let _ = PostMessageW(Some(HWND(self.0 as _)), WM_APP_WAKE, WPARAM(0), LPARAM(0));
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Mods {
    fn now() -> Self {
        let down = |vk: VIRTUAL_KEY| unsafe { GetKeyState(vk.0 as i32) } < 0;
        Mods { ctrl: down(VK_CONTROL), shift: down(VK_SHIFT), alt: down(VK_MENU) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Debug)]
#[allow(dead_code)] // full event data, not every field is consumed
pub enum Event {
    MouseDown { x: f32, y: f32, button: Button, mods: Mods, clicks: u32 },
    MouseUp { x: f32, y: f32, button: Button, mods: Mods },
    MouseMove { x: f32, y: f32, mods: Mods },
    MouseLeave,
    Wheel { x: f32, y: f32, dx: f32, dy: f32, mods: Mods },
    Key { vk: u16, mods: Mods },
    Char(char),
    Resize { w: f32, h: f32, pw: u32, ph: u32 },
    Dpi(f32),
    Timer(usize),
    Focus(bool),
    Files(Vec<PathBuf>),
    /// Window close requested (X, Alt+F4, taskbar). Return true to close.
    CloseRequested,
    /// Windows is shutting down / logging off: persist everything now.
    SessionEnding,
    /// Alt pressed and released alone (show the menu strip).
    AltTap,
    /// A background thread has results (see [`Waker`]).
    Wake,
}

/// What the app says is under a point, for non-client hit testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Client,
    Caption,
    Min,
    Max,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cursor {
    Arrow,
    IBeam,
    SizeWE,
    Hand,
}

pub trait Handler: Any {
    /// Returns true when the event was consumed.
    fn event(&mut self, host: &mut Host, ev: Event) -> bool;
    fn paint(&mut self, host: &mut Host);
    fn hit(&self, x: f32, y: f32) -> Hit;
    fn cursor(&self, x: f32, y: f32) -> Cursor;
    fn ime_rect(&mut self) -> Option<Rect>;
}

/// Window services available to the handler while it runs.
pub struct Host {
    pub hwnd: HWND,
    pub dpi: f32,
    pub active: bool,
    pub nc_hover: Option<Hit>,
    pub nc_pressed: Option<Hit>,
    high_surrogate: Option<u16>,
    alt_alone: bool,
    last_click: Option<(Instant, i32, i32, Button, u32)>,
    tracking_leave: bool,
}

impl Host {
    pub fn scale(&self) -> f32 {
        self.dpi / 96.0
    }

    pub fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    pub fn set_title(&self, title: &str) {
        let wide: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(wide.as_ptr()));
        }
    }

    pub fn set_timer(&self, id: usize, ms: u32) {
        unsafe {
            SetTimer(Some(self.hwnd), id, ms, None);
        }
    }

    pub fn kill_timer(&self, id: usize) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), id);
        }
    }

    pub fn capture(&self) {
        unsafe {
            SetCapture(self.hwnd);
        }
    }

    pub fn release_capture(&self) {
        unsafe {
            let _ = ReleaseCapture();
        }
    }

    pub fn is_maximized(&self) -> bool {
        unsafe { IsZoomed(self.hwnd).as_bool() }
    }

    /// Ask to close (goes through CloseRequested again).
    pub fn request_close(&self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    /// Close unconditionally.
    pub fn destroy(&self) {
        let hwnd = self.hwnd;
        defer(move || unsafe {
            let _ = DestroyWindow(hwnd);
        });
    }

    /// The real cursor position in client DIPs (may be outside the client).
    pub fn cursor_client(&self) -> Option<(f32, f32)> {
        let mut pt = POINT::default();
        unsafe {
            GetCursorPos(&mut pt).ok()?;
            let _ = ScreenToClient(self.hwnd, &mut pt);
        }
        let s = self.scale();
        Some((pt.x as f32 / s, pt.y as f32 / s))
    }

    pub fn bring_to_front(&self) {
        let hwnd = self.hwnd;
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

thread_local! {
    static STATE: RefCell<Option<(Box<dyn Handler>, Host)>> = const { RefCell::new(None) };
    static DEFERRED: RefCell<VecDeque<Box<dyn FnOnce()>>> = RefCell::new(VecDeque::new());
    static DRAINING: Cell<bool> = const { Cell::new(false) };
    static REPAINT_POSTED: Cell<bool> = const { Cell::new(false) };
}

/// Queue work to run once the current message's borrow is released.
pub fn defer(f: impl FnOnce() + 'static) {
    DEFERRED.with(|d| d.borrow_mut().push_back(Box::new(f)));
}

fn drain_deferred() {
    if DRAINING.with(|d| d.replace(true)) {
        return;
    }
    loop {
        let next = DEFERRED.with(|d| d.borrow_mut().pop_front());
        match next {
            Some(f) => f(),
            None => break,
        }
    }
    DRAINING.with(|d| d.set(false));
}

/// Run `f` with the handler if it is free; None if absent or busy.
fn dispatch<R>(f: impl FnOnce(&mut dyn Handler, &mut Host) -> R) -> Option<R> {
    STATE.with(|s| {
        let mut guard = s.try_borrow_mut().ok()?;
        let (handler, host) = guard.as_mut()?;
        Some(f(handler.as_mut(), host))
    })
}

fn hinstance() -> HINSTANCE {
    unsafe { GetModuleHandleW(None).map(|m| HINSTANCE(m.0)).unwrap_or_default() }
}

pub fn class_name(instance: &str) -> Vec<u16> {
    format!("NotepadRs.Window{instance}").encode_utf16().chain(Some(0)).collect()
}

/// Create the (hidden) main window.
pub fn create(class: &[u16], bg: u32, placement: Option<WINDOWPLACEMENT>) -> HWND {
    unsafe {
        let hinst = hinstance();
        let icon = LoadIconW(Some(hinst), PCWSTR(1 as _)).unwrap_or_default();
        let brush = CreateSolidBrush(COLORREF(((bg & 0xFF) << 16) | (bg & 0xFF00) | ((bg >> 16) & 0xFF)));
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hIcon: icon,
            hIconSm: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: brush,
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class.as_ptr()),
            w!("notepad-rs"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            None,
            Some(hinst),
            None,
        )
        .expect("CreateWindowExW");
        // Square corners, dark caption colors, a 1px border in our color.
        let square: u32 = 1; // DWMWCP_DONOTROUND
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &square as *const _ as _, 4);
        if let Some(p) = placement {
            let mut p = p;
            p.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
            if p.showCmd == SW_SHOWMINIMIZED.0 as u32 {
                p.showCmd = SW_SHOWNORMAL.0 as u32;
            }
            let shown = p.showCmd;
            p.showCmd = SW_HIDE.0 as u32;
            let _ = SetWindowPlacement(hwnd, &p);
            PLACEMENT.with(|c| c.set(Some(shown)));
        } else {
            let dpi = GetDpiForWindow(hwnd) as i32;
            let (w, h) = (1100 * dpi / 96, 720 * dpi / 96);
            let _ = SetWindowPos(hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        // Recompute the frame with our WM_NCCALCSIZE.
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        DragAcceptFiles(hwnd, true);
        hwnd
    }
}

thread_local! {
    static PLACEMENT: Cell<Option<u32>> = const { Cell::new(None) };
}

pub fn set_border_color(hwnd: HWND, rgb_hex: u32, dark: bool) {
    unsafe {
        let colorref = ((rgb_hex & 0xFF) << 16) | (rgb_hex & 0xFF00) | ((rgb_hex >> 16) & 0xFF);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &colorref as *const _ as _, 4);
        let dark_flag: i32 = dark as i32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark_flag as *const _ as _, 4);
    }
}

pub fn dpi_of(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd).max(96) as f32 }
}

pub fn install(handler: Box<dyn Handler>, hwnd: HWND) {
    let host = Host {
        hwnd,
        dpi: dpi_of(hwnd),
        active: true,
        nc_hover: None,
        nc_pressed: None,
        high_surrogate: None,
        alt_alone: false,
        last_click: None,
        tracking_leave: false,
    };
    STATE.with(|s| *s.borrow_mut() = Some((handler, host)));
}

/// WM_SIZE fired during CreateWindow before the handler was installed:
/// replay the current client size.
pub fn send_initial_size(hwnd: HWND) {
    let mut rc = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    let (pw, ph) = ((rc.right - rc.left).max(1) as u32, (rc.bottom - rc.top).max(1) as u32);
    let s = dpi_of(hwnd) / 96.0;
    handle(hwnd, Event::Resize { w: pw as f32 / s, h: ph as f32 / s, pw, ph });
}

pub fn show(hwnd: HWND) {
    let cmd = PLACEMENT.with(|c| c.get()).unwrap_or(SW_SHOWNORMAL.0 as u32);
    unsafe {
        let _ = ShowWindow(hwnd, SHOW_WINDOW_CMD(cmd as i32));
        let _ = UpdateWindow(hwnd);
    }
}

pub fn placement(hwnd: HWND) -> Option<WINDOWPLACEMENT> {
    let mut p = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    unsafe { GetWindowPlacement(hwnd, &mut p).ok().map(|_| p) }
}

pub fn run_loop() {
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    STATE.with(|s| s.borrow_mut().take());
}

fn lparam_xy(lparam: LPARAM) -> (i32, i32) {
    ((lparam.0 & 0xFFFF) as i16 as i32, ((lparam.0 >> 16) & 0xFFFF) as i16 as i32)
}

fn frame_thickness(dpi: u32) -> i32 {
    unsafe { GetSystemMetricsForDpi(SM_CXFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi) }
}

fn mouse_event(hwnd: HWND, msg: u32, lparam: LPARAM) -> Option<Event> {
    let (px, py) = lparam_xy(lparam);
    let mods = Mods::now();
    let result = dispatch(|_, host| {
        let s = host.scale();
        let (x, y) = (px as f32 / s, py as f32 / s);
        let button = match msg {
            WM_LBUTTONDOWN | WM_LBUTTONUP => Button::Left,
            WM_RBUTTONDOWN | WM_RBUTTONUP => Button::Right,
            WM_MBUTTONDOWN | WM_MBUTTONUP => Button::Middle,
            _ => Button::Left,
        };
        match msg {
            WM_MOUSEMOVE => {
                if !host.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe {
                        let _ = TrackMouseEvent(&mut tme);
                    }
                    host.tracking_leave = true;
                }
                if host.nc_hover.take().is_some() {
                    host.invalidate();
                }
                Event::MouseMove { x, y, mods }
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
                // Alt+drag (column select) is not an Alt tap.
                host.alt_alone = false;
                let now = Instant::now();
                let dbl_ms = unsafe { GetDoubleClickTime() } as u128;
                let (cx, cy) = unsafe { (GetSystemMetrics(SM_CXDOUBLECLK), GetSystemMetrics(SM_CYDOUBLECLK)) };
                let clicks = match host.last_click {
                    Some((t, lx, ly, b, n))
                        if b == button
                            && now.duration_since(t).as_millis() <= dbl_ms
                            && (px - lx).abs() <= cx / 2
                            && (py - ly).abs() <= cy / 2 =>
                    {
                        if n >= 3 { 1 } else { n + 1 }
                    }
                    _ => 1,
                };
                host.last_click = Some((now, px, py, button, clicks));
                Event::MouseDown { x, y, button, mods, clicks }
            }
            _ => Event::MouseUp { x, y, button, mods },
        }
    });
    result
}

fn handle(_hwnd: HWND, ev: Event) -> bool {
    dispatch(|h, host| h.event(host, ev)).unwrap_or(false)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let result = wndproc_inner(hwnd, msg, wparam, lparam);
    drain_deferred();
    result
}

unsafe fn wndproc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCCALCSIZE if wparam.0 != 0 => {
            // Client area = whole window (no OS caption). When maximized the
            // window overhangs the monitor by the frame, so inset by it.
            if IsZoomed(hwnd).as_bool() {
                let params = &mut *(lparam.0 as *mut NCCALCSIZE_PARAMS);
                let pad = frame_thickness(GetDpiForWindow(hwnd));
                let r = &mut params.rgrc[0];
                r.left += pad;
                r.top += pad;
                r.right -= pad;
                r.bottom -= pad;
            }
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let (sx, sy) = lparam_xy(lparam);
            let mut pt = POINT { x: sx, y: sy };
            let _ = ScreenToClient(hwnd, &mut pt);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let dpi = GetDpiForWindow(hwnd);
            if !IsZoomed(hwnd).as_bool() {
                let b = frame_thickness(dpi).max(4);
                let top_b = (4 * dpi as i32 / 96).max(2);
                let left = pt.x < b;
                let right = pt.x >= rc.right - b;
                let top = pt.y < top_b;
                let bottom = pt.y >= rc.bottom - b;
                let code = match (top, bottom, left, right) {
                    (true, _, true, _) => Some(HTTOPLEFT),
                    (true, _, _, true) => Some(HTTOPRIGHT),
                    (_, true, true, _) => Some(HTBOTTOMLEFT),
                    (_, true, _, true) => Some(HTBOTTOMRIGHT),
                    (true, _, _, _) => Some(HTTOP),
                    (_, true, _, _) => Some(HTBOTTOM),
                    (_, _, true, _) => Some(HTLEFT),
                    (_, _, _, true) => Some(HTRIGHT),
                    _ => None,
                };
                if let Some(c) = code {
                    return LRESULT(c as isize);
                }
            }
            let s = dpi as f32 / 96.0;
            let hit = dispatch(|h, _| h.hit(pt.x as f32 / s, pt.y as f32 / s)).unwrap_or(Hit::Client);
            LRESULT(match hit {
                Hit::Client => HTCLIENT,
                Hit::Caption => HTCAPTION,
                Hit::Min => HTMINBUTTON,
                Hit::Max => HTMAXBUTTON,
                Hit::Close => HTCLOSE,
            } as isize)
        }
        WM_NCMOUSEMOVE => {
            let hit = match wparam.0 as u32 {
                HTMINBUTTON => Some(Hit::Min),
                HTMAXBUTTON => Some(Hit::Max),
                HTCLOSE => Some(Hit::Close),
                _ => None,
            };
            dispatch(|h, host| {
                if host.nc_hover != hit {
                    host.nc_hover = hit;
                    host.invalidate();
                }
                if !host.tracking_leave || hit.is_some() {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE | TME_NONCLIENT,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    host.tracking_leave = false;
                }
                // The left resize border is still "the left edge" to the app
                // (the hidden rail reveals there): forward it as a move.
                if matches!(wparam.0 as u32, HTLEFT | HTTOPLEFT | HTBOTTOMLEFT) {
                    let (sx, sy) = lparam_xy(lparam);
                    let mut pt = POINT { x: sx, y: sy };
                    let _ = ScreenToClient(hwnd, &mut pt);
                    let s = host.scale();
                    h.event(host, Event::MouseMove { x: (pt.x as f32 / s).max(0.0), y: pt.y as f32 / s, mods: Mods::now() });
                } else {
                    h.event(host, Event::MouseLeave);
                }
            });
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_NCMOUSELEAVE => {
            dispatch(|_, host| {
                host.nc_hover = None;
                host.nc_pressed = None;
                host.invalidate();
            });
            LRESULT(0)
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if matches!(wparam.0 as u32, HTMINBUTTON | HTMAXBUTTON | HTCLOSE) => {
            let hit = match wparam.0 as u32 {
                HTMINBUTTON => Hit::Min,
                HTMAXBUTTON => Hit::Max,
                _ => Hit::Close,
            };
            dispatch(|_, host| {
                host.nc_pressed = Some(hit);
                host.invalidate();
            });
            LRESULT(0)
        }
        WM_NCLBUTTONUP if matches!(wparam.0 as u32, HTMINBUTTON | HTMAXBUTTON | HTCLOSE) => {
            let hit = match wparam.0 as u32 {
                HTMINBUTTON => Hit::Min,
                HTMAXBUTTON => Hit::Max,
                _ => Hit::Close,
            };
            let pressed = dispatch(|_, host| {
                let p = host.nc_pressed.take();
                host.invalidate();
                p
            })
            .flatten();
            if pressed == Some(hit) {
                match hit {
                    Hit::Min => {
                        let _ = ShowWindow(hwnd, SW_MINIMIZE);
                    }
                    Hit::Max => {
                        let cmd = if IsZoomed(hwnd).as_bool() { SW_RESTORE } else { SW_MAXIMIZE };
                        let _ = ShowWindow(hwnd, cmd);
                    }
                    _ => {
                        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = ScreenToClient(hwnd, &mut pt);
            let s = GetDpiForWindow(hwnd) as f32 / 96.0;
            let cursor = dispatch(|h, _| h.cursor(pt.x as f32 / s, pt.y as f32 / s)).unwrap_or(Cursor::Arrow);
            let id = match cursor {
                Cursor::Arrow => IDC_ARROW,
                Cursor::IBeam => IDC_IBEAM,
                Cursor::SizeWE => IDC_SIZEWE,
                Cursor::Hand => IDC_HAND,
            };
            SetCursor(LoadCursorW(None, id).ok());
            LRESULT(1)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            let painted = dispatch(|h, host| h.paint(host)).is_some();
            let _ = EndPaint(hwnd, &ps);
            if !painted && !REPAINT_POSTED.with(|r| r.replace(true)) {
                let _ = PostMessageW(Some(hwnd), WM_APP_REPAINT, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_APP_REPAINT => {
            REPAINT_POSTED.with(|r| r.set(false));
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            let (pw, ph) = ((lparam.0 & 0xFFFF) as u32, ((lparam.0 >> 16) & 0xFFFF) as u32);
            let s = GetDpiForWindow(hwnd) as f32 / 96.0;
            handle(hwnd, Event::Resize { w: pw as f32 / s, h: ph as f32 / s, pw, ph });
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xFFFF) as f32;
            dispatch(|h, host| {
                host.dpi = dpi;
                h.event(host, Event::Dpi(dpi))
            });
            let r = &*(lparam.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let info = &mut *(lparam.0 as *mut MINMAXINFO);
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            info.ptMinTrackSize = POINT { x: 420 * dpi / 96, y: 260 * dpi / 96 };
            LRESULT(0)
        }
        WM_MOUSEMOVE | WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP => {
            if let Some(ev) = mouse_event(hwnd, msg, lparam) {
                if matches!(ev, Event::MouseDown { .. }) {
                    let _ = SetFocus(Some(hwnd));
                }
                handle(hwnd, ev);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            dispatch(|h, host| {
                host.tracking_leave = false;
                h.event(host, Event::MouseLeave)
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let (sx, sy) = lparam_xy(lparam);
            let mut pt = POINT { x: sx, y: sy };
            let _ = ScreenToClient(hwnd, &mut pt);
            let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32 / 120.0;
            let s = GetDpiForWindow(hwnd) as f32 / 96.0;
            let (dx, dy) = if msg == WM_MOUSEWHEEL { (0.0, delta) } else { (delta, 0.0) };
            handle(hwnd, Event::Wheel { x: pt.x as f32 / s, y: pt.y as f32 / s, dx, dy, mods: Mods::now() });
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u16;
            let repeat = lparam.0 & (1 << 30) != 0;
            if !repeat {
                dispatch(|_, host| host.alt_alone = vk == VK_MENU.0);
            }
            if vk == VK_MENU.0 {
                return LRESULT(0);
            }
            let handled = handle(hwnd, Event::Key { vk, mods: Mods::now() });
            if handled {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_SYSKEYUP | WM_KEYUP if wparam.0 as u16 == VK_MENU.0 => {
            let alone = dispatch(|_, host| std::mem::replace(&mut host.alt_alone, false)).unwrap_or(false);
            if alone {
                handle(hwnd, Event::AltTap);
            }
            LRESULT(0)
        }
        WM_SYSCHAR => {
            // Alt+<key> combos: swallow (no beep) except Alt+Space (system menu).
            if wparam.0 == ' ' as usize {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            } else {
                LRESULT(0)
            }
        }
        WM_SYSCOMMAND if (wparam.0 & 0xFFF0) as u32 == SC_KEYMENU && lparam.0 == 0 => LRESULT(0),
        WM_CHAR => {
            let unit = wparam.0 as u16;
            let ch = dispatch(|_, host| {
                if (0xD800..0xDC00).contains(&unit) {
                    host.high_surrogate = Some(unit);
                    None
                } else if (0xDC00..0xE000).contains(&unit) {
                    let high = host.high_surrogate.take()?;
                    char::decode_utf16([high, unit]).next()?.ok()
                } else {
                    char::from_u32(unit as u32)
                }
            })
            .flatten();
            if let Some(c) = ch {
                if !c.is_control() {
                    handle(hwnd, Event::Char(c));
                }
            }
            LRESULT(0)
        }
        WM_IME_STARTCOMPOSITION => {
            let rect = dispatch(|h, host| h.ime_rect().map(|r| (r, host.scale()))).flatten();
            if let Some((r, s)) = rect {
                let himc = ImmGetContext(hwnd);
                let form = COMPOSITIONFORM {
                    dwStyle: CFS_POINT,
                    ptCurrentPos: POINT { x: (r.x * s) as i32, y: (r.y * s) as i32 },
                    rcArea: RECT::default(),
                };
                let _ = ImmSetCompositionWindow(himc, &form);
                let cand = CANDIDATEFORM {
                    dwIndex: 0,
                    dwStyle: CFS_CANDIDATEPOS,
                    ptCurrentPos: POINT { x: (r.x * s) as i32, y: ((r.y + r.h) * s) as i32 },
                    rcArea: RECT::default(),
                };
                let _ = ImmSetCandidateWindow(himc, &cand);
                let _ = ImmReleaseContext(hwnd, himc);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER => {
            handle(hwnd, Event::Timer(wparam.0));
            LRESULT(0)
        }
        WM_APP_WAKE => {
            handle(hwnd, Event::Wake);
            LRESULT(0)
        }
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) as u32 != WA_INACTIVE;
            dispatch(|h, host| {
                host.active = active;
                host.invalidate();
                h.event(host, Event::Focus(active))
            });
            LRESULT(0)
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            handle(hwnd, Event::Focus(msg == WM_SETFOCUS));
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as _);
            let count = DragQueryFileW(hdrop, u32::MAX, None);
            let mut paths = Vec::new();
            for i in 0..count {
                let len = DragQueryFileW(hdrop, i, None) as usize;
                let mut buf = vec![0u16; len + 1];
                DragQueryFileW(hdrop, i, Some(&mut buf));
                paths.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
            }
            DragFinish(hdrop);
            handle(hwnd, Event::Files(paths));
            LRESULT(0)
        }
        WM_COPYDATA => {
            let cds = &*(lparam.0 as *const COPYDATASTRUCT);
            if cds.dwData != COPYDATA_OPEN {
                return LRESULT(0);
            }
            let units = std::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2);
            let text = String::from_utf16_lossy(units);
            let paths: Vec<PathBuf> = text.split('\n').filter(|l| !l.is_empty()).map(PathBuf::from).collect();
            // Defer: opening files may show prompts; reply to the sender first.
            defer(move || {
                dispatch(|h, host| {
                    h.event(host, Event::Files(paths));
                    host.bring_to_front();
                });
            });
            LRESULT(1)
        }
        WM_CLOSE => {
            if handle(hwnd, Event::CloseRequested) {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_QUERYENDSESSION => {
            handle(hwnd, Event::SessionEnding);
            LRESULT(1)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
