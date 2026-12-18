//! Host language selection, shared by the native UI and status messages.
#![allow(unsafe_code)]
use std::sync::atomic::{AtomicBool, Ordering};
static RUSSIAN: AtomicBool = AtomicBool::new(true);

pub fn initialize(language: &str) {
    // SAFETY: this Windows function takes no pointers and does not change system state.
    let system_language = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    RUSSIAN.store(select_russian(language, system_language), Ordering::Relaxed);
}

fn select_russian(language: &str, system_language: u16) -> bool {
    match language {
        "ru" => true,
        "en" => false,
        _ => system_language & 0x03ff == 0x19,
    }
}

pub fn text<'a>(ru: &'a str, en: &'a str) -> &'a str {
    if RUSSIAN.load(Ordering::Relaxed) {
        ru
    } else {
        en
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn language_override_and_system_fallback() {
        assert!(super::select_russian("auto", 0x0419));
        assert!(!super::select_russian("auto", 0x0409));
        assert!(super::select_russian("ru", 0x0409));
        assert!(!super::select_russian("en", 0x0419));
    }
}
