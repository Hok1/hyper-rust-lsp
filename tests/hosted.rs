use hyper_lsp_core::{hosted::*, *};
use hyper_rust_lsp::core::{RustProvider, create_provider};
use std::{
    sync::Arc,
    sync::atomic::{AtomicU64, Ordering},
};
const ROOT: &str = "file:///fixture/";
const LIB: &str = "src/lib.rs";
const CARGO: &str = "[package]\nname='fixture'\nversion='0.1.0'";
fn setup(files: &[(&str, &str)]) -> (RustProvider, Handle) {
    let files = files
        .iter()
        .map(|(p, t)| (format!("{ROOT}{p}"), Arc::from(*t)))
        .collect();
    let p = create_provider(Arc::new(MemoryHost::new(ROOT, 131072, 3, files)), ROOT).unwrap();
    let h = p
        .attach("workspace", serde_json::Value::Null, 65536)
        .unwrap();
    (p, h)
}
fn doc(path: &str) -> Document {
    Document {
        uri: format!("{ROOT}{path}"),
        version: 1,
    }
}
fn pos(line: u32, character: u32) -> Position {
    Position { line, character }
}
fn window(line: u32) -> Range {
    Range {
        start: pos(line, 0),
        end: pos(line + 1, 0),
    }
}
const SRC: &str = "pub mod api {\n pub trait Read<T> {\n  fn read(&self, x: Vec<T>) -> Option<T>;\n }\n pub struct S;\n impl Read<u8> for S {\n  fn read(&self, x: Vec<u8>) -> Option<u8> {\n   x.into_iter().next()\n  }\n }\n}\n/*😀*/ fn end() {}";
#[test]
fn outline() {
    let (p, h) = setup(&[("Cargo.toml", CARGO), (LIB, SRC)]);
    let v = Hosted::new(&h, "s", &|| 1, Some(&p));
    let c = Cancellation::default();
    let page = v.structure(&v.query("q", doc(LIB), None, 20), &c);
    assert_eq!(page.status, Status::Ok, "{:?}", page.reason);
    let d = &page.items;
    assert_eq!(d.len(), 7);
    assert_eq!(
        d[0].range,
        Range {
            start: pos(0, 0),
            end: pos(10, 1)
        }
    );
    assert_eq!(d[2].parent_id.as_ref(), Some(&d[1].symbol_id));
    assert_eq!(d[5].parent_id.as_ref(), Some(&d[4].symbol_id));
    assert_eq!(
        d[5].range,
        Range {
            start: pos(6, 2),
            end: pos(8, 3)
        }
    );
    assert_eq!(
        d[5].selection,
        Range {
            start: pos(6, 5),
            end: pos(6, 9)
        }
    );
    assert_eq!(
        d[5].parameter_types,
        Some(vec![Some("&self".into()), Some("Vec<u8>".into())])
    );
    assert_eq!(d[5].return_type.as_deref(), Some("Option<u8>"));
    assert_eq!(
        d[2].signature.as_deref(),
        Some("fn read(&self, x: Vec<T>) -> Option<T>")
    );
    assert_eq!(d[6].selection.start, pos(11, 10));
    assert_eq!(d[6].parameter_types, Some(vec![]));
    let w = v.structure(&v.query("win", doc(LIB), Some(window(7)), 20), &c);
    assert_eq!(
        w.items.iter().map(|d| d.kind.as_str()).collect::<Vec<_>>(),
        ["module", "impl", "method"]
    );
}

