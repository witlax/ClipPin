//! 开发自测：把一张 PNG 写进剪贴板（CF_DIB），验证图片回贴链路。
//! 用法：cargo run --release --example image_clipboard -- <png 路径>

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("用法: image_clipboard <png 路径>");
        std::process::exit(2);
    };
    match clippin_core::clipboard::write_image_file(&path) {
        Ok(()) => println!("OK 已写入剪贴板: {path}"),
        Err(err) => {
            eprintln!("失败: {err}");
            std::process::exit(1);
        }
    }
}
