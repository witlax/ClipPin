//! Windows 剪贴板读写：文本、文件列表、位图，以及 HTML/RTF 富文本的纯文本提取。

use anyhow::{bail, Context, Result};
use windows_sys::Win32::Foundation::HGLOBAL;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::System::Threading::Sleep;
use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};

const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIB: u32 = 8;
const CF_DIBV5: u32 = 17;

fn zero<T>() -> T {
    unsafe { std::mem::zeroed() }
}

struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

fn open_with_retry() -> bool {
    for i in 0..10u32 {
        if unsafe { OpenClipboard(zero()) } != 0 {
            return true;
        }
        unsafe { Sleep(1 << i.min(4)) };
    }
    false
}

/// 读取 CF_UNICODETEXT。剪贴板被占用时返回 None。
pub fn read_text() -> Option<String> {
    if !open_with_retry() {
        return None;
    }
    let _guard = Guard;

    unsafe {
        let handle = GetClipboardData(CF_UNICODETEXT);
        if handle == zero() {
            return None;
        }
        let ptr = GlobalLock(handle as HGLOBAL);
        if ptr.is_null() {
            return None;
        }
        let bytes = GlobalSize(handle as HGLOBAL);
        let len = bytes / 2;
        let slice = std::slice::from_raw_parts(ptr as *const u16, len);
        let end = slice.iter().position(|&c| c == 0).unwrap_or(len);
        let text = String::from_utf16_lossy(&slice[..end]);
        GlobalUnlock(handle as HGLOBAL);
        Some(text)
    }
}

/// 注册过的剪贴板格式 ID（「HTML Format」这类名字由运行时分配）。
fn format_id(name: &str) -> u32 {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { RegisterClipboardFormatW(wide.as_ptr()) }
}

/// 剪贴板已经打开的情况下，拷一坨某个格式的字节出来。
unsafe fn format_bytes(id: u32) -> Option<Vec<u8>> {
    let handle = GetClipboardData(id);
    if handle == zero() {
        return None;
    }
    let ptr = GlobalLock(handle as HGLOBAL);
    if ptr.is_null() {
        return None;
    }
    let size = GlobalSize(handle as HGLOBAL) as usize;
    // 富文本再大也用不着 8MB 以上，防止个别程序塞进来炸内存
    if size == 0 || size > 8 * 1024 * 1024 {
        GlobalUnlock(handle as HGLOBAL);
        return None;
    }
    let bytes = std::slice::from_raw_parts(ptr as *const u8, size).to_vec();
    GlobalUnlock(handle as HGLOBAL);
    Some(bytes)
}

/// 读「HTML Format」并抽出纯文本（网页、Word、飞书复制都会带这个格式）。
pub fn read_html_text() -> Option<String> {
    let id = format_id("HTML Format");
    if id == 0 || unsafe { IsClipboardFormatAvailable(id) } == 0 {
        return None;
    }
    if !open_with_retry() {
        return None;
    }
    let _guard = Guard;
    let bytes = unsafe { format_bytes(id) }?;
    let text = html_to_text(&bytes);
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

/// 读「Rich Text Format」（WordPad、部分编辑器）并抽出纯文本。
pub fn read_rtf_text() -> Option<String> {
    let id = format_id("Rich Text Format");
    if id == 0 || unsafe { IsClipboardFormatAvailable(id) } == 0 {
        return None;
    }
    if !open_with_retry() {
        return None;
    }
    let _guard = Guard;
    let bytes = unsafe { format_bytes(id) }?;
    let text = rtf_to_text(&String::from_utf8_lossy(&bytes));
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

/// 富文本优先：HTML 的段落结构最靠谱，退而求其次 RTF。
pub fn read_rich_text() -> Option<String> {
    read_html_text().or_else(read_rtf_text)
}

/// 读取 CF_HDROP（资源管理器里复制的文件）。
pub fn read_files() -> Option<Vec<String>> {
    if unsafe { IsClipboardFormatAvailable(CF_HDROP) } == 0 {
        return None;
    }
    if !open_with_retry() {
        return None;
    }
    let _guard = Guard;

    unsafe {
        let handle = GetClipboardData(CF_HDROP);
        if handle == zero() {
            return None;
        }
        let hdrop = handle as HDROP;
        let count = DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0);
        if count == 0 {
            return None;
        }
        let mut files = Vec::with_capacity(count as usize);
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
            if len == 0 {
                continue;
            }
            let mut buf = vec![0u16; len as usize + 1];
            let written = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
            if written > 0 {
                buf.truncate(written as usize);
                files.push(String::from_utf16_lossy(&buf));
            }
        }
        if files.is_empty() {
            None
        } else {
            Some(files)
        }
    }
}

