// 给 exe 嵌图标资源与 Windows VERSIONINFO 元数据，各二进制 crate 的 build.rs 用 include! 复用这一份。
// 找不到 rc.exe 就安静跳过，不阻断构建（图标退回系统默认）。
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc() -> Option<PathBuf> {
    let roots = [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"C:\Program Files\Windows Kits\10\bin",
    ];
    let mut best: Option<(Vec<u32>, PathBuf)> = None;
    for root in roots {
        let Ok(rd) = std::fs::read_dir(root) else {
            continue;
        };
        for entry in rd.flatten() {
            let rc = entry.path().join("x64").join("rc.exe");
            if !rc.exists() {
                continue;
            }
            let key: Vec<u32> = entry
                .file_name()
                .to_string_lossy()
                .split('.')
                .filter_map(|s| s.parse().ok())
                .collect();
            if best.as_ref().map(|(k, _)| &key > k).unwrap_or(true) {
                best = Some((key, rc));
            }
        }
    }
    best.map(|(_, p)| p)
}

fn parse_version_tuple(ver: &str) -> (u16, u16, u16, u16) {
    let mut nums = ver
        .split(['.', '-'])
        .filter_map(|part| part.parse::<u16>().ok());
    (
        nums.next().unwrap_or(0),
        nums.next().unwrap_or(4),
        nums.next().unwrap_or(0),
        nums.next().unwrap_or(0),
    )
}

fn binary_description(pkg: &str) -> (&'static str, &'static str) {
    match pkg {
        "clippin-daemon" => ("ClipPin Background Service", "clippin-daemon.exe"),
        "clippin-panel" => ("ClipPin Clipboard & Settings", "clippin-panel.exe"),
        "clippin-overlay" => ("ClipPin Screenshot Overlay", "clippin-overlay.exe"),
        "clippin-pin" => ("ClipPin Pin Window", "clippin-pin.exe"),
        "clippin-ocr" => ("ClipPin Text Recognition (OCR)", "clippin-ocr.exe"),
        "clippin-save" => ("ClipPin Image Save Dialog", "clippin-save.exe"),
        _ => ("ClipPin Component", "clippin.exe"),
    }
}

fn embed_icon() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico = manifest.join("..").join("..").join("icon").join("ClipPin.ico");
    println!("cargo:rerun-if-changed={}", ico.display());
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    let Some(rc_exe) = find_rc() else {
        println!("cargo:warning=rc.exe not found, exe icon & version info skipped");
        return;
    };

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let rc_path = out.join("clippin.rc");
    let res_path = out.join("clippin.res");

    let pkg = std::env::var("CARGO_PKG_NAME").unwrap_or_else(|_| "clippin".to_owned());
    let ver_str = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.4.0".to_owned());
    let (v1, v2, v3, v4) = parse_version_tuple(&ver_str);
    let (desc, orig_name) = binary_description(&pkg);

    let mut rc = String::new();
    if ico.exists() {
        let ico_lit = ico.display().to_string().replace('\\', "\\\\");
        rc.push_str(&format!("1 ICON \"{ico_lit}\"\n"));
    }
    rc.push_str(&format!(
        r#"1 VERSIONINFO
FILEVERSION {v1},{v2},{v3},{v4}
PRODUCTVERSION {v1},{v2},{v3},{v4}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "ClipPin\0"
            VALUE "FileDescription", "{desc}\0"
            VALUE "FileVersion", "{v1}.{v2}.{v3}.{v4}\0"
            VALUE "InternalName", "{pkg}\0"
            VALUE "LegalCopyright", "Copyright (c) ClipPin Contributors (Apache-2.0)\0"
            VALUE "OriginalFilename", "{orig_name}\0"
            VALUE "ProductName", "ClipPin\0"
            VALUE "ProductVersion", "{ver_str}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    ));

    if std::fs::write(&rc_path, rc).is_err() {
        return;
    }
    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status();
    match status {
        Ok(s) if s.success() && res_path.exists() => {
            println!("cargo:rustc-link-arg={}", Path::new(&res_path).display());
        }
        _ => println!("cargo:warning=rc compile failed, exe icon & version info skipped"),
    }
}