#[test]
fn edges() {
    let (p, h) = setup(&[
        ("Cargo.toml", CARGO),
        (
            LIB,
            "pub mod api; mod other { pub trait Read {fn read(&self);} }\nstruct S;\nimpl crate::api::Read for S {\n fn read(&self){}\n}\nimpl S { fn read(&self){} }",
        ),
        ("src/api.rs", "pub trait Read {\n fn read(&self);\n}"),
    ]);
    let epoch = AtomicU64::new(1);
    let generation = || epoch.load(Ordering::Relaxed);
    let v = Hosted::new(&h, "s", &generation, Some(&p));
    let c = Cancellation::default();
    let first = v.relations(&v.query("r", doc(LIB), None, 1), &c);
    assert_eq!(first.status, Status::Ok, "{:?}", first.reason);
    assert_eq!(first.items[0].kind, RelationKind::Implements);
    let next = first.next_query("next").unwrap();
    let second = v.relations(&next, &c);
    assert!(!second.has_more());
    assert_eq!(second.items[0].kind, RelationKind::Override);
    let reverse = v.relations(&v.query("back", doc("src/api.rs"), None, 5), &c);
    assert_eq!(
        reverse.items.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [RelationKind::ImplementedBy, RelationKind::OverriddenBy]
    );
    let api = v.structure(&v.query("struct", doc("src/api.rs"), None, 5), &c);
    assert_eq!(second.items[0].target.symbol_id, api.items[1].symbol_id);
    assert_eq!(
        reverse.items[1].target.symbol_id,
        second.items[0].source.symbol_id
    );
    let visible = v.relations(&v.query("w", doc(LIB), Some(window(3)), 5), &c);
    assert_eq!(visible.items.len(), 1);
    assert_eq!(visible.items[0].source.selection.start, pos(3, 4));
    assert_eq!(visible.items[0].target.document, doc("src/api.rs"));
    epoch.store(2, Ordering::Relaxed);
    assert_eq!(v.relations(&next, &c).status, Status::Stale);
}

#[test]
fn partial_does_not_guess() {
    for (manifest, text) in [
        (None, "trait T {} struct S; impl T for S {}"),
        (
            Some(CARGO),
            "trait T {} struct S; #[cfg(windows)] impl T for S {}",
        ),
        (
            Some(CARGO),
            "mod unrelated { pub trait T {} } struct S; impl T for S {}",
        ),
        (
            Some(CARGO),
            "mod missing; trait T {} struct S; impl T for S {}",
        ),
    ] {
        let mut files = vec![(LIB, text)];
        if let Some(m) = manifest {
            files.push(("Cargo.toml", m));
        }
        let (p, h) = setup(&files);
        let v = Hosted::new(&h, "s", &|| 1, Some(&p));
        let q = v.query("q", doc(LIB), None, 10);
        let c = Cancellation::default();
        let page = v.relations(&q, &c);
        assert_eq!(page.status, Status::Partial);
        assert!(page.items.is_empty());
        assert!(page.reason.is_some_and(|r| !r.trim().is_empty()));
        if manifest.is_none() || text.contains("cfg") {
            let outline = v.structure(&q, &c);
            assert_eq!(outline.status, Status::Partial);
            assert!(!outline.items.is_empty());
        }
    }
}

#[test]
fn same_names_and_generics() {
    let source = "mod a {pub trait T<V>{fn get(&self)->V;} pub struct S<V>(V); impl<V> T<V> for S<V>{fn get(&self)->V{todo!()}}} mod b {pub trait T<V>{fn get(&self)->V;}}";
    let (p, h) = setup(&[("Cargo.toml", CARGO), (LIB, source)]);
    let v = Hosted::new(&h, "s", &|| 1, Some(&p));
    let q = v.query("q", doc(LIB), None, 20);
    let c = Cancellation::default();
    let names = v.structure(&q, &c);
    let links = v.relations(&q, &c);
    assert_eq!(links.status, Status::Ok);
    assert_eq!(links.items.len(), 4);
    assert_ne!(
        names.items[2].symbol_id,
        names.items.last().unwrap().symbol_id
    );
    assert!(
        links
            .items
            .iter()
            .all(|e| e.target.symbol_id != names.items.last().unwrap().symbol_id)
    );
}

