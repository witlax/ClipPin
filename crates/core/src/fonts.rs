//! 枚举本机 Windows 已安装的字体族名（零额外依赖，直接调用 GDI `EnumFontFamiliesExW`）。

use std::collections::BTreeSet;

#[cfg(windows)]
pub fn list_system_fonts() -> Vec<String> {
    use windows_sys::Win32::Graphics::Gdi::{
        EnumFontFamiliesExW, GetDC, ReleaseDC, DEFAULT_CHARSET, LOGFONTW, TEXTMETRICW,
    };

    unsafe extern "system" fn callback(
        lpelfe: *const LOGFONTW,
        _lpntme: *const TEXTMETRICW,
        _font_type: u32,
        lparam: isize,
    ) -> i32 {
        if lpelfe.is_null() || lparam == 0 {
            return 1;
        }
        let set = &mut *(lparam as *mut BTreeSet<String>);
        let face = &(*lpelfe).lfFaceName;
        let len = face.iter().position(|&c| c == 0).unwrap_or(face.len());
        let name = String::from_utf16_lossy(&face[..len]).trim().to_owned();
        // 过滤竖排字体（以 @ 开头）及空名
        if !name.is_empty() && !name.starts_with('@') {
            set.insert(name);
        }
        1
    }

    let mut set = BTreeSet::new();
    unsafe {
        let hdc = GetDC(std::ptr::null_mut());
        if !hdc.is_null() {
            let mut lf: LOGFONTW = std::mem::zeroed();
            lf.lfCharSet = DEFAULT_CHARSET;
            EnumFontFamiliesExW(
                hdc,
                &lf,
                Some(callback),
                &mut set as *mut BTreeSet<String> as isize,
                0,
            );
            ReleaseDC(std::ptr::null_mut(), hdc);
        }
    }
    set.into_iter().collect()
}

#[cfg(not(windows))]
pub fn list_system_fonts() -> Vec<String> {
    vec![
        "Microsoft YaHei UI".to_owned(),
        "SimHei".to_owned(),
        "SimSun".to_owned(),
        "KaiTi".to_owned(),
        "Consolas".to_owned(),
    ]
}

/// 常见中文字体族的友好短显示名（用于截图次级栏按钮紧凑展示，其余字体直接显示原名）。
pub fn short_font_label(face: &str) -> String {
    match face {
        "Microsoft YaHei UI" | "Microsoft YaHei" | "微软雅黑" => "微软雅黑".to_owned(),
        "SimHei" | "黑体" => "黑体".to_owned(),
        "SimSun" | "NSimSun" | "宋体" => "宋体".to_owned(),
        "KaiTi" | "楷体" => "楷体".to_owned(),
        "FangSong" | "仿宋" => "仿宋".to_owned(),
        "DengXian" | "等线" => "等线".to_owned(),
        other => other.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_system_fonts_returns_non_empty_sorted_without_vertical() {
        let fonts = list_system_fonts();
        assert!(!fonts.is_empty(), "Windows 应枚举出本机已安装字体");
        assert!(fonts.iter().all(|f| !f.starts_with('@') && !f.is_empty()));
    }
}
