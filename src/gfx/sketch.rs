//! Hand-drawn icons: polylines on a 16-unit grid, each segment rendered as
//! a cubic Bézier with a small perpendicular wobble and round caps. The
//! wobble is seeded per icon/stroke, so icons look inked but never shimmer.

use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows_numerics::Vector2;

use super::{Color, Gfx, Rect};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    Close,
    Minimize,
    Maximize,
    Restore,
    Plus,
    Search,
    Files,
    Split,
    ChevronDown,
    ChevronUp,
    Robot,
    Trash,
    ChevronRight,
    ArrowUp,
    ArrowDown,
    Check,
    Replace,
    Folder,
    Pin,
    Eye,
    File,
    FolderOpen,
    Branch,
    Spark,
    Copy,
    Terminal,
    Pencil,
    Clock,
}

type Stroke = &'static [(f32, f32)];

fn strokes(icon: Icon) -> Vec<Vec<(f32, f32)>> {
    let s = |pts: Stroke| pts.to_vec();
    match icon {
        Icon::Close => vec![s(&[(4.0, 4.0), (12.0, 12.2)]), s(&[(12.2, 4.0), (4.0, 12.0)])],
        Icon::Minimize => vec![s(&[(3.5, 8.6), (12.5, 8.4)])],
        Icon::Maximize => vec![s(&[(4.0, 4.2), (12.0, 4.0), (12.1, 12.0), (4.0, 12.1), (4.0, 4.2)])],
        Icon::Restore => vec![
            s(&[(6.0, 5.6), (6.0, 3.2), (13.0, 3.0), (13.1, 10.0), (10.6, 10.1)]),
            s(&[(3.0, 6.0), (10.2, 5.9), (10.3, 13.0), (3.0, 13.1), (3.0, 6.0)]),
        ],
        Icon::Plus => vec![s(&[(8.0, 3.0), (8.1, 13.0)]), s(&[(3.0, 8.1), (13.0, 7.9)])],
        Icon::Search => {
            let mut circle = Vec::new();
            for k in 0..=10 {
                let a = k as f32 / 10.0 * std::f32::consts::TAU + 0.4;
                circle.push((7.0 + 4.2 * a.cos(), 7.0 + 4.2 * a.sin()));
            }
            vec![circle, s(&[(10.2, 10.3), (13.6, 13.6)])]
        }
        Icon::Files => vec![
            s(&[(3.0, 4.4), (13.0, 4.6)]),
            s(&[(3.0, 8.1), (12.0, 7.9)]),
            s(&[(3.0, 11.7), (9.5, 11.6)]),
        ],
        Icon::Split => vec![s(&[(2.6, 3.2), (13.4, 3.0), (13.5, 13.0), (2.6, 13.1), (2.6, 3.2)]), s(&[(8.0, 3.2), (8.1, 13.0)])],
        Icon::ChevronDown => vec![s(&[(4.0, 6.2), (8.0, 10.2), (12.0, 6.0)])],
        Icon::ChevronUp => vec![s(&[(4.0, 10.0), (8.0, 6.0), (12.0, 10.2)])],
        Icon::ChevronRight => vec![s(&[(6.2, 4.0), (10.2, 8.0), (6.0, 12.0)])],
        Icon::ArrowUp => vec![s(&[(8.0, 13.0), (8.1, 3.4)]), s(&[(4.2, 7.0), (8.1, 3.2), (11.8, 7.2)])],
        Icon::ArrowDown => vec![s(&[(8.0, 3.0), (7.9, 12.6)]), s(&[(4.2, 9.0), (7.9, 12.8), (11.8, 8.8)])],
        Icon::Check => vec![s(&[(3.4, 8.6), (6.6, 11.8), (12.8, 4.4)])],
        Icon::Replace => vec![
            s(&[(3.0, 6.0), (11.0, 6.0)]),
            s(&[(8.6, 3.6), (11.2, 6.0), (8.6, 8.4)]),
            s(&[(13.0, 10.4), (5.0, 10.4)]),
            s(&[(7.4, 8.0), (4.8, 10.4), (7.4, 12.8)]),
        ],
        Icon::Pin => vec![
            s(&[(5.4, 2.6), (10.6, 2.4)]),
            s(&[(6.6, 2.6), (6.2, 7.4), (4.0, 9.6), (12.0, 9.5), (9.8, 7.4), (9.4, 2.5)]),
            s(&[(8.0, 9.6), (8.1, 14.0)]),
        ],
        Icon::Eye => {
            let (mut top, mut bottom, mut pupil) = (Vec::new(), Vec::new(), Vec::new());
            for k in 0..=8 {
                let f = k as f32 / 8.0;
                let lift = 4.4 * (std::f32::consts::PI * f).sin();
                top.push((1.8 + 12.4 * f, 8.0 - lift));
                bottom.push((1.8 + 12.4 * f, 8.0 + lift));
            }
            for k in 0..=9 {
                let a = k as f32 / 9.0 * std::f32::consts::TAU;
                pupil.push((8.0 + 2.1 * a.cos(), 8.0 + 2.1 * a.sin()));
            }
            vec![top, bottom, pupil]
        }
        Icon::Copy => vec![
            s(&[(5.6, 5.4), (13.0, 5.5), (12.9, 13.6), (5.5, 13.5), (5.6, 5.4)]),
            s(&[(3.2, 10.6), (3.1, 2.6), (10.6, 2.7)]),
        ],
        Icon::Terminal => vec![
            s(&[(2.6, 3.0), (13.4, 3.1), (13.3, 13.0), (2.7, 12.9), (2.6, 3.0)]),
            s(&[(5.0, 6.2), (7.2, 8.0), (5.0, 9.8)]),
            s(&[(8.4, 10.2), (11.2, 10.1)]),
        ],
        Icon::Pencil => vec![
            s(&[(3.0, 13.0), (3.4, 10.4), (10.8, 3.0), (13.0, 5.2), (5.6, 12.6), (3.0, 13.0)]),
            s(&[(9.4, 4.4), (11.6, 6.6)]),
        ],
        Icon::Clock => vec![
            s(&[(8.0, 2.4), (11.9, 3.9), (13.6, 8.0), (11.9, 12.0), (8.0, 13.6), (4.0, 12.0), (2.4, 8.0), (4.1, 3.9), (8.0, 2.4)]),
            s(&[(8.0, 5.0), (8.0, 8.2), (10.4, 9.6)]),
        ],
        Icon::Trash => vec![
            s(&[(2.6, 4.2), (13.4, 4.0)]),
            s(&[(6.2, 4.1), (6.4, 2.2), (9.6, 2.2), (9.8, 4.1)]),
            s(&[(3.8, 4.4), (4.6, 13.8), (11.4, 13.8), (12.2, 4.4)]),
            s(&[(6.6, 6.6), (6.8, 11.6)]),
            s(&[(9.4, 6.6), (9.2, 11.6)]),
        ],
        Icon::Robot => vec![
            // Head, antenna, eyes, ears.
            s(&[(3.0, 6.0), (13.0, 6.0), (13.2, 13.6), (2.8, 13.4), (3.0, 6.0)]),
            s(&[(8.0, 6.0), (8.0, 3.2)]),
            s(&[(6.9, 2.3), (9.1, 2.3)]),
            s(&[(5.8, 9.0), (5.9, 10.6)]),
            s(&[(10.1, 9.0), (10.2, 10.6)]),
            s(&[(1.2, 8.6), (1.2, 11.0)]),
            s(&[(14.8, 8.6), (14.8, 11.0)]),
        ],
        Icon::Spark => vec![
            s(&[(8.0, 1.8), (9.1, 6.4), (14.0, 8.0), (9.1, 9.6), (8.0, 14.2), (6.9, 9.6), (2.0, 8.0), (6.9, 6.4), (8.0, 1.8)]),
        ],
        Icon::Branch => vec![
            s(&[(5.0, 4.4), (5.1, 11.6)]),
            s(&[(11.0, 6.4), (10.9, 8.2), (8.4, 9.4), (5.2, 10.6)]),
            s(&[(3.7, 1.9), (6.3, 2.0), (6.3, 4.4), (3.7, 4.4), (3.7, 1.9)]),
            s(&[(9.7, 3.9), (12.3, 4.0), (12.3, 6.4), (9.7, 6.4), (9.7, 3.9)]),
            s(&[(3.7, 11.6), (6.3, 11.7), (6.3, 14.1), (3.7, 14.1), (3.7, 11.6)]),
        ],
        Icon::File => vec![
            s(&[(4.0, 2.2), (9.4, 2.0), (12.4, 5.0), (12.6, 13.9), (4.0, 14.0), (4.0, 2.2)]),
            s(&[(9.4, 2.1), (9.5, 5.1), (12.4, 5.0)]),
        ],
        Icon::FolderOpen => vec![
            s(&[(2.4, 12.6), (2.5, 4.0), (6.3, 4.1), (7.5, 5.6), (12.0, 5.5), (12.1, 7.2)]),
            s(&[(2.4, 12.6), (4.3, 7.4), (14.2, 7.3), (12.4, 12.6), (2.4, 12.6)]),
        ],
        Icon::Folder => vec![s(&[(2.5, 12.5), (2.6, 4.0), (6.4, 4.1), (7.6, 5.6), (13.4, 5.5), (13.5, 12.6), (2.5, 12.5)])],
    }
}

