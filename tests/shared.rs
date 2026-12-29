use hyper_lsp_core::{hosted::*, shared::*, *};
use hyper_rust_lsp::core::{RustProvider, SharedRust};
use std::{sync::Arc, time::Instant};

const ROOT: &str = "file:///demo/";
const LIB: &str = "file:///demo/src/lib.rs";
const BASE: &str = "fn go(){} fn call(){go();}";
fn saved(uri: &str, text: &str) -> Change {
    Change::Saved {
        uri: uri.into(),
        text: text.into(),
    }
}
fn doc(version: i64) -> Document {
    Document {
        uri: LIB.into(),
        version,
    }
}
fn query(p: &RustProvider, h: &Handle, id: &str, ver: i64, expected: &str) {
    let r:Request=serde_json::from_value(serde_json::json!({"contract":"H1","requestId":"1","workspaceId":"W","sessionId":id,"revision":h.revision(),"document":{"uri":LIB,"version":ver},"operation":"definition","position":{"line":0,"character":21}})).unwrap();
    let c = Cancellation::default();
    let page = collect(p, h, &r, &c);
    let hit = page.direct(&r).unwrap();
    assert_eq!(hit.name, expected);
    assert_eq!(hit.range.start.character, 3);
    let generation = || h.revision();
    let v = Hosted::new(h, id, &generation, Some(p));
    let s = v.structure(&v.query("s", doc(ver), None, 1), &c);
    assert_eq!(s.items[0].name, expected);
    assert_eq!(s.items[0].selection.start.character, 3);
    assert_eq!(
        v.structure(&s.next_query("next").unwrap(), &c).items[0].name,
        "call"
    );
}
fn setup() -> (Runtime, SharedRust, Arc<Budget>) {
    let budget = Arc::new(Budget::new(8 << 20));
    let rt = Runtime::new("W", ROOT, budget.clone()).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 2 << 20).unwrap();
    rt.apply(&[
        saved("file:///demo/Cargo.toml", "[package]\nname='demo'"),
        saved(LIB, BASE),
    ])
    .unwrap();
    (rt, rust, budget)
}
#[test]
fn real_entry_points_share_one_parse() {
    let (_rt, rust, budget) = setup();
    let (a, h) = rust.connect("a", 65536).unwrap();
    let (b, k) = rust.connect("b", 65536).unwrap();
    let t = Instant::now();
    query(&a, &h, "a", 1, "go");
    let cold = t.elapsed();
    let t = Instant::now();
    query(&b, &k, "b", 1, "go");
    eprintln!(
        "cold {cold:?} warm {:?} resident leases {} peak {}",
        t.elapsed(),
        budget.in_use(),
        budget.peak()
    );
    assert_eq!(rust.parses(), 1);
    a.release(&h, None, "done");
    b.release(&k, None, "done");
    assert_eq!(budget.in_use(), 0);
}
#[test]
fn relations_share_ordinary_leafs_across_pages_and_rebind_changed_target() {
    let (rt, rust, budget) = setup();
    let api = "file:///demo/src/api.rs";
    let src = "pub mod api; mod other { pub trait Read {fn read(&self);} }\nstruct S;\nimpl crate::api::Read for S {\n fn read(&self){}\n}";
    rt.apply(&[
        saved(LIB, src),
        saved(api, "pub trait Read {\n fn read(&self);\n}"),
    ])
    .unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    let generation = || h.revision();
    let v = Hosted::new(&h, "a", &generation, Some(&p));
    let c = Cancellation::default();
    let request = || v.query("r", doc(h.read("a", LIB).unwrap().version), None, 1);
    let first = v.relations(&request(), &c);
    assert_eq!(first.status, Status::Ok);
    let next = first.next_query("n").unwrap();
    let pinned = budget.in_use();
    let second = v.relations(&next, &c);
    assert!(
        budget.in_use() < pinned,
        "release continuation lease after last page"
    );
    assert_eq!(second.items[0].kind, RelationKind::Override);
    assert_eq!(second.items[0].target.document.uri, api);
    assert_eq!(
        second.items[0].target.selection.start,
        Position {
            line: 1,
            character: 4
        }
    );
    assert_eq!(rust.parses(), 2);
    rt.apply(&[saved(api, "pub trait Other {}")]).unwrap();
    assert_eq!(v.relations(&next, &c).status, Status::Stale);
    let changed = v.relations(&request(), &c);
    assert_eq!(changed.status, Status::Partial);
    assert!(changed.items.is_empty());
    assert_eq!(rust.parses(), 3);
}
#[test]
fn overlays_save_close_invalidation_and_foreign_provider() {
    let (rt, rust, budget) = setup();
    let other = Analysis {
        provider: "other".into(),
        version: 1,
        config: "test".into(),
    };
    rt.install(other.clone(), 256, |_, _, _| Ok(vec![4]))
        .unwrap();
    let (a, h) = rust.connect("a", 65536).unwrap();
    let (b, k) = rust.connect("b", 65536).unwrap();
    let (clean, g) = rust.connect("c", 65536).unwrap();
    let side = rt.session("side").unwrap();
    let view = side.view(&other, LIB).unwrap();
    let cancel = Cancellation::default();
    let cached = side.facts(&view, &cancel).unwrap();
    let edit = |id: &str, name: &str| Change::Edit {
        session: id.into(),
        document: doc(2),
        text: BASE.replace("go", name).into(),
    };
    rt.apply(&[edit("a", "aa"), edit("b", "bb")]).unwrap();
    for _ in 0..2 {
        query(&a, &h, "a", 2, "aa");
        query(&b, &k, "b", 2, "bb");
        query(&clean, &g, "c", 1, "go");
    }
    assert_eq!(rust.parses(), 3);
    let generation = || h.revision();
    let v = Hosted::new(&h, "a", &generation, Some(&a));
    let old = v.query("old", doc(2), None, 1);
    rt.apply(&[
        Change::Close {
            session: "a".into(),
            uri: LIB.into(),
        },
        saved(LIB, BASE),
    ])
    .unwrap();
    assert_eq!(v.structure(&old, &cancel).status, Status::Stale);
    query(&a, &h, "a", 1, "go");
    a.release(&h, None, "closed");
    query(&b, &k, "b", 2, "bb");
    query(&clean, &g, "c", 1, "go");
    assert_eq!(rust.parses(), 3);
    rt.invalidate(rust.analysis(), &[LIB]).unwrap();
    query(&clean, &g, "c", 1, "go");
    assert_eq!(rust.parses(), 4);
    assert!(Arc::ptr_eq(&cached, &side.facts(&view, &cancel).unwrap()));
    let stop = Cancellation::default();
    stop.cancel();
    let current = || k.revision();
    let v = Hosted::new(&k, "b", &current, Some(&b));
    let q = v.query("cancel", doc(2), None, 5);
    assert_eq!(v.structure(&q, &stop).status, Status::Cancelled);
    assert_eq!(rust.parses(), 4);
    rt.revoke();
    assert!(v.structure(&q, &cancel).items.is_empty());
    drop(cached);
    b.release(&k, None, "close");
    clean.release(&g, None, "close");
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn inventory_pagination_and_missing_module() {
    let (rt, rust, _) = setup();
    let tail = "file:///demo/src/tail.rs";
    let mut files = vec![
        saved(LIB, "pub mod tail;"),
        saved(tail, "pub struct Crossing; pub struct CrossingTwo;"),
    ];
    files.extend(
        (0..254).map(|i| saved(&format!("{ROOT}src/filler{i}.rs"), "pub struct Crossing;")),
    );
    rt.apply(&files).unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    assert_eq!(h.list().len(), 257);
    let search = |cursor: Option<String>| {
        let r=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"W","requestId":"r","sessionId":"a","revision":h.revision(),"operation":"workspaceSymbol","query":"Crossing","limit":1,"cursor":cursor})).unwrap();
        collect(&p, &h, &r, &Cancellation::default())
    };
    let first = search(None);
    assert_eq!(first.items[0].uri, tail);
    let second = search(first.next_cursor);
    assert_eq!(second.items[0].name, "CrossingTwo");
    assert_eq!(rust.parses(), 2);
    rt.apply(&[Change::Deleted { uri: tail.into() }]).unwrap();
    let missing = search(None);
    assert_eq!(missing.status, Status::Partial);
    assert!(missing.items.is_empty());
    assert_eq!(rust.parses(), 2);
}
#[test]
fn trusted_target_or_unknown_no_cfg_guess() {
    use hyper_rust_lsp::core::TrustedLibraryTarget;
    let (rt, _, _) = setup();
    rt.apply(&[saved(
        LIB,
        r#"#[cfg(all(windows,feature="fast"))] fn go(){}
#[cfg(all(windows,not(feature="fast")))] fn go(){}
fn call(){go();}"#,
    )])
    .unwrap();
    for (features, line) in [
        (None, None),
        (Some(Default::default()), Some(1)),
        (Some(["fast".to_owned()].into_iter().collect()), Some(0)),
    ] {
        let target = TrustedLibraryTarget {
            source: "fixture".into(),
            package: "demo".into(),
            library: "demo".into(),
            triple: "x86_64-pc-windows-msvc".into(),
            target_os: "windows".into(),
            windows: true,
            test: false,
            features,
        };
        let shared =
            SharedRust::install_with_targets(&rt, ROOT, "demo", 2 << 20, &[target]).unwrap();
        let (p, h) = shared.connect("cfg", 65536).unwrap();
        let req=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"W","sessionId":"cfg","requestId":"q","revision":h.revision(),"document":doc(1),"operation":"definition","position":{"line":2,"character":10}})).unwrap();
        let c = Cancellation::default();
        let page = collect(&p, &h, &req, &c);
        assert_eq!(page.direct(&req).map(|d| d.range.start.line), line);
        if line.is_none() {
            assert_eq!(page.items.len(), 2);
            assert!(
                page.items
                    .iter()
                    .all(|i| i.confidence == Confidence::Inferred)
            );
        }
        let generation = || h.revision();
        let v = Hosted::new(&h, "cfg", &generation, Some(&p));
        let rel = v.relations(&v.query("cfg", doc(1), None, 10), &c);
        assert_eq!(rel.status, Status::Partial);
        assert!(rel.items.is_empty());
        assert_eq!(shared.parses(), 1);
        p.release(&h, None, "close");
    }
}
#[test]
fn new_module_is_visible_only_in_its_session_until_saved() {
    let (rt, rust, _) = setup();
    rt.apply(&[saved(LIB, "pub mod fresh;")]).unwrap();
    let fresh = "file:///demo/src/fresh.rs";
    let (pa, a) = rust.connect("a", 65536).unwrap();
    let (pb, b) = rust.connect("b", 65536).unwrap();
    let (pc, c) = rust.connect("c", 65536).unwrap();
    let edit = |id: &str, uri: &str, name: &str| Change::Edit {
        session: id.into(),
        document: Document {
            uri: uri.into(),
            version: 2,
        },
        text: format!("pub struct {name};").into(),
    };
    let search = |p: &RustProvider, h: &Handle, id: &str| {
        let r=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"W","requestId":"r","sessionId":id,"revision":h.revision(),"operation":"workspaceSymbol","query":"Draft","limit":10})).unwrap();
        let page = collect(p, h, &r, &Cancellation::default());
        if page.items.is_empty() {
            assert_eq!(page.status, Status::Partial);
            None
        } else {
            assert_eq!(page.status, Status::Ok);
            assert_eq!(page.items.len(), 1);
            assert_eq!(page.items[0].uri, fresh);
            Some(page.items[0].name.clone())
        }
    };
    rt.apply(&[edit("a", fresh, "DraftA")]).unwrap();
    assert_eq!(search(&pa, &a, "a").as_deref(), Some("DraftA"));
    assert_eq!(search(&pb, &b, "b"), None);
    assert_eq!(search(&pc, &c, "c"), None);
    rt.apply(&[edit("b", fresh, "DraftB")]).unwrap();
    assert_eq!(search(&pb, &b, "b").as_deref(), Some("DraftB"));
    assert_eq!(search(&pa, &a, "a").as_deref(), Some("DraftA"));
    assert_eq!(rust.parses(), 3);
    assert!(
        rt.apply(&[edit("a", "file:///other/src/fresh.rs", "DraftX")])
            .is_err()
    );
    rt.apply(&[
        saved(fresh, "pub struct DraftA;"),
        Change::Close {
            session: "a".into(),
            uri: fresh.into(),
        },
    ])
    .unwrap();
    assert_eq!(search(&pc, &c, "c").as_deref(), Some("DraftA"));
    assert_eq!(search(&pb, &b, "b").as_deref(), Some("DraftB"));
    rt.apply(&[Change::Close {
        session: "b".into(),
        uri: fresh.into(),
    }])
    .unwrap();
    assert_eq!(search(&pb, &b, "b").as_deref(), Some("DraftA"));
    assert_eq!(rust.parses(), 4);
}