/// 写入纯文本。成功后系统接管内存，不需要释放。
pub fn write_text(text: &str) -> Result<()> {
    if !open_with_retry() {
        bail!("剪贴板被其他程序占用");
    }
    let _guard = Guard;

    unsafe {
        EmptyClipboard();

        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * std::mem::size_of::<u16>();
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if handle == zero() {
            bail!("GlobalAlloc 失败");
        }
        let ptr = GlobalLock(handle as HGLOBAL);
        if ptr.is_null() {
            bail!("GlobalLock 失败");
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr as *mut u16, wide.len());
        GlobalUnlock(handle as HGLOBAL);

        if SetClipboardData(CF_UNICODETEXT, handle) == zero() {
            bail!("SetClipboardData 失败");
        }
    }
    Ok(())
}

pub fn sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

pub fn has_files() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP) != 0 }
}

/// 剪贴板里有没有位图（CF_DIB / CF_DIBV5）。
pub fn has_image() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_DIB) != 0 || IsClipboardFormatAvailable(CF_DIBV5) != 0 }
}

/// 剪贴板图片的「快速快照」：只做 DIB 字节 memcpy 并记录序列号，不做任何解码/编码。
/// 调用方在释放剪贴板后把快照交给后台线程处理，避免后续复制内容混入本次任务。
pub struct ImageSnapshot {
    pub dib: Vec<u8>,
    /// 打开剪贴板期间读取的 GetClipboardSequenceNumber。
    pub sequence: u32,
}

/// 快速拷贝当前位图（CF_DIBV5 优先，退回 CF_DIB）并释放系统剪贴板。
pub fn snapshot_image() -> Option<ImageSnapshot> {
    if !has_image() {
        return None;
    }
    if !open_with_retry() {
        return None;
    }
    let _guard = Guard;
    unsafe {
        let sequence = GetClipboardSequenceNumber();
        let mut handle = GetClipboardData(CF_DIBV5);
        if handle.is_null() {
            handle = GetClipboardData(CF_DIB);
        }
        if handle.is_null() {
            return None;
        }
        let ptr = GlobalLock(handle as HGLOBAL);
        if ptr.is_null() {
            return None;
        }
        let size = GlobalSize(handle as HGLOBAL) as usize;
        if size == 0 || size > 256 * 1024 * 1024 {
            GlobalUnlock(handle as HGLOBAL);
            return None;
        }
        let dib = std::slice::from_raw_parts(ptr as *const u8, size).to_vec();
        GlobalUnlock(handle as HGLOBAL);
        Some(ImageSnapshot { dib, sequence })
    }
}

/// 读取位图并转成 PNG 字节，返回 (png, 宽, 高)（旧链路 / 参数兼容用）。
pub fn read_image_png() -> Option<(Vec<u8>, u32, u32)> {
    let snap = snapshot_image()?;
    decode_dib_png(&snap.dib)
}

