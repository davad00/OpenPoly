//! Single instance via the named mutex `Local\OpenPoly.SingleInstance`.
//! A second launch sends `focus_window` to the running instance's socket port
//! (from runtime.json) and exits.

use openpoly_core::AppPaths;
use std::io::Write;
use std::time::Duration;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub struct InstanceGuard(#[allow(dead_code)] isize);

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0 as _);
        }
    }
}

/// `None` when another instance already holds the mutex.
#[cfg(windows)]
pub fn acquire() -> Option<InstanceGuard> {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name = wide("Local\\OpenPoly.SingleInstance");
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if handle.is_null() {
            // Cannot tell; run anyway.
            return Some(InstanceGuard(0));
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            windows_sys::Win32::Foundation::CloseHandle(handle);
            return None;
        }
        Some(InstanceGuard(handle as isize))
    }
}

#[cfg(not(windows))]
pub fn acquire() -> Option<InstanceGuard> {
    Some(InstanceGuard(0))
}

pub fn focus_existing(paths: &AppPaths) {
    let Some(info) = openpoly_server::runtime_file::read(&paths.runtime_json()) else {
        return;
    };
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], info.socket_port));
    if let Ok(mut s) = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
        let _ = s.write_all(b"{\"message_type\":\"focus_window\"}\n");
        let _ = s.flush();
        std::thread::sleep(Duration::from_millis(200));
    }
}

pub fn message_box(title: &str, text: &str) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let t = wide(title);
        let m = wide(text);
        MessageBoxW(std::ptr::null_mut(), m.as_ptr(), t.as_ptr(), MB_OK | MB_ICONERROR);
    }
    #[cfg(not(windows))]
    eprintln!("{title}: {text}");
}
