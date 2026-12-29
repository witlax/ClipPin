//! 开发用小工具：从命令行给 daemon 发一条 IPC 命令。
//!
//! ```text
//! cargo run --example ipc_cli -- ping
//! cargo run --example ipc_cli -- open-panel
//! cargo run --example ipc_cli -- settings
//! cargo run --example ipc_cli -- capture
//! cargo run --example ipc_cli -- pin 12
//! cargo run --example ipc_cli -- delete 12
//! cargo run --example ipc_cli -- clear
//! cargo run --example ipc_cli -- reload
//! cargo run --example ipc_cli -- shutdown
//! ```

use clippin_core::ipc::{call, Request};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "ping".to_owned());
    let id = args.next().and_then(|v| v.parse::<i64>().ok());

    let request = match command.as_str() {
        "ping" => Request::Ping,
        "open-panel" | "panel" => Request::OpenPanel,
        "settings" => Request::OpenSettings,
        "capture" | "shot" => Request::StartCapture,
        "pin" => Request::TogglePin(id.unwrap_or(0)),
        "delete" | "del" => Request::Delete(id.unwrap_or(0)),
        "clear" => Request::ClearUnpinned,
        "reload" => Request::ReloadConfig,
        "shutdown" | "quit" => Request::Shutdown,
        other => anyhow::bail!("未知命令: {other}"),
    };

    match call(&request)? {
        clippin_core::ipc::Response::Ok => println!("OK"),
        clippin_core::ipc::Response::Err(err) => println!("ERR: {err}"),
        clippin_core::ipc::Response::ConfigApplied { rev } => println!("OK rev={rev}"),
        clippin_core::ipc::Response::ConfigSnapshot { rev, toml } => {
            println!("SNAPSHOT rev={rev}\n{toml}")
        }
    }
    Ok(())
}