#[test]
fn insufficient_extraction_lease_never_returns_empty_success() {
    let budget = Arc::new(Budget::new(4096));
    let rt = Runtime::new("W", ROOT, budget.clone()).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 8192).unwrap();
    rt.apply(&[
        saved(LIB, BASE),
        saved("file:///demo/Cargo.toml", "[package]\nname='demo'"),
    ])
    .unwrap();
    let (p, h) = rust.connect("a", 2048).unwrap();
    let generation = || h.revision();
    let view = Hosted::new(&h, "a", &generation, Some(&p));
    let c = Cancellation::default();
    assert_eq!(
        view.structure(&view.query("s", doc(1), None, 1), &c).status,
        Status::BudgetExceeded
    );
    let r=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"W","sessionId":"a","requestId":"x","revision":h.revision(),"operation":"documentSymbol","document":doc(1)})).unwrap();
    let result = collect(&p, &h, &r, &c);
    assert_eq!(result.status, Status::BudgetExceeded);
    assert!(!result.complete);
    assert_eq!(rust.parses(), 0);
    p.release(&h, None, "done");
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn concurrent_sessions_and_small_real_queries() {
    let (_rt, rust, _) = setup();
    let (a, h) = rust.connect("a", 65536).unwrap();
    let (b, k) = rust.connect("b", 65536).unwrap();
    let gate = std::sync::Barrier::new(2);
    std::thread::scope(|s| {
        s.spawn(|| {
            gate.wait();
            query(&a, &h, "a", 1, "go")
        });
        gate.wait();
        query(&b, &k, "b", 1, "go");
    });
    let host = Arc::new(MemoryHost::new(
        ROOT,
        1 << 20,
        1,
        [
            (LIB.into(), BASE.into()),
            (
                "file:///demo/Cargo.toml".into(),
                "[package]\nname='demo'".into(),
            ),
        ]
        .into(),
    ));
    let old = hyper_rust_lsp::core::create_provider(host, ROOT).unwrap();
    let old_h = old.attach("W", serde_json::Value::Null, 65536).unwrap();
    query(&old, &old_h, "a", 1, "go");
    for (mode, p, handle) in [("legacy", &old, &old_h), ("shared", &a, &h)] {
        let req=serde_json::from_value(serde_json::json!({
            "contract":"H1","requestId":"1","workspaceId":"W","sessionId":"a","revision":handle.revision(),
            "document":doc(1),"operation":"definition","position":{"line":0,"character":21}
        })).unwrap();
        let mut defs = Vec::new();
        let mut outlines = Vec::new();
        let generation = || handle.revision();
        let v = Hosted::new(handle, "a", &generation, Some(p));
        let c = Cancellation::default();
        for _ in 0..15 {
            let t = Instant::now();
            let hit = collect(p, handle, &req, &c);
            defs.push(t.elapsed());
            assert_eq!(hit.direct(&req).unwrap().range.start.character, 3);
            let t = Instant::now();
            let page = v.structure(&v.query("outline", doc(1), None, 1), &c);
            let next = v.structure(&page.next_query("next").unwrap(), &c);
            outlines.push(t.elapsed());
            assert_eq!(next.items[0].name, "call");
        }
        defs.sort();
        outlines.sort();
        eprintln!(
            "{mode} definition median {:?}, two Hosted pages median {:?}",
            defs[7], outlines[7]
        );
    }
    let mut shared = Vec::new();
    let mut legacy = Vec::new();
    for _ in 0..15 {
        let start = Instant::now();
        query(&old, &old_h, "a", 1, "go");
        legacy.push(start.elapsed());
        let start = Instant::now();
        query(&a, &h, "a", 1, "go");
        shared.push(start.elapsed());
    }
    shared.sort();
    legacy.sort();
    eprintln!(
        "15 warm definition + 2 outline pages median legacy {:?} shared {:?}",
        legacy[7], shared[7]
    );
    assert_eq!(rust.parses(), 1);
}

