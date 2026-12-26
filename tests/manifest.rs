use hyper_lsp_core::{
    shared::{Runtime, WorkspaceFiles},
    *,
};
use hyper_rust_lsp::core::SharedRust;
use std::{collections::BTreeMap, sync::Arc};
const ROOT: &str = "file:///pair/";
const MAIN: &str = "file:///pair/app/src/main.rs";
const MODEL: &str = "file:///pair/api/src/model.rs";
struct Inventory(BTreeMap<String, Arc<str>>);
impl WorkspaceFiles for Inventory {
    fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
        for uri in self.0.keys() {
            f(uri)?
        }
        Ok(())
    }
    fn read(&self, uri: &str) -> Result<Arc<str>> {
        self.0.get(uri).cloned().ok_or(Error::Missing)
    }
}
fn inventory() -> Inventory {
    macro_rules! file {
        ($p:literal) => {
            (
                format!("{ROOT}{}", $p),
                Arc::<str>::from(include_str!(concat!("../fixtures/pair/", $p))),
            )
        };
    }
    Inventory(
        [
            file!("Cargo.toml"),
            file!("api/Cargo.toml"),
            file!("app/Cargo.toml"),
            file!("app/src/main.rs"),
            file!("api/src/lib.rs"),
            file!("api/src/model.rs"),
        ]
        .into(),
    )
}
#[test]
fn nonresident_alias_and_overlay_are_bound_to_one_revision() {
    let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 1 << 20).unwrap();
    let session = rt.session("a").unwrap();
    let files = Arc::new(inventory());
    let bind = || {
        rust.bind_with_files(session.clone(), files.clone(), 65536)
            .unwrap()
    };
    let (p, h) = bind();
    assert!(h.list().is_empty());
    let request = |h: &Handle| -> Request {
        serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"alias","sessionId":"a","revision":h.revision(),"operation":"definition","document":{"uri":MAIN,"version":1},"position":{"line":2,"character":14}})).unwrap()
    };
    let c = Cancellation::default();
    let q = request(&h);
    let hit = collect(&p, &h, &q, &c);
    assert_eq!(hit.direct(&q).unwrap().uri, MODEL);
    assert!(h.list().is_empty());
    rt.apply(&[Change::Edit {
        session: "a".into(),
        document: Document {
            uri: MODEL.into(),
            version: 2,
        },
        text: "\npub trait Render {}".into(),
    }])
    .unwrap();
    assert_eq!(collect(&p, &h, &q, &c).status, Status::Stale);
    let (p, h) = bind();
    let q = request(&h);
    let result = collect(&p, &h, &q, &c);
    assert_eq!(result.direct(&q).unwrap().range.start.line, 1);
}

#[test]
fn unreachable_source_does_not_consume_query_input_lease() {
    let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 1 << 20).unwrap();
    let mut files = inventory();
    files.0.insert(
        format!("{ROOT}api/src/orphan.rs"),
        " ".repeat(100_000).into(),
    );
    let (p, h) = rust
        .bind_with_files(rt.session("a").unwrap(), Arc::new(files), 65536)
        .unwrap();
    let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"alias","sessionId":"a","revision":h.revision(),"operation":"definition","document":{"uri":MAIN,"version":1},"position":{"line":2,"character":14}})).unwrap();
    let hit = collect(&p, &h, &q, &Cancellation::default());
    assert_eq!(hit.status, Status::Ok);
    assert_eq!(hit.direct(&q).unwrap().uri, MODEL);
}

#[test]
fn missing_module_and_cancellation_do_not_yield_a_complete_manifest_answer() {
    let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 1 << 20).unwrap();
    let mut files = inventory();
    files.0.remove(MODEL);
    let (p, h) = rust
        .bind_with_files(rt.session("a").unwrap(), Arc::new(files), 65536)
        .unwrap();
    let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"alias","sessionId":"a","revision":h.revision(),"operation":"definition","document":{"uri":MAIN,"version":1},"position":{"line":2,"character":14}})).unwrap();
    let c = Cancellation::default();
    let missing = collect(&p, &h, &q, &c);
    assert_eq!(missing.status, Status::Partial);
    assert!(!missing.complete && missing.direct(&q).is_none());
    c.cancel();
    assert_eq!(collect(&p, &h, &q, &c).status, Status::Cancelled);
}

#[test]
fn broken_nonresident_module_parses_once_and_stays_partial() {
    let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 1 << 20).unwrap();
    let mut files = inventory();
    files.0.insert(MODEL.into(), "pub trait Render {".into());
    let (p, h) = rust
        .bind_with_files(rt.session("a").unwrap(), Arc::new(files), 65536)
        .unwrap();
    let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"alias","sessionId":"a","revision":h.revision(),"operation":"definition","document":{"uri":MAIN,"version":1},"position":{"line":2,"character":14}})).unwrap();
    let page = collect(&p, &h, &q, &Cancellation::default());
    assert_eq!(page.status, Status::Partial);
    assert!(page.direct(&q).is_none());
    assert_eq!(rust.parses(), 3);
}