#[test]
fn structure_pages_and_identity() {
    let original = "mod x { pub async fn load<T: Copy>(\n v: T\n) -> T {v}\n\n fn other() {} }";
    let (p, h) = setup(&[("Cargo.toml", CARGO), (LIB, original)]);
    let v = Hosted::new(&h, "s", &|| 1, Some(&p));
    let c = Cancellation::default();
    let q = v.query("start", doc(LIB), None, 1);
    let parent = v.structure(&q, &c);
    let next = parent.next_query("next").unwrap();
    let page = v.structure(&next, &c);
    let d = &page.items[0];
    assert!(!d.contains(pos(3, 0)));
    assert_eq!(d.parent_id.as_ref(), Some(&parent.items[0].symbol_id));
    assert_eq!(
        d.signature.as_deref(),
        Some("pub async fn load<T: Copy>(\n v: T\n) -> T")
    );
    assert_eq!(v.relations(&next, &c).status, Status::Stale);
    let other = Hosted::new(&h, "s", &|| 1, Some(&p));
    assert_eq!(other.structure(&next, &c).status, Status::Stale);
    h.apply(&[Change::Edit {
        session: "s".into(),
        document: Document {
            version: 2,
            ..doc(LIB)
        },
        text: format!("\n\n{original}").into(),
    }])
    .unwrap();
    assert_eq!(v.structure(&next, &c).status, Status::Stale);
    let edited = v.query(
        "new",
        Document {
            version: 2,
            ..doc(LIB)
        },
        None,
        10,
    );
    assert_eq!(v.structure(&edited, &c).items[1].symbol_id, d.symbol_id);
    c.cancel();
    assert_eq!(v.structure(&edited, &c).status, Status::Cancelled);
    assert_eq!(v.relations(&edited, &c).status, Status::Cancelled);
}
#[test]
fn target_overlay_invalidates_relation_page() {
    let (p, h) = setup(&[
        ("Cargo.toml", CARGO),
        (LIB, "mod api; struct S; impl api::T for S {fn f(&self){}}"),
        ("src/api.rs", "pub trait T {fn f(&self);}"),
    ]);
    let v = Hosted::new(&h, "s", &|| 1, Some(&p));
    let c = Cancellation::default();
    let q = v.query("q", doc(LIB), None, 1);
    let first = v.relations(&q, &c);
    let next = first.next_query("next").unwrap();
    h.apply(&[Change::Edit {
        session: "s".into(),
        document: Document {
            version: 2,
            ..doc("src/api.rs")
        },
        text: "\npub trait T {fn f(&self);}".into(),
    }])
    .unwrap();
    assert_eq!(v.relations(&next, &c).status, Status::Stale);
    let fresh = v.relations(&v.query("fresh", doc(LIB), None, 2), &c);
    assert_eq!(fresh.items[0].target.document.version, 2);
    assert_eq!(fresh.items[0].target.selection.start.line, 1);
    let other = Hosted::new(&h, "other", &|| 1, Some(&p));
    assert_eq!(
        other
            .relations(&other.query("alt", doc(LIB), None, 2), &c)
            .items[0]
            .target
            .document
            .version,
        1
    );
}

#[test]
fn incompatible_receiver_does_not_create_an_override() {
    let (p, h) = setup(&[
        ("Cargo.toml", CARGO),
        (
            LIB,
            "trait T {fn f(&self,x:u8);} struct S; impl T for S {fn f(x:u8){}}",
        ),
    ]);
    let v = Hosted::new(&h, "s", &|| 1, Some(&p));
    let page = v.relations(&v.query("m", doc(LIB), None, 20), &Cancellation::default());
    assert_eq!(page.status, Status::Partial);
    assert!(
        page.items
            .iter()
            .all(|e| !matches!(e.kind, RelationKind::Override | RelationKind::OverriddenBy))
    );
}

#[test]
fn revoked_binding_and_foreign_host() {
    let files = [("Cargo.toml", CARGO), (LIB, "fn f(){}")];
    let (p, h) = setup(&files);
    let (_, foreign) = setup(&files);
    p.release(&h, None, "closed");
    for handle in [&h, &foreign] {
        let view = Hosted::new(handle, "s", &|| 1, Some(&p));
        let page = view.structure(
            &view.query("s", doc(LIB), None, 1),
            &Cancellation::default(),
        );
        assert!(page.items.is_empty());
        assert_eq!(page.status, Status::Stale);
    }
}

#[test]
fn nested_fields_and_variants_have_declaration_parents() {
    let text = "pub struct S<T> { pub value: T }\npub enum Choice { Unit, Data(u8) }";
    let (p, h) = setup(&[("Cargo.toml", CARGO), (LIB, text)]);
    let v = Hosted::new(&h, "s", &|| 1, Some(&p));
    let page = v.structure(&v.query("s", doc(LIB), None, 10), &Cancellation::default());
    assert_eq!(
        page.items
            .iter()
            .map(|i| i.name.as_str())
            .collect::<Vec<_>>(),
        ["S", "value", "Choice", "Unit", "Data"]
    );
    assert_eq!(
        page.items[1].parent_id.as_ref(),
        Some(&page.items[0].symbol_id)
    );
    assert_eq!(
        page.items[4].parent_id.as_ref(),
        Some(&page.items[2].symbol_id)
    );
    assert_eq!(page.items[1].selection.start, pos(0, 22));
    assert!(page.items[4].parameter_types.is_none());
}
#[test]
fn input_lease_bounds_both_callbacks() {
    let src = "fn f(){}\n".repeat(8192);
    let (p, h) = setup(&[("Cargo.toml", CARGO), (LIB, &src)]);
    let v = Hosted::new(&h, "s", &|| 1, Some(&p));
    let q = v.query("q", doc(LIB), None, 1);
    let c = Cancellation::default();
    assert_eq!(v.structure(&q, &c).status, Status::BudgetExceeded);
    assert_eq!(v.relations(&q, &c).status, Status::BudgetExceeded);
}