/// Deterministic pseudo-random in [-1, 1].
fn noise(seed: u32) -> f32 {
    let mut x = seed.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xFFFF) as f32 / 32767.5 - 1.0
}

impl Gfx {
    /// Draw a hand-drawn icon centered in `r` (the 16-unit grid scales to
    /// the smaller side). `weight` ~1.0 is the standard stroke.
    pub fn icon(&self, icon: Icon, r: Rect, color: Color, weight: f32) {
        let size = r.w.min(r.h);
        let scale = size / 16.0;
        let (ox, oy) = (r.x + (r.w - size) / 2.0, r.y + (r.h - size) / 2.0);
        let pt = |x: f32, y: f32| Vector2 { X: ox + x * scale, Y: oy + y * scale };
        let Ok(geometry) = (unsafe { self.d2d.CreatePathGeometry() }) else { return };
        let Ok(sink) = (unsafe { geometry.Open() }) else { return };
        let base = icon as u32 * 7919;
        for (si, stroke) in strokes(icon).iter().enumerate() {
            let seed = base + si as u32 * 131;
            let jitter = |k: u32, amt: f32| noise(seed + k) * amt;
            let p = |i: usize| {
                let (x, y) = stroke[i];
                (x + jitter(i as u32 * 2, 0.22), y + jitter(i as u32 * 2 + 1, 0.22))
            };
            unsafe {
                let (x0, y0) = p(0);
                sink.BeginFigure(pt(x0, y0), D2D1_FIGURE_BEGIN_HOLLOW);
                for i in 1..stroke.len() {
                    let (ax, ay) = p(i - 1);
                    let (bx, by) = p(i);
                    let (dx, dy) = (bx - ax, by - ay);
                    let len = (dx * dx + dy * dy).sqrt().max(0.001);
                    let (nx, ny) = (-dy / len, dx / len);
                    let bow = (len / 9.0).min(0.55);
                    let j1 = jitter(100 + i as u32 * 3, bow);
                    let j2 = jitter(200 + i as u32 * 3, bow);
                    let seg = D2D1_BEZIER_SEGMENT {
                        point1: pt(ax + dx / 3.0 + nx * j1, ay + dy / 3.0 + ny * j1),
                        point2: pt(ax + 2.0 * dx / 3.0 + nx * j2, ay + 2.0 * dy / 3.0 + ny * j2),
                        point3: pt(bx, by),
                    };
                    sink.AddBezier(&seg);
                }
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
        }
        unsafe {
            let _ = sink.Close();
            self.rt().SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.rt().DrawGeometry(&geometry, &self.brush(color), (1.35 * scale * weight).max(1.0), &self.round_stroke);
            self.rt().SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        }
    }

    /// A hand-drawn rectangle outline (traffic lights, focus rings).
    pub fn sketch_rect(&self, r: Rect, color: Color, width: f32, seed: u32) {
        let Ok(geometry) = (unsafe { self.d2d.CreatePathGeometry() }) else { return };
        let Ok(sink) = (unsafe { geometry.Open() }) else { return };
        let j = |k: u32| noise(seed * 31 + k) * 0.45;
        let pts = [
            (r.x + j(1), r.y + j(2)),
            (r.right() + j(3), r.y + j(4)),
            (r.right() + j(5), r.bottom() + j(6)),
            (r.x + j(7), r.bottom() + j(8)),
            (r.x + j(9) * 0.5, r.y + j(10) * 0.5),
        ];
        unsafe {
            sink.BeginFigure(Vector2 { X: pts[0].0, Y: pts[0].1 }, D2D1_FIGURE_BEGIN_HOLLOW);
            for w in pts.windows(2) {
                let ((ax, ay), (bx, by)) = (w[0], w[1]);
                let (dx, dy) = (bx - ax, by - ay);
                let len = (dx * dx + dy * dy).sqrt().max(0.001);
                let (nx, ny) = (-dy / len, dx / len);
                let k = (ax * 7.0 + by * 13.0) as u32;
                let (j1, j2) = (noise(seed + k) * 0.5, noise(seed + k + 1) * 0.5);
                sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                    point1: Vector2 { X: ax + dx / 3.0 + nx * j1, Y: ay + dy / 3.0 + ny * j1 },
                    point2: Vector2 { X: ax + 2.0 * dx / 3.0 + nx * j2, Y: ay + 2.0 * dy / 3.0 + ny * j2 },
                    point3: Vector2 { X: bx, Y: by },
                });
            }
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.rt().SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.rt().DrawGeometry(&geometry, &self.brush(color), width, &self.round_stroke);
            self.rt().SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        }
    }

    /// A hand-drawn horizontal line (link underlines).
    pub fn sketch_line(&self, x0: f32, x1: f32, y: f32, color: Color, width: f32, seed: u32) {
        if x1 - x0 < 2.0 {
            return;
        }
        let Ok(geometry) = (unsafe { self.d2d.CreatePathGeometry() }) else { return };
        let Ok(sink) = (unsafe { geometry.Open() }) else { return };
        let len = x1 - x0;
        let j = |k: u32| noise(seed * 13 + k) * (len / 60.0).clamp(0.3, 0.9);
        unsafe {
            sink.BeginFigure(Vector2 { X: x0, Y: y + j(1) * 0.5 }, D2D1_FIGURE_BEGIN_HOLLOW);
            sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                point1: Vector2 { X: x0 + len / 3.0, Y: y + j(2) },
                point2: Vector2 { X: x0 + 2.0 * len / 3.0, Y: y + j(3) },
                point3: Vector2 { X: x1, Y: y + j(4) * 0.5 },
            });
            sink.EndFigure(D2D1_FIGURE_END_OPEN);
            let _ = sink.Close();
            self.rt().SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.rt().DrawGeometry(&geometry, &self.brush(color), width, &self.round_stroke);
            self.rt().SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        }
    }

    /// Fill a slightly irregular (hand-cut) rectangle.
    pub fn sketch_fill(&self, r: Rect, color: Color, seed: u32) {
        let Ok(geometry) = (unsafe { self.d2d.CreatePathGeometry() }) else { return };
        let Ok(sink) = (unsafe { geometry.Open() }) else { return };
        let j = |k: u32| noise(seed * 17 + k) * 0.5;
        unsafe {
            sink.BeginFigure(Vector2 { X: r.x + j(1), Y: r.y + j(2) }, D2D1_FIGURE_BEGIN_FILLED);
            for (x, y, k) in [(r.right(), r.y, 3), (r.right(), r.bottom(), 5), (r.x, r.bottom(), 7)] {
                sink.AddLine(Vector2 { X: x + j(k), Y: y + j(k + 1) });
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            let _ = sink.Close();
            self.rt().SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            self.rt().FillGeometry(&geometry, &self.brush(color), None);
            self.rt().SetAntialiasMode(D2D1_ANTIALIAS_MODE_ALIASED);
        }
    }
}