#[test]
fn borrowed_host_session_survives_rust_release() {
    let (rt, rust, _) = setup();
    let session = rt.session("host").unwrap();
    let (p, h) = rust.bind(session.clone(), 65536).unwrap();
    query(&p, &h, "host", 1, "go");
    p.release(&h, Some("host"), "detach rust");
    p.release(&h, None, "detach rust");
    assert_eq!(
        session.handle().read("host", LIB).unwrap().text.as_ref(),
        BASE
    );
}

#[test]
fn same_arity_incompatible_method_is_not_an_exact_override() {
    let (rt, rust, _) = setup();
    rt.apply(&[saved(
        LIB,
        "trait T {fn f(&self,x:u8);} struct S; impl T for S {fn f(&self,x:u32){}}",
    )])
    .unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    let generation = || h.revision();
    let v = Hosted::new(&h, "a", &generation, Some(&p));
    let page = v.relations(
        &v.query("changes", doc(1), None, 10),
        &Cancellation::default(),
    );
    assert!(
        page.items
            .iter()
            .all(|i| !matches!(i.kind, RelationKind::Override | RelationKind::OverriddenBy))
    );
    assert_eq!(page.status, Status::Partial);
}

#[test]
fn repository_pair_fixture_matches_cross_file_locations() {
    let rt = Runtime::new("W", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "pair_api", 2 << 20).unwrap();
    let model = "file:///demo/src/model.rs";
    rt.apply(&[
        saved(
            "file:///demo/Cargo.toml",
            include_str!("../fixtures/pair/api/Cargo.toml"),
        ),
        saved(LIB, include_str!("../fixtures/pair/api/src/lib.rs")),
        saved(model, include_str!("../fixtures/pair/api/src/model.rs")),
    ])
    .unwrap();
    let (p, h) = rust.connect("s", 65536).unwrap();
    let r=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"W","requestId":"pair","sessionId":"s","revision":h.revision(),"operation":"definition","document":doc(1),"position":{"line":1,"character":17}})).unwrap();
    let c = Cancellation::default();
    let page = collect(&p, &h, &r, &c);
    let hit = page.direct(&r).unwrap();
    assert_eq!(hit.uri, model);
    assert_eq!(hit.name, "Render");
    assert_eq!(
        hit.range.start,
        Position {
            line: 0,
            character: 10
        }
    );
    let generation = || h.revision();
    let v = Hosted::new(&h, "s", &generation, Some(&p));
    let rows = v.structure(
        &v.query(
            "model",
            Document {
                uri: model.into(),
                version: 1,
            },
            None,
            20,
        ),
        &c,
    );
    assert_eq!(rows.items[0].selection, hit.range);
    assert_eq!(rows.items[1].name, "draw");
    assert_eq!(rust.parses(), 2);
}

#[test]
fn real_config_source_agrees_on_qualified_definition_and_selection() {
    let (rt, rust, _) = setup();
    let uri = "file:///demo/src/config.rs";
    let code = include_str!("../src/config.rs");
    let src = "pub mod config;\nfn accept(_: config::TrustedLibraryTarget) {}";
    rt.apply(&[saved(LIB, src), saved(uri, code)]).unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    let c = Cancellation::default();
    let r=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"W","requestId":"actual","sessionId":"a","revision":h.revision(),"operation":"definition","document":doc(1),"position":{"line":1,"character":22}})).unwrap();
    let page = collect(&p, &h, &r, &c);
    let hit = page.direct(&r).unwrap();
    let expected = code
        .lines()
        .position(|l| l.starts_with("pub struct TrustedLibraryTarget "))
        .unwrap() as u32;
    assert_eq!(hit.uri, uri);
    assert_eq!(
        hit.range.start,
        Position {
            line: expected,
            character: 11
        }
    );
    let generation = || h.revision();
    let v = Hosted::new(&h, "a", &generation, Some(&p));
    let rows = v.structure(
        &v.query(
            "config",
            Document {
                uri: uri.into(),
                version: 1,
            },
            None,
            100,
        ),
        &c,
    );
    assert!(
        rows.items
            .iter()
            .any(|item| item.name == "TrustedLibraryTarget" && item.selection == hit.range)
    );
    assert_eq!(rust.parses(), 2);
    rt.apply(&[saved(uri, "pub struct Different;")]).unwrap();
    assert_eq!(collect(&p, &h, &r, &c).status, Status::Stale);
    assert_eq!(rust.parses(), 2);
}

#[test]
fn oversized_hosted_signature_does_not_drop_h1_navigation() {
    let (rt, rust, _) = setup();
    rt.apply(&[saved(LIB, &format!("fn go({}){{}}", " ".repeat(8200)))])
        .unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    let c = Cancellation::default();
    let r=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"W","requestId":"q","sessionId":"a","revision":h.revision(),"operation":"documentSymbol","document":doc(1)})).unwrap();
    let page = collect(&p, &h, &r, &c);
    assert_eq!(page.status, Status::Ok);
    assert_eq!(page.items[0].name, "go");
    let generation = || h.revision();
    let v = Hosted::new(&h, "a", &generation, Some(&p));
    let result = v.structure(&v.query("large", doc(1), None, 10), &c);
    assert_eq!(result.status, Status::Ok);
    assert!(result.items[0].signature.as_ref().unwrap().len() > 8192);
    assert_eq!(rust.parses(), 1);
}

fn definition(
    p: &RustProvider,
    h: &Handle,
    uri: &str,
    line: u32,
    character: u32,
) -> (Request, Page) {
    let r=serde_json::from_value(serde_json::json!({
     "contract":"H1","workspaceId":"W","requestId":"lookup","sessionId":"a","revision":h.revision(),
     "operation":"definition","document":{"uri":uri,"version":1},"position":{"line":line,"character":character}
    })).unwrap();
    let page = collect(p, h, &r, &Cancellation::default());
    (r, page)
}

#[test]
fn workspace_alias_and_binary_share_reachable_files() {
    let (rt, rust, _) = setup();
    let main = "file:///demo/app/src/main.rs";
    rt.apply(&[
        saved(
            "file:///demo/Cargo.toml",
            include_str!("../fixtures/pair/Cargo.toml"),
        ),
        saved(
            "file:///demo/api/Cargo.toml",
            include_str!("../fixtures/pair/api/Cargo.toml"),
        ),
        saved(
            "file:///demo/api/src/lib.rs",
            include_str!("../fixtures/pair/api/src/lib.rs"),
        ),
        saved(
            "file:///demo/api/src/model.rs",
            include_str!("../fixtures/pair/api/src/model.rs"),
        ),
        saved(
            "file:///demo/app/Cargo.toml",
            include_str!("../fixtures/pair/app/Cargo.toml"),
        ),
        saved(main, include_str!("../fixtures/pair/app/src/main.rs")),
    ])
    .unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    for _ in 0..2 {
        let (r, page) = definition(&p, &h, main, 2, 14);
        let hit = page.direct(&r).unwrap();
        assert_eq!(hit.uri, "file:///demo/api/src/model.rs");
        assert_eq!(
            hit.range.start,
            Position {
                line: 0,
                character: 10
            }
        );
        let (r, candidates) = definition(&p, &h, main, 8, 12);
        assert_eq!(candidates.status, Status::Partial);
        assert!(candidates.direct(&r).is_none());
        assert_eq!(candidates.items.len(), 2);
    }
    assert_eq!(rust.parses(), 3);
}

#[test]
fn explicit_paths_rebind_super_without_reparsing_or_guessing() {
    let (rt, rust, _) = setup();
    let file = "file:///demo/custom/part.rs";
    rt.apply(&[
        saved(
            "file:///demo/Cargo.toml",
            "[package]\nname='demo'\n[lib]\npath='custom/root.rs'",
        ),
        saved(
            "file:///demo/custom/root.rs",
            "fn go(){}\n#[path=\"part.rs\"] mod renamed;\nfn f(){renamed::run();}",
        ),
        saved(file, "pub fn run(){super::go();}"),
        saved("file:///demo/custom/renamed.rs", "pub fn run(){}"),
    ])
    .unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    let (r, page) = definition(&p, &h, "file:///demo/custom/root.rs", 2, 17);
    assert_eq!(page.direct(&r).unwrap().uri, file);
    let (r, page) = definition(&p, &h, file, 0, 21);
    assert_eq!(
        page.direct(&r).unwrap().range.start,
        Position {
            line: 0,
            character: 3
        }
    );
    rt.apply(&[Change::Deleted { uri: file.into() }]).unwrap();
    let (r, page) = definition(&p, &h, "file:///demo/custom/root.rs", 2, 17);
    assert_eq!(page.status, Status::Partial);
    assert!(page.direct(&r).is_none());
    assert_eq!(rust.parses(), 2);
}

