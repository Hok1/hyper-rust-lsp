use hyper_lsp_core::{Cancellation, Document, Handle, MemoryHost, Status, hosted::*};
use std::sync::Arc;
pub const ROOT: &str = "file:///sample/";
const DOC: &str = "file:///sample/src/lib.rs";
pub fn host() -> Arc<MemoryHost> {
    let files = [
        (
            "file:///sample/Cargo.toml",
            "[package]\nname='sample'\nversion='0.1.0'",
        ),
        (
            DOC,
            "trait Draw {fn draw(&self);} struct S; impl Draw for S {fn draw(&self){}}",
        ),
    ];
    Arc::new(MemoryHost::new(
        ROOT,
        65536,
        1,
        files
            .into_iter()
            .map(|(k, v)| (k.to_owned(), Arc::from(v)))
            .collect(),
    ))
}
pub fn run(h: &Handle, ext: Option<&dyn HostedProvider>) {
    let view = Hosted::new(h, "sample", &|| 1, std::hint::black_box(ext));
    let request = |id| {
        view.query(
            id,
            Document {
                uri: DOC.to_string(),
                version: 1,
            },
            None,
            20,
        )
    };
    let c = Cancellation::default();
    let outline = view.structure(&request("1"), &c);
    let edges = view.relations(&request("2"), &c);
    let expected = if ext.is_some() {
        Status::Ok
    } else {
        Status::Unsupported
    };
    assert_eq!((outline.status, edges.status), (expected, expected));
    if ext.is_some() {
        assert_eq!((outline.items.len(), edges.items.len()), (5, 4));
    }
    println!("{} {}", outline.items.len(), edges.items.len());
}
