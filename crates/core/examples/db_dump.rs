//! 开发用小工具：把最近几条记录打出来，验证「忽略自身写入」这类改动用。
//!
//! ```text
//! cargo run -q --release --example db_dump
//! cargo run -q --release --example db_dump -- 20
//! ```

use clippin_core::{db::Store, paths};

fn main() -> anyhow::Result<()> {
    let limit = std::env::args()
        .nth(1)
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(10);
    let store = Store::open(&paths::db_path())?;
    let items = store.recent(limit)?;
    println!("total={} shown={}", store.count()?, items.len());
    for item in items {
        let head: String = item.preview.chars().take(34).collect();
        let head = head.replace(['\r', '\n'], " ");
        println!(
            "#{:<5} {} pin={} t={} {}",
            item.id,
            item.kind.as_str(),
            item.pinned as i32,
            item.created_at,
            head
        );
    }
    Ok(())
}
