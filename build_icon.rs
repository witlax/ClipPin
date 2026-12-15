// 给 exe 嵌一个图标资源，各 crate 的 build.rs 用 include! 复用这一份。
// 找不到 rc.exe 就安静跳过，不阻断构建（图标退回系统默认）。
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc() -> Option<PathBuf> {
    // 常见 Windows SDK 位置，取版本号最大的那个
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

fn embed_icon() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico = manifest.join("..").join("..").join("icon").join("PickBoard.ico");
    if !ico.exists() {
        return;
    }
    println!("cargo:rerun-if-changed={}", ico.display());
    let Some(rc_exe) = find_rc() else {
        println!("cargo:warning=rc.exe not found, exe icon skipped");
        return;
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let rc_path = out.join("pickboard.rc");
    let res_path = out.join("pickboard.res");
    // .rc 里的路径要反斜杠转义
    let ico_lit = ico.display().to_string().replace('\\', "\\\\");
    if std::fs::write(&rc_path, format!("1 ICON \"{ico_lit}\"\n")).is_err() {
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
        _ => println!("cargo:warning=rc compile failed, exe icon skipped"),
    }
}