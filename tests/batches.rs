use hyper_lsp_core::{Cancellation, LanguageProvider, MemoryHost, Status, collect};
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};
type Files = BTreeMap<String, Arc<str>>;
fn fixture() -> Files {
    let mut files = Files::from([
        (
            "Cargo.toml".into(),
            "[package]\nname='scope'\nversion='0.1.0'\nedition='2021'\n".into(),
        ),
        ("src/lib.rs".into(), "pub mod tail;".into()),
        ("src/tail.rs".into(), "pub struct Crossing;".into()),
    ]);
    for i in 0..254 {
        files.insert(format!("src/dummy{i}.rs"), "// filler".into());
    }
    files
}
fn query(files: Files) -> hyper_lsp_core::Page {
    let root = "file:///demo/";
    let host = Arc::new(MemoryHost::new(
        root,
        32768,
        1,
        files
            .into_iter()
            .map(|(k, v)| (format!("{root}{k}"), v))
            .collect(),
    ));
    let provider = hyper_rust_lsp::core::create_provider(host, root).unwrap();
    let h = provider.attach("W", json!(null), 16384).unwrap();
    let r=serde_json::from_value(json!({"contract":"H1","requestId":"r","workspaceId":"W","sessionId":"s","revision":1,"operation":"workspaceSymbol","query":"Crossing","limit":10})).unwrap();
    let page = collect(&provider, &h, &r, &Cancellation::default());
    provider.release(&h, None, "done");
    page
}
#[test]
fn crate_cross_batch() {
    let files = fixture();
    assert_eq!(files.len(), 257);
    let full = query(files.clone());
    assert_eq!(full.status, Status::Ok);
    assert!(full.complete);
    assert_eq!(full.items.len(), 1);
    assert_eq!(full.items[0].uri, "file:///demo/src/tail.rs");
    let mut first = files.clone();
    let last = first.split_off("src/tail.rs");
    assert_eq!(first.len(), 256);
    for page in [query(first), query(last)] {
        assert!(page.items.is_empty() && !page.complete && page.status == Status::Partial);
    }
    let selected = select(&files).unwrap();
    assert_eq!(selected.len(), 3);
    let bounded = query(selected);
    assert_eq!(bounded, full);
}

fn select(files: &Files) -> hyper_lsp_core::Result<Files> {
    hyper_rust_lsp::bounded_crate(256, 16384, |path, _| Ok(files.get(path).cloned()))
}
#[test]
fn crossing_names_do_not_collapse_or_include_orphans() {
    let mut files = fixture();
    files.insert("src/lib.rs".into(), "pub mod dummy0; pub mod tail;".into());
    for n in [0, 1] {
        files.insert(format!("src/dummy{n}.rs"), "pub struct Crossing;".into());
    }
    let selected = select(&files).unwrap();
    assert_eq!(selected.len(), 4);
    let page = query(selected);
    assert!(page.complete);
    assert_eq!(
        page.items
            .iter()
            .map(|i| i.uri.as_str())
            .collect::<Vec<_>>(),
        ["file:///demo/src/dummy0.rs", "file:///demo/src/tail.rs"]
    );
}
#[test]
fn partial_inputs_never_publish_a_truncated_crate() {
    use hyper_lsp_core::Error;
    let mut files = fixture();
    for (count, bytes) in [(2, 16384), (256, 64)] {
        assert_eq!(
            hyper_rust_lsp::bounded_crate(count, bytes, |path, _| Ok(files.get(path).cloned())),
            Err(Error::BudgetExceeded)
        );
    }
    files.remove("src/tail.rs");
    assert_eq!(select(&files), Err(Error::Missing));
    files.insert("src/tail/mod.rs".into(), "pub struct Crossing;".into());
    assert_eq!(query(select(&files).unwrap()).items.len(), 1);
    files.insert("src/tail.rs".into(), "pub struct Crossing;".into());
    assert_eq!(select(&files), Err(Error::Conflict));
}
#[test]
fn conditional_symbols_require_fallback() {
    let mut files = fixture();
    for (path, text) in [
        ("src/lib.rs", "#[cfg(windows)] pub mod tail;"),
        ("src/tail.rs", "#[cfg(windows)] pub struct Crossing;"),
    ] {
        let old = files.insert(path.into(), text.into()).unwrap();
        assert_eq!(select(&files), Err(hyper_lsp_core::Error::Unavailable));
        files.insert(path.into(), old);
    }
}
#[test]
fn no_manifest_or_stale_read_never_becomes_an_empty_success() {
    use hyper_lsp_core::Error;
    let mut files = fixture();
    assert_eq!(
        hyper_rust_lsp::bounded_crate(3, 16384, |path, _| {
            if path == "src/tail.rs" {
                return Err(Error::Stale);
            }
            assert!(!path.contains("dummy"));
            Ok(files.get(path).cloned())
        }),
        Err(Error::Stale)
    );
    files.remove("Cargo.toml");
    assert_eq!(select(&files), Err(Error::Missing));
    let page = query(files);
    assert_eq!(page.status, Status::Partial);
    assert!(!page.complete);
}
