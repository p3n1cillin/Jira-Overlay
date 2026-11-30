//! Writes the app icon: `app.ico` (16–256 px) and an `app.png` preview.
//!
//! ```text
//! cargo run -p jo-overlay --example app_icon            # into jira-overlay/assets
//! cargo run -p jo-overlay --example app_icon -- <dir>   # somewhere else
//! ```
//!
//! The output is deterministic: running it again rewrites the same bytes.

use std::path::PathBuf;

fn main() -> std::io::Result<()> {
    let dir = std::env::args_os().nth(1).map_or_else(
        || PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("jira-overlay").join("assets"),
        PathBuf::from,
    );
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("app.ico"), jo_overlay::app_icon::ico())?;
    std::fs::write(dir.join("app.png"), jo_overlay::app_icon::png(256))?;
    println!("Wrote app.ico and app.png to {}", dir.display());
    Ok(())
}