#[test]
fn tauri_proof_requires_current_manifest() {
    let (rt, rust, _) = setup();
    let text = "use tauri::Manager;\nstruct Store; impl Store {pub fn reset(&self){}}\nfn run(){tauri::Builder::default().on_page_load(|view,event|{view.state::<Store>().reset();});}";
    rt.apply(&[saved(LIB, text)]).unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    for (dependency, proven) in [
        ("tauri='2'", true),
        ("tauri='1'", false),
        ("tauri='2'", true),
    ] {
        rt.apply(&[saved(
            "file:///demo/Cargo.toml",
            &format!("[package]\nname='demo'\n[dependencies]\n{dependency}"),
        )])
        .unwrap();
        let (r, page) = definition(
            &p,
            &h,
            LIB,
            2,
            text.lines().last().unwrap().find("reset").unwrap() as u32,
        );
        assert_eq!(page.items[0].range.start.line, 1);
        assert_eq!(page.items[0].confidence == Confidence::Exact, proven);
        if !proven {
            assert!(page.direct(&r).is_none());
        }
    }
    assert_eq!(rust.parses(), 1);
}

#[test]
fn unknown_cfg_module_is_not_certain() {
    let (rt, rust, _) = setup();
    rt.apply(&[
        saved(
            LIB,
            "#[cfg(feature=\"optional\")] pub mod extra;\nfn use_it(){extra::go();}",
        ),
        saved("file:///demo/src/extra.rs", "pub fn go(){}"),
    ])
    .unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    let (r, page) = definition(&p, &h, LIB, 1, 20);
    assert!(page.direct(&r).is_none());
    assert_eq!(page.status, Status::Partial);
    assert!(
        page.items
            .iter()
            .all(|d| d.confidence == Confidence::Inferred)
    );
}

#[test]
fn unrelated_unknown_modules_do_not_hide_proven_parent_function() {
    use hyper_rust_lsp::core::TrustedLibraryTarget;
    let (rt, _, _) = setup();
    let target = TrustedLibraryTarget {
        source: "fixture".into(),
        package: "demo".into(),
        library: "demo".into(),
        triple: "x86_64-pc-windows-msvc".into(),
        target_os: "windows".into(),
        windows: true,
        test: true,
        features: None,
    };
    let rust = SharedRust::install_with_targets(&rt, ROOT, "demo", 2 << 20, &[target]).unwrap();
    let child = "file:///demo/src/child.rs";
    let optional = "file:///demo/src/optional.rs";
    let root = "#[cfg(custom)] mod optional;\n#[cfg(all(windows, feature=\"extra\"))] mod extra {}\nmod child;";
    let code = "#[cfg(windows)] fn task(){}\n#[cfg(all(test,windows))] mod tests {use super::*;\nfn run(){task();}}";
    rt.apply(&[
        saved(LIB, root),
        saved(child, code),
        saved(optional, "fn task(){}"),
    ])
    .unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    let (r, page) = definition(&p, &h, child, 2, 10);
    let d = page.direct(&r).unwrap();
    assert_eq!(d.uri, child);
    assert_eq!(
        d.range.start,
        Position {
            line: 0,
            character: 19
        }
    );
    for guarded in [
        code.replace("fn task(){}", "fn task(){} #[cfg(other)] fn task(){}"),
        code.replace(
            "use super::*;",
            "use super::*; #[cfg(other)] pub use crate::optional::*;",
        ),
        code.replace("#[cfg(windows)]", "#[cfg(other)]"),
        code.replace("use super::*;", "#[cfg(other)] use super::*;"),
        code.replace("use super::*;", "use super::*; use unknown::*;"),
        code.replace("#[cfg(windows)]", "#[cfg_attr(other, cfg(unix))]"),
    ] {
        rt.apply(&[saved(child, &guarded)]).unwrap();
        let (r, page) = definition(&p, &h, child, 2, 10);
        assert_eq!(page.status, Status::Partial);
        assert!(page.direct(&r).is_none());
    }
    rt.apply(&[saved(child, code)]).unwrap();
    rt.apply(&[saved(
        LIB,
        &root.replace("mod child;", "#[cfg(other)] mod child;"),
    )])
    .unwrap();
    let (r, page) = definition(&p, &h, child, 2, 10);
    assert_eq!(page.status, Status::Partial);
    assert!(page.direct(&r).is_none());
    rt.apply(&[
        saved(LIB, root),
        Change::Deleted {
            uri: optional.into(),
        },
    ])
    .unwrap();
    let (r, page) = definition(&p, &h, child, 2, 10);
    assert_eq!(page.status, Status::Partial);
    assert!(page.direct(&r).is_none());
}

#[test]
fn reachable_crate_tail_relation_survives_large_inventory() {
    let (rt, rust, budget) = setup();
    let mut root = String::from("struct S; impl tail::Draw for S {fn draw(&self){}}\n");
    let mut files = Vec::new();
    for i in 0..254 {
        root.push_str(&format!("mod m{i};\n"));
        files.push(saved(
            &format!("{ROOT}src/m{i}.rs"),
            "pub struct Unrelated; struct A; struct B; struct C; struct D; struct E; struct F; struct G;",
        ));
    }
    let tail = "file:///demo/src/tail.rs";
    root.push_str("mod tail;");
    files.push(saved(tail, "pub trait Draw {fn draw(&self);}"));
    files.push(saved(LIB, &root));
    rt.apply(&files).unwrap();
    let (p, h) = rust.connect("a", 1 << 20).unwrap();
    let generation = || h.revision();
    let v = Hosted::new(&h, "a", &generation, Some(&p));
    let c = Cancellation::default();
    let t = Instant::now();
    let page = v.relations(&v.query("large", doc(1), None, 10), &c);
    eprintln!(
        "257 files {:?} status {:?} parses {} peak {}",
        t.elapsed(),
        page.status,
        rust.parses(),
        budget.peak()
    );
    assert_eq!(page.status, Status::Ok);
    assert_eq!(page.items.len(), 2);
    assert_eq!(page.items[1].target.document.uri, tail);
    assert_eq!(page.items[1].kind, RelationKind::Override);
    assert_eq!(rust.parses(), 256);
}
#[test]
fn every_reachable_implementation_and_reference_across_pages() {
    let (rt, rust, _) = setup();
    let mut src = String::from("pub trait Work {}\n");
    let mut files = Vec::new();
    for i in 0..255 {
        src.push_str(&format!("mod m{i};\n"));
        files.push(saved(
            &format!("{ROOT}src/m{i}.rs"),
            "struct S; impl crate::Work for S {}",
        ));
    }
    files.push(saved(LIB, &src));
    files.push(saved(
        "file:///demo/src/orphan.rs",
        "struct Other; impl crate::Work for Other {}",
    ));
    rt.apply(&files).unwrap();
    let (p, h) = rust.connect("a", 1 << 20).unwrap();
    let c = Cancellation::default();
    for op in ["implementation", "references"] {
        let mut req:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"W","requestId":"all","sessionId":"a","revision":h.revision(),"operation":op,"document":doc(1),"position":{"line":0,"character":11},"limit":100,"includeDeclaration":false})).unwrap();
        let mut seen = std::collections::BTreeSet::new();
        let t = Instant::now();
        loop {
            let page = collect(&p, &h, &req, &c);
            assert_eq!(page.status, Status::Ok);
            for item in page.items {
                assert!(seen.insert(item.uri));
            }
            req.cursor = page.next_cursor;
            if req.cursor.is_none() {
                assert!(page.complete);
                break;
            }
        }
        eprintln!(
            "{op} {} hits {:?} parses {}",
            seen.len(),
            t.elapsed(),
            rust.parses()
        );
        assert_eq!(
            seen,
            (0..255).map(|i| format!("{ROOT}src/m{i}.rs")).collect()
        );
    }
    assert_eq!(rust.parses(), 256);
}

