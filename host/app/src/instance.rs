#![allow(unsafe_code)]
use std::io;
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, LPARAM, WPARAM},
        System::Threading::CreateMutexW,
        UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_APP},
    },
    core::w,
};

pub struct Instance(HANDLE);
impl Instance {
    pub fn claim() -> io::Result<Option<Self>> {
        // SAFETY: the name is static, and the handle is held until the host exits.
        let handle = unsafe { CreateMutexW(None, false, w!("Local\\AndromonHost")) }
            .map_err(io::Error::other)?;
        // SAFETY: GetLastError must immediately follow successful mutex creation.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self(handle)))
    }
    pub fn restore_existing() {
        // SAFETY: this finds only the registered Andromon window class in this desktop session.
        unsafe {
            if let Ok(window) = FindWindowW(w!("AndromonHostWindow"), None) {
                let _ = PostMessageW(Some(window), WM_APP + 2, WPARAM(0), LPARAM(0));
            }
        }
    }
}
impl Drop for Instance {
    fn drop(&mut self) {
        // SAFETY: this handle belongs to this guard and has not been closed.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