/// CF_DIB 是「没有文件头的 BMP」，补一个 BITMAPFILEHEADER 就能交给解码器。
/// 解码为图片对象；BI_JPEG / BI_PNG 时 payload 本身就是完整图流。
fn dib_to_image(dib: &[u8]) -> Option<image::DynamicImage> {
    if dib.len() < 40 {
        return None;
    }
    let u32_at = |offset: usize| -> Option<u32> {
        dib.get(offset..offset + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let u16_at = |offset: usize| -> Option<u16> {
        dib.get(offset..offset + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };

    let header_size = u32_at(0)? as usize;
    let bit_count = u16_at(14)?;
    let compression = u32_at(16)?;
    let clr_used = u32_at(32)? as usize;

    // 像素数据在 header（+位域掩码/+调色板）之后
    let mut data_offset = header_size;
    if header_size == 40 && compression == 3 {
        // BI_BITFIELDS：三个 DWORD 掩码紧跟在 BITMAPINFOHEADER 后
        data_offset += 12;
    }
    if bit_count <= 8 {
        let colors = if clr_used > 0 {
            clr_used
        } else {
            1usize << bit_count
        };
        data_offset += colors * 4;
    }
    if data_offset >= dib.len() {
        return None;
    }

    match compression {
        // BI_JPEG / BI_PNG：payload 本身就是完整图流
        4 | 5 => {
            let format = if compression == 4 {
                image::ImageFormat::Jpeg
            } else {
                image::ImageFormat::Png
            };
            return image::load_from_memory_with_format(&dib[data_offset..], format).ok();
        }
        _ => {}
    }

    let mut bmp = Vec::with_capacity(dib.len() + 14);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&((dib.len() + 14) as u32).to_le_bytes());
    bmp.extend_from_slice(&[0u8; 4]);
    bmp.extend_from_slice(&((data_offset + 14) as u32).to_le_bytes());
    bmp.extend_from_slice(dib);
    image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp).ok()
}

/// 把 DIB 直接解码成 RGBA 像素（不经过中间的 PNG 编码/解码）。
pub fn decode_dib_rgba(dib: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let img = dib_to_image(dib)?.into_rgba8();
    let (width, height) = img.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some((img.into_raw(), width, height))
}

/// 旧链路：DIB → PNG 字节。
fn decode_dib_png(dib: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let img = dib_to_image(dib)?;
    let (width, height) = (img.width(), img.height());
    if width == 0 || height == 0 {
        return None;
    }
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some((png, width, height))
}

/// 写入 CF_HDROP 文件列表（资源管理器可粘贴）。调用方保证路径来自真实文件条目。
pub fn write_files(files: &[String]) -> Result<()> {
    if files.is_empty() {
        bail!("没有文件可写");
    }
    let mut wide: Vec<u16> = Vec::new();
    for f in files {
        wide.extend(f.encode_utf16());
        wide.push(0);
    }
    wide.push(0); // 列表结束的空结尾
    let header_len = 20usize;
    let mut buf = Vec::with_capacity(header_len + wide.len() * 2);
    buf.extend_from_slice(&(header_len as u32).to_le_bytes()); // pFiles：DROPFILES 头长度
    buf.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    buf.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    buf.extend_from_slice(&0u32.to_le_bytes()); // fNC
    buf.extend_from_slice(&1u32.to_le_bytes()); // fWide = UTF-16
    for unit in &wide {
        buf.extend_from_slice(&unit.to_le_bytes());
    }

    if !open_with_retry() {
        bail!("剪贴板被其他程序占用");
    }
    let _guard = Guard;
    unsafe {
        EmptyClipboard();
        let handle = GlobalAlloc(GMEM_MOVEABLE, buf.len());
        if handle == zero() {
            bail!("GlobalAlloc 失败");
        }
        let ptr = GlobalLock(handle as HGLOBAL);
        if ptr.is_null() {
            bail!("GlobalLock 失败");
        }
        std::ptr::copy_nonoverlapping(buf.as_ptr(), ptr as *mut u8, buf.len());
        GlobalUnlock(handle as HGLOBAL);
        if SetClipboardData(CF_HDROP, handle) == zero() {
            bail!("SetClipboardData 失败");
        }
    }
    Ok(())
}

/// 系统标记：`ExcludeClipboardContentFromMonitorProcessing` 或
/// `CanIncludeInClipboardHistory = 0` 都表示这份内容不应进入剪贴板历史。
/// 必须在读取正文/图片之前调用，排除项不接触内容本身。
pub fn is_history_excluded() -> bool {
    let id_exclude = format_id("ExcludeClipboardContentFromMonitorProcessing");
    let id_can = format_id("CanIncludeInClipboardHistory");
    if id_exclude == 0 && id_can == 0 {
        return false;
    }
    if id_exclude != 0 && unsafe { IsClipboardFormatAvailable(id_exclude) } != 0 {
        return true;
    }
    if id_can == 0 || unsafe { IsClipboardFormatAvailable(id_can) } == 0 {
        return false;
    }
    if !open_with_retry() {
        return false;
    }
    let _guard = Guard;
    unsafe {
        if id_exclude != 0 && !GetClipboardData(id_exclude).is_null() {
            return true;
        }
        let handle = GetClipboardData(id_can);
        if handle.is_null() {
            return false;
        }
        let ptr = GlobalLock(handle as HGLOBAL);
        if ptr.is_null() {
            return false;
        }
        let size = GlobalSize(handle as HGLOBAL) as usize;
        let value = if size >= 4 {
            std::ptr::read_unaligned(ptr as *const u32)
        } else {
            1
        };
        GlobalUnlock(handle as HGLOBAL);
        value == 0
    }
}

/// 把磁盘上的 PNG 以 CF_DIB 写回剪贴板，让任意程序都能粘贴。
pub fn write_image_file(path: &str) -> Result<()> {
    let bytes = std::fs::read(path)?;
    let img = image::load_from_memory(&bytes)
        .context("图片解码失败")?
        .to_rgba8();
    let (width, height) = img.dimensions();
    let mut bgra = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let p = img.get_pixel(x, y);
            bgra.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
    }
    write_image_bgra(&bgra, width, height)
}