#[test]
fn resident_cargo_fallback_obtains_parser_lease_before_parsing() {
    for (floor, admitted) in [(16 << 20, false), (2 << 20, true)] {
        let (rt, _, budget) = setup();
        rt.apply(&[saved("file:///demo/Cargo.toml", "[package]\nname='other'")])
            .unwrap();
        let target = hyper_rust_lsp::core::TrustedLibraryTarget {
            source: "fixture".into(),
            package: "demo".into(),
            library: "demo".into(),
            triple: "x86_64-pc-windows-msvc".into(),
            target_os: "windows".into(),
            windows: true,
            test: false,
            features: None,
        };
        let shared = SharedRust::install_with_targets(&rt, ROOT, "demo", floor, &[target]).unwrap();
        let (p, h) = shared.connect("a", 65536).unwrap();
        let before = budget.in_use();
        let (q, page) = definition(&p, &h, LIB, 0, 21);
        if admitted {
            assert_eq!(page.direct(&q).unwrap().name, "go");
            assert!(budget.peak() >= floor);
        } else {
            assert_eq!(page.status, Status::BudgetExceeded);
            assert!(page.items.is_empty() && !page.complete);
            assert_eq!(shared.parses(), 0);
            assert_eq!(budget.in_use(), before);
        }
    }
}

#[test]
fn library_cfg_does_not_select_binary_branches_or_reparse_main() {
    let (rt, _, _) = setup();
    let main = "file:///demo/src/main.rs";
    let code = "#[cfg(windows)] fn go(){}\n#[cfg(not(windows))] fn go(){}\nfn call(){go();}";
    rt.apply(&[saved(LIB, code), saved(main, code)]).unwrap();
    let target = hyper_rust_lsp::core::TrustedLibraryTarget {
        source: "fixture".into(),
        package: "demo".into(),
        library: "demo".into(),
        triple: "x86_64-pc-windows-msvc".into(),
        target_os: "windows".into(),
        windows: true,
        test: false,
        features: None,
    };
    let shared = SharedRust::install_with_targets(&rt, ROOT, "demo", 2 << 20, &[target]).unwrap();
    let (p, h) = shared.connect("a", 65536).unwrap();
    let (q, page) = definition(&p, &h, LIB, 2, 10);
    assert_eq!(page.direct(&q).unwrap().range.start.line, 0);
    let (q, page) = definition(&p, &h, main, 2, 10);
    assert!(page.direct(&q).is_none());
    assert_eq!(page.items.len(), 2);
    assert!(
        page.items
            .iter()
            .all(|i| i.uri == main && i.confidence == Confidence::Inferred)
    );
    assert_eq!(shared.parses(), 2);
}

#[test]
fn generic_override_requires_the_actual_trait_arguments() {
    for (arg, ret, expected) in [
        ("u8", "u8", true),
        ("V", "V", false),
        ("u16", "u16", false),
        ("u8", "u16", false),
    ] {
        let (rt, rust, _) = setup();
        let api = "file:///demo/src/api.rs";
        let source = format!(
            "pub mod api; struct S<V>(V); impl<V> api::Read<u8> for S<V> {{
                fn read(&self, x: {arg}) -> {ret} {{x}}
            }}"
        );
        rt.apply(&[
            saved(api, "pub trait Read<V> {fn read(&self, x: V) -> V;}"),
            saved(LIB, &source),
        ])
        .unwrap();
        let (p, h) = rust.connect("a", 65536).unwrap();
        let view = Hosted::new(&h, "a", &|| 1, Some(&p));
        let c = Cancellation::default();
        for (uri, target, kind) in [
            (LIB, api, RelationKind::Override),
            (api, LIB, RelationKind::OverriddenBy),
        ] {
            let q = view.query(
                "generic",
                Document {
                    uri: uri.into(),
                    version: 1,
                },
                None,
                10,
            );
            let page = view.relations(&q, &c);
            let matches: Vec<_> = page.items.iter().filter(|edge| edge.kind == kind).collect();
            assert_eq!(matches.len(), usize::from(expected), "{arg}");
            if expected {
                assert_eq!(matches[0].target.document.uri, target);
                assert_eq!(matches[0].confidence, Confidence::Exact);
            } else {
                assert_eq!(page.status, Status::Partial);
            }
        }
        assert_eq!(rust.parses(), 2);
    }
}

#[test]
fn nested_trait_arguments_keep_constructor_order_and_path_identity() {
    for (actual, expected) in [
        ("::std::result::Result<::std::vec::Vec<u8>,u16>", true),
        ("::std::result::Result<::std::vec::Vec<u8,>,u16>", true),
        ("::std::result::Result<::std::vec::Vec<u8>,u16,\n>", true),
        ("::std::result::Result<::std::vec::Vec<u8,>,u16,>", true),
        ("::std::result::Result<::std::vec::Vec<u8,u16>,u16>", false),
        ("::std::result::Result<::std::vec::Vec<u8>,u16,u32>", false),
        ("::std::result::Result<::std::vec::Vec<u8>,>", false),
        ("::std::result::Result<::std::vec::Vec<u16>,u8>", false),
        ("::std::result::Result<other::Vec<u8>,u16>", false),
        ("::std::result::Result<::std::vec::Vec<T>,E>", false),
    ] {
        let (rt, rust, _) = setup();
        let code = format!(
            "pub mod api; struct S; impl api::Read<u8,u16> for S {{
            fn read(&self)->{actual} {{loop{{}}}}
        }}"
        );
        rt.apply(&[
            saved("file:///demo/src/api.rs","pub trait Read<T,E> { fn read(&self)->::std::result::Result<::std::vec::Vec<T>, E,>; }"),
            saved(LIB,&code),
        ]).unwrap();
        let (p, h) = rust.connect("a", 65536).unwrap();
        let view = Hosted::new(&h, "a", &|| 1, Some(&p));
        let page = view.relations(
            &view.query("nested", doc(1), None, 10),
            &Cancellation::default(),
        );
        assert_eq!(
            page.items.iter().any(|e| e.kind == RelationKind::Override),
            expected,
            "{actual}"
        );
        if !expected {
            assert_eq!(page.status, Status::Partial);
        }
    }
}

#[test]
fn desktop_lease_keeps_tail_navigation_completion_and_structure() {
    use hyper_lsp_core::editor::{Action, Editor, Entry};
    for bytes in [15_594, 46_426, 2_000_000] {
        let budget = Arc::new(Budget::new(100_000_000));
        let rt = Runtime::new("W", ROOT, budget.clone()).unwrap();
        let shared = SharedRust::install(&rt, ROOT, "demo", 2_000_000).unwrap();
        let tail = "\nfn tail() {}\nfn call(){tail();}";
        let mut code = "fn filler() { let _ = 42; }\n".to_owned();
        code.push_str("//");
        code.push_str(&"x".repeat(bytes - code.len() - tail.len()));
        code.push_str(tail);
        rt.apply(&[
            saved("file:///demo/Cargo.toml", "[package]\nname='demo'"),
            saved(LIB, &code),
        ])
        .unwrap();
        let (p, h) = shared.connect("a", 4_000_000).unwrap();
        let now = Instant::now();
        let (q, page) = definition(&p, &h, LIB, 3, 10);
        assert_eq!(page.status, Status::Ok, "{bytes}");
        assert_eq!(page.direct(&q).unwrap().range.start.line, 2);
        let first = now.elapsed();
        let c = Cancellation::default();
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let page = e.run(
            e.query(
                "c",
                doc(1).into(),
                Action::Completion {
                    position: Position {
                        line: 3,
                        character: 12,
                    },
                    trigger: None,
                },
                20,
            ),
            &c,
        );
        assert!(
            page.items
                .iter()
                .any(|i| matches!(i,Entry::Completion{label,..} if label=="tail"))
        );
        let v = Hosted::new(&h, "a", &|| 1, Some(&p));
        let rows = v.structure(&v.query("s", doc(1), None, 10), &c);
        assert!(
            rows.items
                .iter()
                .any(|d| d.name == "tail" && d.selection.start.line == 2)
        );
        assert_eq!(shared.parses(), 1);
        eprintln!(
            "source={bytes} first={first:?} combined={:?} peak={} retained={}",
            now.elapsed(),
            budget.peak(),
            budget.in_use()
        );
    }
}

