#![cfg(all(windows, feature = "symbol-preview"))]
use hyper_lsp_core::{shared::*, *};
use hyper_rust_lsp::core::SharedRust;
use std::sync::Arc;
const ROOT: &str = "file:///demo/";
const LIB: &str = "file:///demo/src/lib.rs";
fn saved(uri: &str, text: &str) -> Change {
    Change::Saved {
        uri: uri.into(),
        text: text.into(),
    }
}
#[test]
fn empty_module_has_distinct_sealed_projection() {
    let rt = Runtime::new("W", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 2 << 20).unwrap();
    rt.apply(&[saved(LIB, "// intentionally empty")]).unwrap();
    let s = rt.session("a").unwrap();
    let v = s.view(rust.analysis(), LIB).unwrap();
    let f = s.facts(&v, &Cancellation::default()).unwrap();
    assert!(
        f.as_slice().ends_with(b"RSY1"),
        "empty symbols must be distinguishable from a legacy payload"
    );
}
