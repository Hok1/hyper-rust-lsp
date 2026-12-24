mod shared;
use hyper_lsp_core::LanguageProvider;
fn main() {
    let provider = hyper_rust_lsp::core::create_provider(shared::host(), shared::ROOT).unwrap();
    let handle = provider
        .attach("sample", serde_json::Value::Null, 32768)
        .unwrap();
    shared::run(&handle, Some(&provider));
    provider.release(&handle, None, "done");
}