#[test]
fn dense_file_uses_actual_encoded_capacity_and_never_publishes_a_prefix() {
    let mut code = String::new();
    for i in 0..2500 {
        code.push_str(&format!("pub fn item_{i}(){{}}\n"));
    }
    code.push_str("fn run(){item_2499();}");
    for allowance in [100_000_000, 6_000_000] {
        let budget = Arc::new(Budget::new(allowance));
        let rt = Runtime::new("W", ROOT, budget.clone()).unwrap();
        let rust = SharedRust::install(&rt, ROOT, "demo", 2_000_000).unwrap();
        rt.apply(&[
            saved("file:///demo/Cargo.toml", "[package]\nname='demo'"),
            saved(LIB, &code),
        ])
        .unwrap();
        let (p, h) = rust.connect("a", 4_000_000).unwrap();
        let (q, page) = definition(&p, &h, LIB, 2500, 10);
        eprintln!(
            "dense source={} allowance={allowance} retained={} peak={}",
            code.len(),
            budget.in_use(),
            budget.peak()
        );
        if allowance == 100_000_000 {
            assert_eq!(page.direct(&q).unwrap().range.start.line, 2499);
            assert!(budget.in_use() > 5_000_000);
        } else {
            assert_eq!(page.status, Status::BudgetExceeded);
            assert!(!page.complete && page.items.is_empty());
        }
    }
}

#[test]
fn unrelated_pending_cfg_cannot_hide_an_explicit_sibling_field() {
    use hyper_rust_lsp::core::TrustedLibraryTarget;
    for trusted in [false, true] {
        let (rt, plain, _) = setup();
        let rust = if trusted {
            SharedRust::install_with_targets(
                &rt,
                ROOT,
                "demo",
                2_000_000,
                &[TrustedLibraryTarget {
                    source: "fixture".into(),
                    package: "demo".into(),
                    library: "demo".into(),
                    triple: "x86_64-pc-windows-msvc".into(),
                    target_os: "windows".into(),
                    windows: true,
                    test: true,
                    features: None,
                }],
            )
            .unwrap()
        } else {
            plain
        };
        let caller = "file:///demo/src/caller.rs";
        let record = "file:///demo/src/record.rs";
        let source = "//! Module\nfn read(x:&crate::record::Record){send(&x.value);}";
        let model = "pub(crate) struct Record{pub value:u8}";
        let root = "mod caller;mod record;#[cfg(unknown)]mod other{}";
        rt.apply(&[
            saved(LIB, root),
            saved(caller, source),
            saved(record, model),
        ])
        .unwrap();
        let (p, h) = rust.connect("a", 65536).unwrap();
        let col = source.lines().nth(1).unwrap().find("value").unwrap() as u32 + 2;
        let (r, page) = definition(&p, &h, caller, 1, col);
        assert_eq!(
            page.direct(&r).expect("unconditional named field").uri,
            record
        );
        for (base, target) in [
            ("#[cfg(other)]mod caller;mod record;", model),
            ("mod caller;#[cfg(other)]mod record;", model),
            ("mod caller;mod record;mod missing;", model),
            (
                root,
                "pub(crate) struct Record{#[cfg(windows)]pub value:u8}",
            ),
            (root, "pub(crate) struct Record{value:u8}"),
            (root, "pub(crate) struct Record{#[cfg(other)]pub value:u8}"),
            (root, "#[cfg(other)]pub(crate) struct Record{pub value:u8}"),
            (
                root,
                "pub(crate) struct Record{pub value:u8} pub(crate) struct Record{pub value:u8}",
            ),
        ] {
            rt.apply(&[saved(LIB, base), saved(record, target)])
                .unwrap();
            let (r, page) = definition(&p, &h, caller, 1, col);
            assert!(page.direct(&r).is_none(), "{base} {target}");
        }
        use hyper_lsp_core::editor::{Action, Editor, Entry};
        rt.apply(&[
            saved(LIB, "mod caller;mod record;"),
            saved(
                record,
                "pub(crate) struct Record{#[cfg(windows)]pub value:u8,#[cfg(windows)]private:u8}",
            ),
            saved(caller, &source.replace("x.value", "x.")),
        ])
        .unwrap();
        let editor = Editor::new(&h, "a", &|| 1, Some(&p));
        let result = editor.run(
            editor.query(
                "dot",
                Some(Document {
                    uri: caller.into(),
                    version: 1,
                }),
                Action::Completion {
                    position: Position {
                        line: 1,
                        character: col - 2,
                    },
                    trigger: Some('.'),
                },
                10,
            ),
            &Cancellation::default(),
        );
        assert_eq!(result.items.len(), usize::from(trusted));
        if trusted {
            assert!(matches!(&result.items[0],Entry::Completion{label,..} if label=="value"));
        }
    }
}

#[test]
fn cfg_field_definition_and_references_require_an_active_declaration() {
    use hyper_rust_lsp::core::TrustedLibraryTarget;
    for trusted in [false, true] {
        let (rt, plain, _) = setup();
        let rust = if trusted {
            SharedRust::install_with_targets(
                &rt,
                ROOT,
                "demo",
                2_000_000,
                &[TrustedLibraryTarget {
                    source: "fixture".into(),
                    package: "demo".into(),
                    library: "demo".into(),
                    triple: "x86_64-pc-windows-msvc".into(),
                    target_os: "windows".into(),
                    windows: true,
                    test: true,
                    features: None,
                }],
            )
            .unwrap()
        } else {
            plain
        };
        let (p, h) = rust.connect("a", 65536).unwrap();
        for (prefix, attrs, expected) in [
            ("", "#[cfg(other)]", None),
            ("", "#[cfg_attr(other,cfg(windows))]", None),
            ("#[cfg(other)]", "", None),
            ("", "#[cfg(windows)]", trusted.then_some(true)),
            ("", "#[cfg(not(windows))]", trusted.then_some(false)),
            ("", "#[cfg(windows)] #[cfg(feature=\"other\")]", None),
            ("", "", Some(true)),
        ] {
            let code = format!(
                "{prefix}struct Packet{{{attrs} value:u8}}\nfn read(x:&Packet){{use_value(x.value);}}"
            );
            rt.apply(&[saved(LIB, &code)]).unwrap();
            let col = code.lines().nth(1).unwrap().find("x.value").unwrap() as u32 + 2;
            let (mut r, page) = definition(&p, &h, LIB, 1, col);
            match expected {
                None => {
                    assert_eq!(page.status, Status::Partial, "{code}");
                    assert!(page.direct(&r).is_none());
                    assert_eq!(page.items.len(), 1);
                }
                Some(true) => assert_eq!(page.direct(&r).unwrap().name, "value"),
                Some(false) => assert!(page.items.is_empty()),
            }
            use hyper_lsp_core::editor::{Action, Editor, Entry};
            let editor = Editor::new(&h, "a", &|| 1, Some(&p));
            let position = Position {
                line: 1,
                character: col,
            };
            let hover = editor.run(
                editor.query("hover", Some(doc(1)), Action::Hover(position), 10),
                &Cancellation::default(),
            );
            assert_eq!(
                matches!(hover.items.as_slice(), [Entry::Hover { .. }]),
                expected == Some(true),
                "{code} {:?}",
                hover.reason
            );
            let completion = || {
                let page = editor.run(
                    editor.query(
                        "dot",
                        Some(doc(1)),
                        Action::Completion {
                            position,
                            trigger: Some('.'),
                        },
                        10,
                    ),
                    &Cancellation::default(),
                );
                assert_eq!(
                    page.items
                        .iter()
                        .any(|item| matches!(item, Entry::Completion {label,..} if label=="value")),
                    expected == Some(true),
                    "{code} {:?}",
                    page.reason
                );
            };
            completion();
            r.operation = Operation::References;
            r.include_declaration = Some(false);
            let refs = collect(&p, &h, &r, &Cancellation::default());
            assert_eq!(refs.items.len(), usize::from(expected != Some(false)));
            if expected.is_none() {
                assert_eq!(refs.status, Status::Partial);
                assert!(!refs.complete);
            }
            rt.apply(&[saved(LIB, &code.replace("x.value", "x."))])
                .unwrap();
            completion();
        }
    }
}

