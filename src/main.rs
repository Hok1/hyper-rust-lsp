use serde_json::{Value, json};
use std::{fs, path::Path};
use url::Url;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
mod scan;
fn read_sources(root: &Path) -> Result<Vec<(String, String)>> {
    scan::sources(root, Some(20_000_000))
}
fn execute() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let arg = |k: &str| {
        args.windows(2)
            .find(|p| p[0] == k)
            .map(|p| p[1].as_str())
            .ok_or("missing argument")
    };
    match args.first().map(String::as_str) {
        Some("--version") => println!("{}", env!("CARGO_PKG_VERSION")),
        Some("index" | "query") => {
            let request = if args[0] == "query" {
                Some(serde_json::from_slice::<hyper_lsp_core::Request>(
                    &fs::read(arg("--request")?)?,
                )?)
            } else {
                None
            };
            let cache = if args.iter().any(|s| s == "--cache-dir") {
                Some(Path::new(arg("--cache-dir")?))
            } else {
                None
            };
            let response = oneshot::run(
                Path::new(arg("--root")?),
                request,
                cache,
                args.iter().any(|s| s == "--cache-stats"),
            )?;
            println!("{response}");
            if !matches!(response["status"].as_str(), Some("ok" | "partial")) {
                std::process::exit(1)
            }
        }
        _ => return Err("unknown command".into()),
    }
    Ok(())
}
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--stdio") {
        if let Err(e) = hyper_rust_lsp::serve_stdio() {
            eprintln!("{e}");
            std::process::exit(1)
        }
        return;
    }
    if let Err(e) = execute() {
        println!(
            "{}",
            json!({"status":if e.to_string()=="budgetExceeded"{"budgetExceeded"}else{"error"},"reason":e.to_string()})
        );
        std::process::exit(1)
    }
}

mod oneshot;
