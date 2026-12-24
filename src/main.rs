use hyper_rust_lsp::{Provider, create_provider};
use serde_json::{Value, json};
use std::{fs, path::Path};
use url::Url;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn load(root: &Path, w: &str) -> Result<Provider> {
    let root = root.canonicalize()?;
    let uri = Url::from_directory_path(&root).map_err(|_| "invalid root")?;
    let files = read_sources(&root)?;
    Ok(create_provider(uri.as_str(), w, borrow_sources(&files))?)
}
fn borrow_sources(files: &[(String, String)]) -> Vec<(&str, &str)> {
    files
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect()
}
fn read_sources(root: &Path) -> Result<Vec<(String, String)>> {
    let mut stack = vec![root.to_owned()];
    let mut visited = std::collections::BTreeSet::new();
    let mut files = vec![];
    let mut left = 20_000_000u64;
    while let Some(dir) = stack.pop() {
        if !visited.insert(dir.canonicalize()?) {
            continue;
        }
        for ent in fs::read_dir(dir)? {
            let ent = ent?;
            let path = ent.path();
            let ty = ent.file_type()?;
            if ty.is_symlink() || !path.canonicalize()?.starts_with(root) {
                continue;
            }
            if ty.is_dir() {
                if !matches!(
                    ent.file_name().to_str(),
                    Some("target" | ".git" | "node_modules")
                ) {
                    stack.push(path)
                }
            } else if ty.is_file()
                && (path.ends_with("Cargo.toml") || path.extension().is_some_and(|e| e == "rs"))
            {
                left = left
                    .checked_sub(ent.metadata()?.len() + 128)
                    .ok_or("budgetExceeded")?;
                files.push((
                    path.strip_prefix(root)?
                        .to_str()
                        .ok_or("invalid filename")?
                        .replace('\\', "/"),
                    fs::read_to_string(path)?,
                ));
            }
        }
    }
    Ok(files)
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
        if let Err(e) = stdio::serve() {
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
mod stdio;

mod oneshot;