#[test]
fn child_availability_controls_field_and_trait_coverage_without_reparsing_parent() {
    use hyper_lsp_core::editor::{Action, Editor, Entry};
    let (rt, rust, _) = setup();
    let child = "file:///demo/src/worker.rs";
    let source = "mod worker; pub trait Work {}\nstruct State { value:u8 }\nfn read(x:&State){sink(x.value);}\nfn run(){worker::send(1,2);}";
    rt.apply(&[saved(LIB, source)]).unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    let cancel = Cancellation::default();
    let check = |present: bool| {
        let (mut r, page) = definition(&p, &h, LIB, 2, 25);
        assert_eq!(page.items.len(), 1);
        assert_eq!(
            page.items[0].range.start,
            Position {
                line: 1,
                character: 15
            }
        );
        assert_eq!(page.direct(&r).is_some(), present);
        assert_eq!(page.complete, present);
        r.operation = Operation::References;
        r.include_declaration = Some(false);
        let refs = collect(&p, &h, &r, &cancel);
        assert_eq!(refs.complete, present);
        assert_eq!(refs.items.len(), 1);
        assert_eq!(
            refs.items[0].range.start,
            Position {
                line: 2,
                character: 25
            }
        );
        r.position = Some(Position {
            line: 0,
            character: 22,
        });
        for op in [Operation::Implementation, Operation::References] {
            r.operation = op;
            let hits = collect(&p, &h, &r, &cancel);
            assert_eq!(hits.complete, present);
            assert_eq!(hits.items.len(), usize::from(present));
            if present {
                assert_eq!(hits.items[0].uri, child);
            }
        }
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let ask = |action| e.run(e.query("editor", Some(doc(1)), action, 10), &cancel);
        let hover = ask(Action::Hover(Position {
            line: 2,
            character: 25,
        }));
        assert_eq!(
            matches!(hover.items.as_slice(), [Entry::Hover { .. }]),
            present
        );
        let signature = ask(Action::SignatureHelp(Position {
            line: 3,
            character: 24,
        }));
        assert_eq!(
            matches!(
                signature.items.as_slice(),
                [Entry::SignatureHelp {
                    active_parameter: Some(1),
                    ..
                }]
            ),
            present
        );
        if !present {
            assert_eq!(page.status, Status::Partial);
            assert_eq!(hover.status, Status::Partial);
            assert_eq!(signature.status, Status::Partial);
        }
    };
    check(false);
    rt.apply(&[saved(
        child,
        "struct Job; impl crate::Work for Job {} pub fn send(a:u8,b:u8){}",
    )])
    .unwrap();
    check(true);
    rt.apply(&[Change::Deleted { uri: child.into() }]).unwrap();
    check(false);
    assert_eq!(rust.parses(), 2);
}

#[test]
fn local_field_proof_survives_only_unrelated_pending_modules() {
    use hyper_lsp_core::editor::{Action, Editor, Entry};
    use hyper_rust_lsp::core::TrustedLibraryTarget;
    let (rt, _, _) = setup();
    let rust = SharedRust::install_with_targets(
        &rt,
        ROOT,
        "demo",
        2_000_000,
        &[TrustedLibraryTarget {
            source: "fixture".into(),
            package: "demo".into(),
            library: "demo".into(),
            triple: "x86_64-pc-windows-msvc".into(),
            target_os: "windows".into(),
            windows: true,
            test: true,
            features: None,
        }],
    )
    .unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    let path = "file:///demo/src/api/model.rs";
    let record = "struct Packet { #[cfg(windows)] value:u8 }";
    for (parent, decl, expected) in [
        ("#[cfg(other)] mod model;", record, false),
        ("mod model; mod missing;", record, false),
        ("mod model;", "#[other] struct Packet { value:u8 }", false),
        (
            "mod model;",
            "struct Packet { #[cfg(other)] value:u8 }",
            false,
        ),
        (
            "mod model;",
            "struct Packet { value:u8, #[cfg(other)] value:u8 }",
            false,
        ),
        (
            "mod model;",
            "use unknown::*; struct Packet { value:u8 }",
            false,
        ),
        ("mod model;", record, true),
    ] {
        let code = format!("{decl}\nfn read(x:&Packet){{sink(x.value);}}");
        rt.apply(&[
            saved(
                "file:///demo/Cargo.toml",
                "[package]\nname='demo'\n[dependencies]\nunknown='1'",
            ),
            saved(LIB, "mod api; #[cfg(other)] mod unrelated {}"),
            saved("file:///demo/src/api.rs", parent),
            saved(path, &code),
        ])
        .unwrap();
        let character = code.lines().nth(1).unwrap().find("value").unwrap() as u32;
        let (mut q, page) = definition(&p, &h, path, 1, character);
        assert_eq!(
            page.direct(&q).is_some(),
            expected,
            "{parent} {decl} {page:?}"
        );
        let editor = Editor::new(&h, "a", &|| 1, Some(&p));
        let hover = editor.run(
            editor.query(
                "hover",
                q.document.clone(),
                Action::Hover(Position { line: 1, character }),
                10,
            ),
            &Cancellation::default(),
        );
        assert_eq!(
            matches!(hover.items.as_slice(), [Entry::Hover { .. }]),
            expected
        );
        if expected {
            let hit = page.direct(&q).unwrap();
            assert_eq!(hit.uri, path);
            assert_eq!(
                hit.range.start.character,
                decl.find("value").unwrap() as u32
            );
            q.operation = Operation::References;
            q.include_declaration = Some(false);
            let refs = collect(&p, &h, &q, &Cancellation::default());
            assert_eq!(refs.status, Status::Partial);
            assert!(!refs.complete);
            assert_eq!(refs.items.len(), 1);
        }
    }
}

#[test]
fn explicit_sibling_call_requires_a_closed_public_binding() {
    use hyper_lsp_core::editor::{Action, Editor, Entry};
    use hyper_rust_lsp::core::TrustedLibraryTarget;
    let (rt, _, _) = setup();
    let rust = SharedRust::install_with_targets(
        &rt,
        ROOT,
        "demo",
        2_000_000,
        &[TrustedLibraryTarget {
            source: "fixture".into(),
            package: "demo".into(),
            library: "demo".into(),
            triple: "x86_64-pc-windows-msvc".into(),
            target_os: "windows".into(),
            windows: true,
            test: true,
            features: None,
        }],
    )
    .unwrap();
    let caller = "file:///demo/src/caller.rs";
    let target = "file:///demo/src/journal.rs";
    let plain = "mod caller; mod journal;";
    let pending = "mod caller; mod journal; #[cfg(other)] mod unrelated {}";
    let code = "fn run(){crate::journal::save(1,2);}";
    let public = "pub fn save(a:u8,b:u8){}";
    let (p, h) = rust.connect("a", 65536).unwrap();
    for (root, body, decl, missing, expected) in [
        (plain, code, public, true, true),
        (
            plain,
            code,
            "#[inline] pub fn save(a:u8,b:u8){}",
            true,
            true,
        ),
        (
            plain,
            code,
            "#![allow(dead_code)] pub fn save(a:u8,b:u8){}",
            true,
            true,
        ),
        (
            plain,
            "#[allow(dead_code)] fn run(){crate::journal::save(1,2);}",
            "fn save(a:u8,b:u8){}",
            true,
            false,
        ),
        (plain, code, "fn save(a:u8,b:u8){}", true, false),
        (
            "#![allow(dead_code)] mod caller; mod journal;",
            code,
            "fn save(a:u8,b:u8){}",
            false,
            false,
        ),
        (
            plain,
            code,
            "#[replace] pub fn save(a:u8,b:u8){}",
            false,
            false,
        ),
        (plain, code, "pub(crate) fn save(a:u8,b:u8){}", true, true),
        (plain, code, "pub(super) fn save(a:u8,b:u8){}", true, true),
        (
            plain,
            code,
            "#[cfg(windows)] pub fn save(a:u8,b:u8){}",
            true,
            true,
        ),
        (
            pending,
            "fn run(){wrap!(crate::journal::save(1,2));}",
            public,
            true,
            false,
        ),
        (pending, code, "fn save(a:u8,b:u8){}", true, false),
        (
            pending,
            code,
            "#[cfg(other)] pub fn save(a:u8,b:u8){}",
            false,
            false,
        ),
        (
            pending,
            code,
            "#[replace] pub fn save(a:u8,b:u8){}",
            true,
            false,
        ),
        (
            pending,
            code,
            "pub fn save(a:u8,b:u8){} #[cfg(other)] pub fn save(){}",
            true,
            false,
        ),
        (
            pending,
            code,
            "use unknown::*; pub fn save(a:u8,b:u8){}",
            true,
            false,
        ),
        (
            "mod caller; #[cfg(other)] mod journal;",
            code,
            public,
            true,
            false,
        ),
        (
            "#[cfg(other)] mod caller; mod journal;",
            code,
            public,
            true,
            false,
        ),
        (
            "mod caller; mod journal; mod absent;",
            code,
            public,
            true,
            false,
        ),
        (
            pending,
            "#[cfg(other)] fn run(){crate::journal::save(1,2);}",
            public,
            true,
            false,
        ),
        (
            pending,
            "use crate::journal; fn run(){journal::save(1,2);}",
            public,
            true,
            false,
        ),
        (pending, code, public, false, true),
        (pending, code, public, true, true),
    ] {
        let manifest = if missing {
            "[package]\nname='demo'\n[dependencies]\nunknown='1'"
        } else {
            "[package]\nname='demo'"
        };
        rt.apply(&[
            saved("file:///demo/Cargo.toml", manifest),
            saved(LIB, root),
            saved(caller, body),
            saved(target, decl),
        ])
        .unwrap();
        let col = body.find("save").unwrap() as u32;
        let (mut q, page) = definition(&p, &h, caller, 0, col);
        assert_eq!(
            page.direct(&q).is_some(),
            expected,
            "{root} {body} {decl} {page:?}"
        );
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let run = |action| {
            e.run(
                e.query("e", q.document.clone(), action, 10),
                &Cancellation::default(),
            )
        };
        let pos = |character| Position { line: 0, character };
        let hover = run(Action::Hover(pos(col)));
        let help = run(Action::SignatureHelp(pos(col + 7)));
        if !expected {
            assert_eq!(page.status, Status::Partial);
            assert!(hover.items.is_empty() && help.items.is_empty());
            continue;
        }
        let hit = page.direct(&q).unwrap();
        assert_eq!(hit.uri, target);
        assert_eq!(hit.range.start, pos(decl.find("save").unwrap() as u32));
        assert!(
            matches!(hover.items.as_slice(),[Entry::Hover{source,..}] if source.document.uri==target && source.range==hit.range)
        );
        assert!(
            matches!(help.items.as_slice(),[Entry::SignatureHelp{active_parameter:Some(1),signatures,..}] if signatures[0].contains("save(a:u8,b:u8)"))
        );
        q.operation = Operation::References;
        q.include_declaration = Some(false);
        let refs = collect(&p, &h, &q, &Cancellation::default());
        assert_eq!(refs.status, Status::Partial);
        assert!(!refs.complete);
    }
}

