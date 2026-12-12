//! COM apartment init (WIC image decoding). File dialogs are drawn in-app
//! (app::picker), so no OS dialogs remain.

use windows::Win32::System::Com::*;

pub(crate) fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    }
}
