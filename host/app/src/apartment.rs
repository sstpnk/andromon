//! Keeps cached capture factories valid between capture/encoder workers.
#![allow(unsafe_code)]
use windows::Win32::System::Com::{CO_MTA_USAGE_COOKIE, CoDecrementMTAUsage, CoIncrementMTAUsage};

pub struct MtaLifetime(usize);
impl MtaLifetime {
    pub fn new() -> Result<Self, String> {
        // SAFETY: the opaque usage cookie is balanced once in Drop. Windows permits
        // decrementing it on another thread; it is not an apartment-bound interface.
        unsafe { CoIncrementMTAUsage() }
            .map(|cookie| Self(cookie.0 as usize))
            .map_err(|error| error.to_string())
    }
}
impl Drop for MtaLifetime {
    fn drop(&mut self) {
        // SAFETY: this is the unique cookie acquired by new; all session fields
        // are dropped before the host's final MTA reference is released.
        unsafe {
            let _ = CoDecrementMTAUsage(CO_MTA_USAGE_COOKIE(self.0 as *mut _));
        }
    }
}
