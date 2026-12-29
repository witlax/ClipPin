//! 抓屏与图像基础设施：BitBlt 全屏抓取、裁切、PNG/JPEG 读写、离屏 DIB。

pub mod dib;
pub mod fallback;
pub mod screen;

pub use dib::{premultiply, Dib};
pub use fallback::{capture_desktop_composited, capture_window, looks_blank};
pub use screen::{
    capture_screen, capture_screen_wgc, capture_screen_with_options, load_png, save_image,
    save_png, to_png_bytes, to_rgba, virtual_screen, Frame, ScreenRect,
};
