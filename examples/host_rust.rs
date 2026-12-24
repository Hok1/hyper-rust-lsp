mod shared;
use hyper_lsp_core::LanguageProvider;
use hyper_rust_lsp::core::SharedRust;
fn main() {
    let rt = shared::host();
    let rust = SharedRust::install(&rt, shared::ROOT, "sample", 2 << 20).unwrap();
    let session = rt.session("sample").unwrap();
    let (provider, h) = rust.bind(session, 32768).unwrap();
    shared::run(&h, Some(&provider));
    assert_eq!(rust.parses(), 1);
    provider.release(&h, None, "done");
}
