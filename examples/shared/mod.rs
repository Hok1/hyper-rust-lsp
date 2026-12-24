use hyper_lsp_core::{
    Budget, Cancellation, Change, Document, Handle, Status, hosted::*, shared::Runtime,
};
use std::sync::Arc;
pub const ROOT: &str = "file:///sample/";
const DOC: &str = "file:///sample/src/lib.rs";
pub fn host() -> Runtime {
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
    let rt = Runtime::new("sample", ROOT, Arc::new(Budget::new(4 << 20))).unwrap();
    rt.apply(
        &files
            .into_iter()
            .map(|(uri, text)| Change::Saved {
                uri: uri.into(),
                text: text.into(),
            })
            .collect::<Vec<_>>(),
    )
    .unwrap();
    rt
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
