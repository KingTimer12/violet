//! What Violet asks of the system's windows that the interface library does
//! not: the only crate with `unsafe` code.

/// Has the system draw what it draws of the window `handle` (an `HWND`), its
/// border and its menu, dark or light. Does nothing where that follows the
/// content, or on versions of Windows without a dark one.
#[cfg(windows)]
pub fn set_dark_title_bar(handle: usize, dark: bool) {
    use windows_sys::Win32::Graphics::Dwm::DWMWA_USE_IMMERSIVE_DARK_MODE;

    set(handle, DWMWA_USE_IMMERSIVE_DARK_MODE, i32::from(dark));
}

/// Rounds the corners of the window `handle`, which Windows leaves square
/// when the app draws its own title bar. They are square all the same while
/// it is maximized or snapped, as every window's; and always on Windows 10,
/// which has no round ones.
#[cfg(windows)]
pub fn round_corners(handle: usize) {
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};

    set(handle, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND);
}

/// Sets an attribute that takes four bytes, as a `BOOL` and an enum do. One
/// this Windows does not know is refused, and changes nothing.
#[cfg(windows)]
fn set(handle: usize, attribute: i32, value: i32) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;

    // SAFETY: `value` outlives the call, which reads the `size_of::<i32>()`
    // bytes it is told of. The handle is only looked up: one that is not a
    // window's is refused with an error.
    let _refused = unsafe {
        DwmSetWindowAttribute(
            handle as HWND,
            attribute as u32,
            (&raw const value).cast(),
            size_of::<i32>() as u32,
        )
    };
}

/// See the Windows version: elsewhere there is nothing to ask.
#[cfg(not(windows))]
pub fn set_dark_title_bar(_handle: usize, _dark: bool) {}

/// See the Windows version: macOS rounds every window.
#[cfg(not(windows))]
pub fn round_corners(_handle: usize) {}

#[cfg(test)]
mod tests {
    #[test]
    fn a_handle_of_no_window_is_harmless() {
        super::set_dark_title_bar(0, true);
        super::set_dark_title_bar(usize::MAX, false);
        super::round_corners(0);
    }
}
