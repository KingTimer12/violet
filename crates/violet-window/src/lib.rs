//! What Violet asks of the system's windows that the interface library does
//! not: the only crate with `unsafe` code.

/// Has the system draw the title bar of the window `handle` (an `HWND`) dark
/// or light. Does nothing where the title bar follows the content, or on
/// versions of Windows without dark title bars.
#[cfg(windows)]
pub fn set_dark_title_bar(handle: usize, dark: bool) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    use windows_sys::core::BOOL;

    let value = BOOL::from(dark);
    // SAFETY: `value` outlives the call, which reads the `size_of::<BOOL>()`
    // bytes it is told of. The handle is only looked up: one that is not a
    // window's is refused with an error.
    let _refused = unsafe {
        DwmSetWindowAttribute(
            handle as HWND,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&raw const value).cast(),
            size_of::<BOOL>() as u32,
        )
    };
}

/// See the Windows version: elsewhere there is nothing to ask.
#[cfg(not(windows))]
pub fn set_dark_title_bar(_handle: usize, _dark: bool) {}

#[cfg(test)]
mod tests {
    #[test]
    fn a_handle_of_no_window_is_harmless() {
        super::set_dark_title_bar(0, true);
        super::set_dark_title_bar(usize::MAX, false);
    }
}
