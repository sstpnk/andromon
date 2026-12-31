//! Signed offline driver payload for the single-file host.
#![allow(unsafe_code)]

use std::os::windows::process::CommandExt;
use std::{io, path::Path, process::Command};
use windows::{
    Win32::UI::WindowsAndMessaging::{
        IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_YESNO, MessageBoxW,
    },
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
        "driver/SudoVDA.inf",
        include_bytes!("../../vendor/sudovda-1.10.9.289/SudoVDA.inf"),
    ),
    (
        "driver/sudovda.cat",
        include_bytes!("../../vendor/sudovda-1.10.9.289/sudovda.cat"),
    ),
    (
        "driver/SudoVDA.dll",
        include_bytes!("../../vendor/sudovda-1.10.9.289/SudoVDA.dll"),
    ),
    (
        "driver/sudovda.cer",
        include_bytes!("../../vendor/sudovda-1.10.9.289/sudovda.cer"),
    ),
    (
        "LICENSE-sudovda.txt",
        include_bytes!("../../../driver/LICENSE.sudovda"),
    ),
    (
        "install-hotplug-vdd.ps1",
        include_bytes!("../../../tools/install-hotplug-vdd.ps1"),
    ),
    (
        "switch-hotplug-vdd.ps1",
        include_bytes!("../../../tools/switch-hotplug-vdd.ps1"),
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
pub fn install(approve_publisher: bool) -> Result<(), String> {
    let root = std::env::var_os("ProgramData").ok_or("ProgramData is unavailable")?;
    let directory = Path::new(&root).join("Andromon/Driver");
    extract(&directory).map_err(|error| error.to_string())?;
    let mut command = Command::new("powershell.exe");
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(directory.join("install-hotplug-vdd.ps1"))
        .arg("-DriverDirectory")
        .arg(directory.join("driver"))
        .arg("-ResultPath")
        .arg(directory.join("hotplug-install-result.json"))
        .arg("-MigrateLegacy");
    if approve_publisher {
        command.arg("-ApprovePublisherTrust");
    }
    let status = command
        .creation_flags(0x0800_0000)
        .status()
        .map_err(|error| error.to_string())?;
    if status.success() || status.code() == Some(3010) {
        Ok(())
    } else {
        Err(
            "Driver installation failed; see ProgramData/Andromon/Driver/hotplug-install-result.json"
                .into(),
        )
    }
}

pub async fn ensure_available() -> Result<(), String> {
    if andromon_display::HotplugDriver::is_available()
        && !andromon_display::display_paths()
            .map_err(|error| error.to_string())?
            .iter()
            .any(|path| {
                path.available
                    && path
                        .target_device_path
                        .to_ascii_uppercase()
                        .contains("DISPLAY#MTT1337#")
            })
    {
        return Ok(());
    }
    let available = andromon_display::VddClient::default().is_available().await;
    let message = if available {
        crate::i18n::text(
            "Установить драйвер SudoVDA для экранов по требованию? Он создаёт отдельный экран только при подключении планшета. Windows запросит права администратора. Прежний виртуальный адаптер будет отключён с возможностью возврата. Физические экраны сохранятся.",
            "Install SudoVDA for on-demand displays? Each tablet gets its own display only when connected. Windows will request administrator permission. The old virtual adapter will be disabled with rollback available. Physical displays will be preserved.",
        )
    } else {
        crate::i18n::text(
            "Установить встроенный подписанный SudoVDA для экранов по требованию? Windows запросит права администратора.",
            "Install the bundled signed SudoVDA for on-demand displays? Windows will request administrator permission.",
        )
    };
    let consent = crate::i18n::text(
        "Драйвер использует самоподписанный сертификат sudovda@su.mk, а не Microsoft WHQL. Продолжая, вы разрешаете при необходимости добавить именно этот сертификат подписи кода в доверенные корневые сертификаты и доверенные издатели Windows. Сертификат и общий драйвер сохраняются после удаления Andromon.",
        "The driver uses the self-signed code-signing certificate sudovda@su.mk, not Microsoft WHQL. Continuing approves adding this exact certificate to Windows Trusted Root and Trusted Publishers stores when needed. The certificate and shared driver remain after uninstalling Andromon.",
    );
    let message = format!(
        "{message}\n\n{consent}\n\nSHA-256: 6ACCDCD519F6179D967DB4EAA20ECF25A732BA30E87F4CFFEBC768B2C13C9007"
    );
    let wide: Vec<u16> = message.encode_utf16().chain(Some(0)).collect();
    // SAFETY: the title and message are valid terminated strings; there is no window yet.
    let answer = unsafe {
        MessageBoxW(
            None,
            PCWSTR(wide.as_ptr()),
            windows::core::w!("Andromon Host"),
            MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2,
        )
    };
    if answer != IDYES {
        return Ok(());
    }
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let quoted = executable.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; $p=Start-Process -FilePath '{quoted}' -ArgumentList 'install-driver','--approve-publisher-trust' -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode"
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