/// 把一张自上而下 BGRA 的位图写进剪贴板（覆盖层/贴图直接调这个，不用先落盘）。
pub fn write_image_bgra(bgra: &[u8], width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        bail!("图片尺寸不支持");
    }
    let row = width as usize * 4;
    if bgra.len() < row * height as usize {
        bail!("像素缓冲偏小");
    }
    let pixels = row * height as usize;
    let mut buf = Vec::with_capacity(40 + pixels);
    buf.extend_from_slice(&40u32.to_le_bytes()); // biSize
    buf.extend_from_slice(&(width as i32).to_le_bytes());
    buf.extend_from_slice(&(height as i32).to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    buf.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    buf.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    buf.extend_from_slice(&(pixels as u32).to_le_bytes());
    buf.extend_from_slice(&2835u32.to_le_bytes()); // 72 dpi
    buf.extend_from_slice(&2835u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    // 32bpp BI_RGB 是自底向上的 BGRA
    for y in (0..height as usize).rev() {
        buf.extend_from_slice(&bgra[y * row..(y + 1) * row]);
    }

    if !open_with_retry() {
        bail!("剪贴板被其他程序占用");
    }
    let _guard = Guard;
    unsafe {
        EmptyClipboard();
        let handle = GlobalAlloc(GMEM_MOVEABLE, buf.len());
        if handle == zero() {
            bail!("GlobalAlloc 失败");
        }
        let ptr = GlobalLock(handle as HGLOBAL);
        if ptr.is_null() {
            bail!("GlobalLock 失败");
        }
        std::ptr::copy_nonoverlapping(buf.as_ptr(), ptr as *mut u8, buf.len());
        GlobalUnlock(handle as HGLOBAL);
        if SetClipboardData(CF_DIB, handle) == zero() {
            bail!("SetClipboardData 失败");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- 富文本 → 纯文本

/// 剪贴板里的 HTML 带一段 `StartHTML/StartFragment/EndFragment` 头，
/// 正文偏移是「相对整个缓冲区」的字节位置。
fn html_to_text(data: &[u8]) -> String {
    let raw = String::from_utf8_lossy(data);
    let start = header_offset(&raw, "StartFragment:");
    let end = header_offset(&raw, "EndFragment:");
    let fragment = match (start, end) {
        (Some(s), Some(e))
            if s < e && e <= raw.len() && raw.is_char_boundary(s) && raw.is_char_boundary(e) =>
        {
            &raw[s..e]
        }
        _ => &raw[..],
    };
    tidy(&strip_html(fragment))
}

fn header_offset(text: &str, key: &str) -> Option<usize> {
    // 头只在前几十行，翻全文没必要
    for line in text.lines().take(24) {
        if let Some(rest) = line.trim_end_matches('\r').strip_prefix(key) {
            return rest.trim().parse::<usize>().ok();
        }
    }
    None
}

fn tidy(text: &str) -> String {
    // 逐行 trim 后只保留有内容的行：HTML 的块级标签会连着吐换行，
    // 不收拾就会出现一堆空行。
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

/// 去标签、解实体、块级元素换行。`<script>/<style>` 里的内容整段丢掉。
fn strip_html(html: &str) -> String {
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut i = 0usize;
    let mut skip_tag: Option<String> = None;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            let mut j = i + 1;
            let mut closing = false;
            if j < bytes.len() && bytes[j] == b'/' {
                closing = true;
                j += 1;
            }
            let name_start = j;
            while j < bytes.len() && bytes[j].is_ascii_alphanumeric() {
                j += 1;
            }
            let name = html[name_start..j].to_ascii_lowercase();
            while j < bytes.len() && bytes[j] != b'>' {
                j += 1;
            }
            i = (j + 1).min(bytes.len());

            match skip_tag.as_deref() {
                Some(active) => {
                    if closing && name == active {
                        skip_tag = None;
                    }
                }
                None => {
                    if !closing && (name == "script" || name == "style") {
                        skip_tag = Some(name);
                        continue;
                    }
                    let is_block = matches!(
                        name.as_str(),
                        "p" | "div"
                            | "br"
                            | "li"
                            | "tr"
                            | "h1"
                            | "h2"
                            | "h3"
                            | "h4"
                            | "h5"
                            | "h6"
                            | "blockquote"
                            | "section"
                    );
                    if is_block {
                        // 开标签或闭标签都只要一个换行，连续换行留给 tidy 收
                        out.push('\n');
                    }
                    if name == "td" || name == "th" {
                        out.push('\t');
                    }
                }
            }
            continue;
        }

        let mut j = i;
        while j < bytes.len() && bytes[j] != b'<' {
            j += 1;
        }
        if skip_tag.is_none() {
            out.push_str(&decode_entities(&html[i..j]));
        }
        i = j;
    }
    out
}

fn decode_entities(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&' {
            if let Some(semi) = text[i..].find(';').map(|k| i + k) {
                if semi > i + 1 && semi - i <= 12 {
                    if let Some(ch) = entity(&text[i + 1..semi]) {
                        out.push(ch);
                        i = semi + 1;
                        continue;
                    }
                }
            }
        }
        let ch = text[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn entity(name: &str) -> Option<char> {
    let named = match name {
        "nbsp" => Some(' '),
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "mdash" => Some('—'),
        "ndash" => Some('–'),
        "hellip" => Some('…'),
        "ldquo" => Some('“'),
        "rdquo" => Some('”'),
        "lsquo" => Some('‘'),
        "rsquo" => Some('’'),
        "middot" => Some('·'),
        "times" => Some('×'),
        "copy" => Some('©'),
        "reg" => Some('®'),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    if let Some(hex) = name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
        return u32::from_str_radix(hex, 16).ok().and_then(char::from_u32);
    }
    if let Some(dec) = name.strip_prefix('#') {
        return dec.parse::<u32>().ok().and_then(char::from_u32);
    }
    None
}

/// RTF 极其啰嗦，这里只求「把字捞出来」：跳过字体/样式等目标组，
/// 认 `\par \line \tab \uN \'hh` 这几种最要紧的控制词。
fn rtf_to_text(rtf: &str) -> String {
    const SKIP_DESTS: [&str; 13] = [
        "fonttbl",
        "colortbl",
        "stylesheet",
        "info",
        "pict",
        "object",
        "header",
        "footer",
        "themedata",
        "generator",
        "listtable",
        "datastore",
        "latentstyles",
    ];

    let bytes = rtf.as_bytes();
    let mut out = String::with_capacity(rtf.len() / 3);
    let mut i = 0usize;
    let mut depth = 0i32;
    let mut skip_depth: Option<i32> = None;
    let mut uc_skip = 0usize;

    while i < bytes.len() {
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
                if skip_depth.is_none() {
                    let mut j = i;
                    while j < bytes.len() && bytes[j] == b' ' {
                        j += 1;
                    }
                    if bytes.get(j) == Some(&b'\\') {
                        if bytes.get(j + 1) == Some(&b'*') {
                            skip_depth = Some(depth);
                        } else {
                            let mut k = j + 1;
                            let mut name = String::new();
                            while k < bytes.len() && bytes[k].is_ascii_alphabetic() {
                                name.push(bytes[k] as char);
                                k += 1;
                            }
                            if SKIP_DESTS.contains(&name.as_str()) {
                                skip_depth = Some(depth);
                            }
                        }
                    }
                }
            }
            b'}' => {
                if skip_depth == Some(depth) {
                    skip_depth = None;
                }
                depth -= 1;
                i += 1;
            }
            b'\\' => {
                match bytes.get(i + 1).copied() {
                    // \'hh：单字节 ANSI，按 cp1252 近似
                    Some(b'\'') => {
                        let hex = rtf.get(i + 2..i + 4).unwrap_or("");
                        if let Ok(v) = u8::from_str_radix(hex, 16) {
                            if skip_depth.is_none() {
                                out.push(cp1252(v));
                            }
                            i += 4;
                        } else {
                            i += 2;
                        }
                    }
                    // 转义的 \{ \} \\
                    Some(b'\\') | Some(b'{') | Some(b'}') => {
                        if skip_depth.is_none() {
                            out.push(bytes[i + 1] as char);
                        }
                        i += 2;
                    }
                    Some(b'~') => {
                        if skip_depth.is_none() {
                            out.push(' ');
                        }
                        i += 2;
                    }
                    Some(_) => {
                        let mut k = i + 1;
                        let mut name = String::new();
                        while k < bytes.len() && bytes[k].is_ascii_alphabetic() {
                            name.push(bytes[k] as char);
                            k += 1;
                        }
                        let neg = bytes.get(k) == Some(&b'-');
                        if neg {
                            k += 1;
                        }
                        let mut num: i64 = 0;
                        while k < bytes.len() && bytes[k].is_ascii_digit() {
                            num = num * 10 + (bytes[k] - b'0') as i64;
                            k += 1;
                        }
                        let num = if neg { -num } else { num };
                        if bytes.get(k) == Some(&b' ') {
                            k += 1;
                        }
                        i = k;
                        if skip_depth.is_some() {
                            continue;
                        }
                        match name.as_str() {
                            "par" | "line" | "sect" | "page" => out.push('\n'),
                            "tab" => out.push('\t'),
                            "u" => {
                                let code = if num < 0 { num + 65536 } else { num };
                                if let Some(ch) = char::from_u32(code as u32) {
                                    out.push(ch);
                                }
                                uc_skip = 1;
                            }
                            _ => {}
                        }
                    }
                    None => i += 1,
                }
            }
            _ => {
                // 普通字符；`\uN?` 后面那个 fallback 字节要跳过
                if uc_skip > 0 {
                    uc_skip -= 1;
                    i += 1;
                    continue;
                }
                let ch = rtf[i..].chars().next().unwrap_or(' ');
                if skip_depth.is_none() && ch != '\r' && ch != '\n' {
                    out.push(ch);
                }
                i += ch.len_utf8();
            }
        }
    }
    tidy(&out)
}

fn cp1252(v: u8) -> char {
    match v {
        0x80 => '€',
        0x91 => '‘',
        0x92 => '’',
        0x93 => '“',
        0x94 => '”',
        0x95 => '•',
        0x96 => '–',
        0x97 => '—',
        0x85 => '…',
        _ => char::from_u32(v as u32).unwrap_or(' '),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_fragment_becomes_text() {
        // 按真实格式拼头：偏移是「相对整个缓冲区」的字节位置
        let frag = "<b>hello</b>&amp;world<br>second &lt;tag&gt;";
        let prefix = "<html><body><!--StartFragment-->";
        let suffix = "<!--EndFragment--></body></html>";
        let body = format!("{prefix}{frag}{suffix}");
        let stub = "Version:0.9\r\nStartHTML:0000000000\r\nEndHTML:0000000000\r\nStartFragment:0000000000\r\nEndFragment:0000000000\r\n";
        let (start, end) = (stub.len(), stub.len() + body.len());
        let (start_frag, end_frag) = (start + prefix.len(), start + prefix.len() + frag.len());
        let header = format!(
            "Version:0.9\r\nStartHTML:{start:010}\r\nEndHTML:{end:010}\r\nStartFragment:{start_frag:010}\r\nEndFragment:{end_frag:010}\r\n"
        );
        let data = format!("{header}{body}");
        assert_eq!(html_to_text(data.as_bytes()), "hello&world\nsecond <tag>");
    }

    #[test]
    fn html_skips_script_and_styles() {
        let html =
            "<div>before</div><style>.a{color:red}</style><script>var x=1</script><div>after</div>";
        assert_eq!(
            strip_html(html).split_whitespace().collect::<Vec<_>>(),
            vec!["before", "after"]
        );
    }

    #[test]
    fn html_without_header_still_works() {
        let text = html_to_text(b"<p>alpha</p><p>beta</p>");
        assert_eq!(text, "alpha\nbeta");
    }

    #[test]
    fn rtf_skips_font_table_and_keeps_paragraphs() {
        let rtf = r"{\rtf1\ansi{\fonttbl{\f0 Arial;}}{\colortbl;\red0\green0\blue0;}\f0 Hello\par World\tab end}";
        assert_eq!(rtf_to_text(rtf), "Hello\nWorld\tend");
    }

    #[test]
    fn rtf_unicode_escape() {
        let rtf = r"{\rtf1\ansi \u20320?\u22909?}";
        assert_eq!(rtf_to_text(rtf), "你好");
    }
}
