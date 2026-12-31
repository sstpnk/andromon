//! USB networking setup, performed by the same single-file host after Windows elevation.
use serde::Deserialize;
use std::{fs, net::Ipv4Addr, os::windows::process::CommandExt, path::Path, process::Command};

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct SetupResult {
    success: bool,
    pub message: String,
    pub address: Option<Ipv4Addr>,
}

pub fn configured_address() -> Option<Ipv4Addr> {
    #[derive(Deserialize)]
    struct SavedNetwork {
        #[serde(rename = "Address")]
        address: Ipv4Addr,
    }
    let root = std::env::var_os("ProgramData")?;
    let bytes = fs::read(Path::new(&root).join("Andromon/usb-network.json")).ok()?;
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    serde_json::from_slice::<SavedNetwork>(bytes)
        .ok()
        .map(|value| value.address)
}

pub fn elevated(remove: bool, result: &Path) -> Result<(), String> {
    let root = std::env::var_os("ProgramData").ok_or("ProgramData is unavailable")?;
    let directory = Path::new(&root).join("Andromon/USB");
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let script = directory.join("configure-usb.ps1");
    fs::write(&script, include_bytes!("../../../tools/configure-usb.ps1"))
        .map_err(|error| error.to_string())?;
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
        .arg(script)
        .arg("-ExecutablePath")
        .arg(std::env::current_exe().map_err(|error| error.to_string())?)
        .arg("-ResultPath")
        .arg(result)
        .creation_flags(0x0800_0000);
    if remove {
        command.arg("-Remove");
    }
    let status = command.status().map_err(|error| error.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("USB setup failed".into())
    }
}

pub fn configure(remove: bool) -> Result<SetupResult, String> {
    configure_action(if remove { "reset-usb" } else { "configure-usb" })
}

pub fn configure_wifi() -> Result<SetupResult, String> {
    configure_action("configure-network")
}

pub fn elevated_network(result: &Path) -> Result<(), String> {
    let root = std::env::var_os("ProgramData").ok_or("ProgramData is unavailable")?;
    let directory = Path::new(&root).join("Andromon/Network");
    fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
    let script = directory.join("configure-firewall.ps1");
    fs::write(
        &script,
        include_bytes!("../../../tools/configure-firewall.ps1"),
    )
    .map_err(|error| error.to_string())?;
    let (_, addresses) = crate::health::addresses().map_err(|error| error.to_string())?;
    let Some(address) = addresses.first() else {
        return Err("No active local network adapter".into());
    };
    let status = Command::new("powershell.exe")
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&script)
        .arg("-ExecutablePath")
        .arg(std::env::current_exe().map_err(|error| error.to_string())?)
        .arg("-LocalAddress")
        .arg(address.to_string())
        .arg("-ResultPath")
        .arg(result)
        .creation_flags(0x0800_0000)
        .status()
        .map_err(|error| error.to_string())?;
    let _ = fs::remove_file(script);
    let _ = fs::remove_dir(directory);
    if status.success() {
        Ok(())
    } else {
        Err("Network setup failed".into())
    }
}

fn configure_action(action: &str) -> Result<SetupResult, String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|error| error.to_string())?
        .as_nanos();
    let result =
        std::env::temp_dir().join(format!("andromon-usb-{}-{stamp}.json", std::process::id()));
    let args = format!("{action} \"{}\"", result.display());
    let ps = format!(
        "$ErrorActionPreference='Stop'; $p=Start-Process -FilePath '{}' -ArgumentList '{}' -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode",
        executable.to_string_lossy().replace('\'', "''"),
        args.replace('\'', "''")
    );
    let status = Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &ps])
        .creation_flags(0x0800_0000)
        .status()
        .map_err(|error| error.to_string())?;
    if !result.exists() {
        return Err(crate::i18n::text(
            "Не получен результат настройки. Возможно, запрос Windows был отменён. Попробуйте ещё раз.",
            "No setup result was received. The Windows prompt may have been cancelled. Try again.",
        ).into());
    }
    let bytes = fs::read(&result).map_err(|error| error.to_string())?;
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let report: SetupResult = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let _ = fs::remove_file(&result);
    if !status.success() || !report.success {
        return Err(report.message);
    }
    if action == "configure-usb" && report.address.is_none() {
        return Err("USB setup did not return an IPv4 address".into());
    }
    Ok(report)
}