#[test]
fn clean_handoff_reuses_saved_definition_and_structure_without_the_draft() {
    let (rt, rust, budget) = setup();
    let session = rt.session("host").unwrap();
    {
        let (p, h) = rust.bind(session.clone(), 65536).unwrap();
        query(&p, &h, "host", 1, "go");
    }
    rt.apply(&[Change::Edit {
        session: "host".into(),
        document: doc(2),
        text: BASE.replace("go", "up").into(),
    }])
    .unwrap();
    let (p, h) = rust.bind(session.clone(), 65536).unwrap();
    query(&p, &h, "host", 2, "up");
    let c = Cancellation::default();
    let generation = || h.revision();
    let old = Hosted::new(&h, "host", &generation, Some(&p));
    let ticket = old.query("old", doc(2), None, 1);
    let next = session.replace_clean(session.revision(), &c).unwrap();
    let denied = old.structure(&ticket, &c);
    assert!(denied.items.is_empty() && !denied.complete);
    let (fresh, handle) = rust.bind(next, 65536).unwrap();
    query(&fresh, &handle, "host", 1, "go");
    assert_eq!(rust.parses(), 2);
    drop((p, h, session, fresh, handle));
    assert_eq!(budget.in_use(), 0);
}
#[test]
fn comment_banner_does_not_consume_ast_nodes() {
    let code = format!("//{}\n{BASE}", "-".repeat(1_000_000));
    let budget = Arc::new(Budget::new(100_000_000));
    let rt = Runtime::new("W", ROOT, budget.clone()).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 2_000_000).unwrap();
    rt.apply(&[
        saved("file:///demo/Cargo.toml", "[package]\nname='demo'"),
        saved(LIB, &code),
    ])
    .unwrap();
    let (p, h) = rust.connect("a", 4_000_000).unwrap();
    let (q, page) = definition(&p, &h, LIB, 1, 21);
    assert_eq!(
        page.direct(&q).map(|i| i.name.as_str()),
        Some("go"),
        "{:?}",
        page.status
    );
    assert_eq!(rust.parses(), 1);
}

#[test]
fn denied_or_cancelled_work_does_not_start_syn_or_poison_other_documents() {
    let (rt, rust, budget) = setup();
    let other = "file:///demo/src/other.rs";
    let s = rt.session("bounded").unwrap();
    let c = Cancellation::default();
    let stop = Cancellation::default();
    stop.cancel();
    let extract = |uri: &str, c: &Cancellation| s.facts(&s.view(rust.analysis(), uri).unwrap(), c);
    for prefix in ["///", "//!", "fn first(){}\n//", "/*\n//"] {
        let code = format!("{prefix}{}\n{BASE}", "-".repeat(100_000));
        rt.apply(&[saved(other, &code)]).unwrap();
        let before = budget.in_use();
        assert!(matches!(extract(other, &c), Err(Error::BudgetExceeded)));
        assert_eq!(budget.in_use(), before);
    }
    assert!(matches!(extract(LIB, &stop), Err(Error::Cancelled)));
    assert_eq!(rust.parses(), 0);
    drop(extract(LIB, &c).unwrap());
    rt.apply(&[saved(other, BASE)]).unwrap();
    drop(extract(other, &c).unwrap());
    drop(extract(other, &c).unwrap());
    assert_eq!(rust.parses(), 2);
}

#[cfg(all(windows, target_pointer_width = "64"))]
#[test]
#[ignore = "CI starts a fresh Release process per input and budget"]
fn admission_sample() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn K32GetProcessMemoryInfo(process: isize, counters: *mut u64, size: u32) -> i32;
    }
    let case = std::env::var("RUST_SAMPLE").unwrap();
    let cap = std::env::var("RUST_BUDGET")
        .unwrap()
        .parse::<usize>()
        .unwrap();
    let real = include_str!("../src/lib.rs");
    let text = match case.as_str() {
        "real" => real.to_owned(),
        "sparse" => format!("//{}\n{BASE}", "-".repeat(real.len() - BASE.len() - 3)),
        "dense" => {
            let mut t = String::new();
            for n in 0..2500 {
                t.push_str(&format!("pub fn item_{n}(){{}}\n"));
            }
            t.push_str("fn tail(){item_2499();}");
            t.push_str(&" ".repeat(real.len() - t.len()));
            t
        }
        _ => panic!(),
    };
    assert_eq!(text.len(), real.len());
    let budget = Arc::new(Budget::new(cap));
    {
        let rt = Runtime::new("W", ROOT, budget.clone()).unwrap();
        let rust = SharedRust::install(&rt, ROOT, "demo", 2_000_000).unwrap();
        rt.apply(&[saved(LIB, &text)]).unwrap();
        let s = rt.session("a").unwrap();
        let v = s.view(rust.analysis(), LIB).unwrap();
        let start = Instant::now();
        let c = Cancellation::default();
        let f = s.facts(&v, &c).unwrap();
        let elapsed = start.elapsed();
        drop(s.facts(&v, &c).unwrap());
        assert_eq!(rust.parses(), 1);
        // x64 PROCESS_MEMORY_COUNTERS: cb and PageFaultCount occupy the first u64.
        let mut counters = [0_u64; 12];
        // SAFETY: current process pseudo-handle, aligned writable 96-byte buffer.
        unsafe {
            assert_ne!(K32GetProcessMemoryInfo(-1, counters.as_mut_ptr(), 96), 0);
        }
        println!(
            "admission case={case} cap={cap} source={} fact={} peak_lease={} peak_ws={} elapsed={elapsed:?}",
            text.len(),
            f.as_slice().len(),
            budget.peak(),
            counters[1]
        );
        assert!(budget.peak() <= cap);
    }
    assert_eq!(budget.in_use(), 0);
}
