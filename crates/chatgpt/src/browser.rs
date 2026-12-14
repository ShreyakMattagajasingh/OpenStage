//! Opening the user's default browser. Provided as a convenience for the
//! `open_browser` closure of [`crate::ChatGpt::sign_in`]; the crate never calls
//! it on its own (tests never open a browser).

/// Open `url` in the system default browser. Only `http(s)` URLs are
/// accepted. The URL is passed directly to the OS (no shell), so `&` in the
/// query is safe.
pub fn open_system_browser(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("refusing to open a non-http(s) URL".into());
    }
    imp::open(url)
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn open(url: &str) -> Result<(), String> {
        let verb = wide("open");
        let file = wide(url);
        // SAFETY: all pointers are valid NUL-terminated UTF-16 strings that
        // outlive the call; null HWND / parameters / directory are allowed.
        let r = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // ShellExecuteW returns a value > 32 on success.
        if r as isize > 32 {
            Ok(())
        } else {
            Err(format!("ShellExecuteW failed (code {})", r as isize))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub(super) fn open(url: &str) -> Result<(), String> {
        let program = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        std::process::Command::new(program)
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("{program}: {e}"))
    }
}
