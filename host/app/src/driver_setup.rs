//! Signed offline driver payload for the single-file host.
#![allow(unsafe_code)]

use std::os::windows::process::CommandExt;
use std::{io, path::Path, process::Command};
use windows::{
    Win32::UI::WindowsAndMessaging::{IDYES, MB_ICONINFORMATION, MB_YESNO, MessageBoxW},
    core::PCWSTR,
};

const FILES: &[(&str, &[u8])] = &[
    ("LICENSE.txt", include_bytes!("../../../LICENSE")),
    (
        "display-layout.ps1",
        include_bytes!("../../../tools/display-layout.ps1"),
    ),
    (
        "THIRD_PARTY_NOTICES.txt",
        include_bytes!("../assets/THIRD_PARTY_NOTICES.txt"),
    ),
    (
        "driver/MttVDD.inf",
        include_bytes!("../../vendor/vdd-26.12.3-x64/MttVDD.inf"),
    ),
    (
        "driver/MttVDD.cat",
        include_bytes!("../../vendor/vdd-26.12.3-x64/MttVDD.cat"),
    ),
    (
        "driver/MttVDD.dll",
        include_bytes!("../../vendor/vdd-26.12.3-x64/MttVDD.dll"),
    ),
    (
        "driver/vdd_settings.xml",
        include_bytes!("../../vendor/vdd-26.12.3-x64/vdd_settings.xml"),
    ),
    (
        "install-vdd.ps1",
        include_bytes!("../../../tools/install-vdd.ps1"),
    ),
    (
        "configure-tablet-modes.ps1",
        include_bytes!("../../../tools/configure-tablet-modes.ps1"),
    ),
    (
        "LICENSE-vdd.txt",
        include_bytes!("../../../driver/LICENSE.upstream"),
    ),
];

pub fn extract(directory: &Path) -> io::Result<()> {
    for (name, bytes) in FILES {
        let target = directory.join(name);
        std::fs::create_dir_all(target.parent().unwrap())?;
        std::fs::write(target, bytes)?;
    }
    Ok(())
}

/// Called only in the elevated child, which reconstructs the payload from its own image.
pub fn install() -> Result<(), String> {
    let root = std::env::var_os("ProgramData").ok_or("ProgramData is unavailable")?;
    let directory = Path::new(&root).join("Andromon/Driver");
    extract(&directory).map_err(|error| error.to_string())?;
    let status = Command::new("powershell.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(directory.join("install-vdd.ps1"))
        .arg("-DriverDirectory")
        .arg(directory.join("driver"))
        .arg("-ResultPath")
        .arg(directory.join("install-result.json"))
        .creation_flags(0x0800_0000)
        .status()
        .map_err(|error| error.to_string())?;
    if status.success() || status.code() == Some(3010) {
        Ok(())
    } else {
        Err(
            "Driver installation failed; see ProgramData/Andromon/Driver/install-result.json"
                .into(),
        )
    }
}

pub async fn ensure_available() -> Result<(), String> {
    let available = andromon_display::VddClient::default().is_available().await;
    if available {
        let paths = andromon_display::display_paths().map_err(|error| error.to_string())?;
        let targets: std::collections::BTreeSet<_> = paths
            .iter()
            .filter(|path| {
                path.available
                    && path
                        .target_device_path
                        .to_ascii_uppercase()
                        .contains("DISPLAY#MTT1337#")
            })
            .map(|path| &path.target_device_path)
            .collect();
        if targets.len() >= 4
            || paths.iter().any(|path| {
                path.active
                    && path
                        .target_device_path
                        .to_ascii_uppercase()
                        .contains("DISPLAY#MTT1337#")
            })
        {
            return Ok(());
        }
    }
    let message = if available {
        crate::i18n::text(
            "Подготовить виртуальные экраны для четырёх планшетов? Windows запросит права администратора. Активные физические экраны сохранятся.",
            "Prepare virtual displays for four tablets? Windows will request administrator permission. Active physical displays will be preserved.",
        )
    } else {
        crate::i18n::text(
            "Для работы Andromon нужен виртуальный дисплей. Установить встроенный подписанный драйвер? Windows запросит права администратора.",
            "Andromon needs a virtual display. Install the bundled signed driver? Windows will ask for administrator permission.",
        )
    };
    let wide: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
    // SAFETY: the title and message are valid terminated strings; there is no window yet.
    let answer = unsafe {
        MessageBoxW(
            None,
            PCWSTR(wide.as_ptr()),
            windows::core::w!("Andromon Host"),
            MB_YESNO | MB_ICONINFORMATION,
        )
    };
    if answer != IDYES {
        return Ok(());
    }
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let quoted = executable.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; $p=Start-Process -FilePath '{quoted}' -ArgumentList 'install-driver' -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode"
    );
    let status = Command::new("powershell.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script,
        ])
        .creation_flags(0x0800_0000)
        .status()
        .map_err(|error| error.to_string())?;
    if !status.success() {
        return Err("Virtual display driver installation was cancelled or failed".into());
    }
    Ok(())
}