#[test]
fn inner_attributes_belong_to_the_body_not_the_header() {
    let code = "#[allow(dead_code)]\npub mod api {\n//! 😀 inner docs\npub struct S;\nimpl S {\n#![allow(dead_code)]\npub fn run(&self) {}\n}\n}";
    let (p, h) = setup(&[("Cargo.toml", CARGO), (LIB, code)]);
    let v = Hosted::new(&h, "s", &|| 1, Some(&p));
    let page = v.structure(
        &v.query("inner", doc(LIB), None, 20),
        &Cancellation::default(),
    );
    assert_eq!(page.status, Status::Ok, "{:?}", page.reason);
    let rows = &page.items;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].signature.as_deref(), Some("pub mod api"));
    assert_eq!(rows[2].signature.as_deref(), Some("impl S"));
    assert_eq!(rows[3].parent_id.as_ref(), Some(&rows[2].symbol_id));
    assert_eq!(rows[3].selection.start, pos(6, 7));
}

#[test]
fn split_inherent_impls_keep_every_method_and_stable_parents_across_pages() {
    let outline = |order: Vec<usize>, body: &str| {
        let mut code = String::from("pub struct Host;\n");
        for i in order {
            code.push_str(&format!(
                "impl Host {{ pub fn action{i}(&self) {{ {body} }} }}\n"
            ));
        }
        let (p, h) = setup(&[("Cargo.toml", CARGO), (LIB, &code)]);
        let hosted = Hosted::new(&h, "s", &|| 1, Some(&p));
        let c = Cancellation::default();
        let mut next = Some(hosted.query("start", doc(LIB), None, 37));
        let mut rows = Vec::new();
        while let Some(q) = next {
            let page = hosted.structure(&q, &c);
            assert_eq!(page.status, Status::Ok, "{:?}", page.reason);
            next = page.next_query("more");
            rows.extend(page.items);
        }
        assert_eq!(rows.len(), 515);
        let mut ids = std::collections::BTreeSet::new();
        let mut methods = std::collections::BTreeMap::new();
        for [parent, method] in rows[1..].as_chunks::<2>().0 {
            assert_eq!(parent.signature.as_deref(), Some("impl Host"));
            assert!(ids.insert(&parent.symbol_id));
            assert!(ids.insert(&method.symbol_id));
            assert_eq!(method.parent_id.as_ref(), Some(&parent.symbol_id));
            assert_eq!(parent.range.start.line, method.selection.start.line);
            assert!(
                methods
                    .insert(
                        method.name.clone(),
                        (parent.symbol_id.clone(), method.symbol_id.clone())
                    )
                    .is_none()
            );
        }
        methods
    };
    let first = outline((0..257).collect(), "");
    assert!(first.contains_key("action256"));
    assert_eq!(first, outline((0..257).rev().collect(), "let _ = 1;"));
}

#[test]
fn indistinguishable_conditional_impls_do_not_gain_positional_identities() {
    let code = "struct S; #[cfg(a)] impl S {fn f(){}} #[cfg(b)] impl S {fn f(){}}";
    let (p, h) = setup(&[("Cargo.toml", CARGO), (LIB, code)]);
    let hosted = Hosted::new(&h, "s", &|| 1, Some(&p));
    let page = hosted.structure(
        &hosted.query("conditional", doc(LIB), None, 10),
        &Cancellation::default(),
    );
    assert_eq!(page.status, Status::Partial);
    assert!(!page.complete);
    assert_eq!(page.items.iter().filter(|row| row.name == "f").count(), 1);
}
