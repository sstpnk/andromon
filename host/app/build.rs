fn main() {
    println!("cargo:rerun-if-changed=andromon.manifest");
    println!("cargo:rerun-if-changed=assets/andromon.ico");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Media Foundation is optional: Windows N can retain the software encoder.
        println!("cargo:rustc-link-lib=delayimp");
        println!("cargo:rustc-link-arg=/DELAYLOAD:mfplat.dll");
        let manifest = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
            .join("andromon.manifest");
        println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg=/MANIFESTINPUT:{}", manifest.display());
        embed_version();
    }
}

fn embed_version() {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let numbers = format!("{},0", version.replace('.', ","));
    let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let source = output.join("version.rc");
    let resource = output.join("version.res");
    let icon = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap())
        .join("assets/andromon.ico")
        .display()
        .to_string()
        .replace('\\', "\\\\");
    let contents = format!(
        r#"
#include <windows.h>
101 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEFLAGSMASK 0x3fL
FILEOS VOS_NT_WINDOWS32
FILETYPE VFT_APP
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "CompanyName", "Andromon contributors\0"
      VALUE "FileDescription", "Andromon Host\0"
      VALUE "FileVersion", "{version}\0"
      VALUE "InternalName", "andromon-host\0"
      VALUE "OriginalFilename", "andromon-host.exe\0"
      VALUE "ProductName", "Andromon Host\0"
      VALUE "ProductVersion", "{version}\0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    std::fs::write(&source, contents).unwrap();
    let result = std::process::Command::new("rc.exe")
        .arg("/nologo")
        .arg(format!("/fo{}", resource.display()))
        .arg(source)
        .output()
        .expect("Windows SDK resource compiler rc.exe is required");
    assert!(
        result.status.success(),
        "compiling Windows resources failed: {}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    println!("cargo:rustc-link-arg={}", resource.display());
}
