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

#[cfg(all(windows, feature = "sqlite"))]
#[test]
fn released_cross_crate_facts_reopen_and_recheck_text() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Counted(Inventory, AtomicUsize, std::sync::atomic::AtomicBool);
    impl WorkspaceFiles for Counted {
        fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            self.0.visit(c, f)
        }
        fn read(&self, uri: &str) -> Result<Arc<str>> {
            if uri.ends_with(".rs") {
                if uri == MODEL && self.2.load(Ordering::Relaxed) {
                    return Err(Error::Denied);
                }
                self.1.fetch_add(1, Ordering::Relaxed);
            }
            self.0.read(uri)
        }
    }
    let dir = std::env::temp_dir().join(format!("rust-manifest-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for (pass, expected, hits) in [(0, 3, 0), (1, 0, 3), (2, 1, 2)] {
        let rt = Runtime::open_cached("w", ROOT, Arc::new(Budget::new(8 << 20)), &dir, 4_000_000)
            .unwrap();
        let rust = SharedRust::install(&rt, ROOT, "demo", 1 << 20).unwrap();
        let mut files = inventory();
        if pass == 2 {
            let before = &files.0[MODEL];
            let changed = before.replace("pub trait Render { ", "\npub trait Render {");
            assert_eq!(changed.len(), before.len());
            files.0.insert(MODEL.into(), changed.into());
        }
        let files = Arc::new(Counted(files, AtomicUsize::default(), false.into()));
        let (p, h) = rust
            .bind_with_files(rt.session("a").unwrap(), files.clone(), 65536)
            .unwrap();
        let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"alias","sessionId":"a","revision":h.revision(),"operation":"definition","document":{"uri":MAIN,"version":1},"position":{"line":2,"character":14}})).unwrap();
        let start = std::time::Instant::now();
        let page = collect(&p, &h, &q, &Cancellation::default());
        let reads = files.1.load(Ordering::Relaxed);
        eprintln!("pass {pass} reads {reads} elapsed {:?}", start.elapsed());
        let hit = page.direct(&q).unwrap();
        assert_eq!(hit.uri, MODEL);
        if pass == 2 {
            assert_eq!(hit.range.start.line, 1);
        }
        assert_eq!(rust.parses(), expected);
        assert_eq!(rt.cache_stats().unwrap().hits, hits);
        assert_eq!(q.revision, h.revision());
        assert!(h.list().is_empty());
        // Three Rust leaves plus original/target/revalidation in each
        // of the two independent Core Delivery guards.
        assert_eq!(reads, 9);
        if pass == 2 {
            let c = Cancellation::default();
            c.cancel();
            assert_eq!(collect(&p, &h, &q, &c).status, Status::Cancelled);
            let session = rt.session("draft").unwrap();
            rt.apply(&[Change::Edit {
                session: "draft".into(),
                document: Document {
                    uri: MODEL.into(),
                    version: 2,
                },
                text: "\n\npub trait Render {}".into(),
            }])
            .unwrap();
            assert_eq!(
                collect(&p, &h, &q, &Cancellation::default())
                    .direct(&q)
                    .unwrap()
                    .range
                    .start
                    .line,
                1
            );
            let (draft, dh) = rust.bind_with_files(session, files.clone(), 65536).unwrap();
            let mut request = q.clone();
            request.session_id = "draft".into();
            request.revision = dh.revision();
            let result = collect(&draft, &dh, &request, &Cancellation::default());
            assert_eq!(result.direct(&request).unwrap().range.start.line, 2);
            rt.apply(&[Change::Edit {
                session: "draft".into(),
                document: Document {
                    uri: MODEL.into(),
                    version: 3,
                },
                text: "pub trait Render {}".into(),
            }])
            .unwrap();
            assert_eq!(
                collect(&draft, &dh, &request, &Cancellation::default()).status,
                Status::Stale
            );
            files.2.store(true, Ordering::Relaxed);
            let denied = collect(&p, &h, &q, &Cancellation::default());
            assert!(!denied.complete && denied.items.is_empty());
            files.2.store(false, Ordering::Relaxed);
            rt.revoke();
            assert!(
                collect(&p, &h, &q, &Cancellation::default())
                    .items
                    .is_empty()
            );
            assert!(
                collect(&draft, &dh, &request, &Cancellation::default())
                    .items
                    .is_empty()
            );
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn diagnostics_page_the_authorized_manifest_and_respect_affected_scope() {
    use hyper_lsp_core::editor::*;
    let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 1 << 20).unwrap();
    let mut files = inventory();
    for uri in [MAIN, MODEL] {
        files.0.insert(uri.into(), "fn bad(){let a = ;}".into());
    }
    let (p, h) = rust
        .bind_with_files(rt.session("a").unwrap(), Arc::new(files), 65536)
        .unwrap();
    let editor = Editor::new(&h, "a", &|| 1, Some(&p));
    let c = Cancellation::default();
    let query = |s| editor.query("diagnose", None, Action::Diagnostics(s), 1);
    let mut ticket = Some(query(Scope::Project));
    let mut found = vec![];
    while let Some(t) = ticket {
        let page = editor.run(t, &c);
        assert_eq!(page.status, Status::Partial);
        assert!(!page.complete);
        assert!(page.items.len() <= 1);
        for item in page.items {
            let Entry::Diagnostic { location, .. } = item else {
                panic!()
            };
            found.push(location.document.uri);
        }
        ticket = page.next;
    }
    assert_eq!(found, [MODEL, MAIN]);
    assert_eq!(rust.parses(), 3);
    let affected = Scope::Affected(vec![Document {
        uri: MAIN.into(),
        version: 1,
    }]);
    let page = editor.run(query(affected), &c);
    assert!(
        matches!(page.items.as_slice(),[Entry::Diagnostic{location,..}] if location.document.uri==MAIN)
    );
    assert!(page.next.is_none());
    let old = editor.run(query(Scope::Project), &c).next.unwrap();
    rt.revoke();
    assert_eq!(editor.run(old, &c).status, Status::Stale);
}

#[test]
fn a_late_manifest_failure_discards_even_a_full_diagnostic_page() {
    use hyper_lsp_core::editor::*;
    struct Failing;
    impl WorkspaceFiles for Failing {
        fn visit(&self, _: &Cancellation, visit: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            visit(MAIN)?;
            Err(Error::Denied)
        }
        fn read(&self, _: &str) -> Result<Arc<str>> {
            Ok("fn broken(".into())
        }
    }
    let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 1 << 20).unwrap();
    let (p, h) = rust
        .bind_with_files(rt.session("a").unwrap(), Arc::new(Failing), 65536)
        .unwrap();
    let editor = Editor::new(&h, "a", &|| 1, Some(&p));
    let page = editor.run(
        editor.query("d", None, Action::Diagnostics(Scope::Project), 1),
        &Cancellation::default(),
    );
    assert_eq!(rust.parses(), 1);
    assert_eq!(page.status, Status::Error);
    assert!(!page.complete && page.items.is_empty() && page.next.is_none());
}

#[test]
fn project_diagnostics_resume_inside_file_and_continue_to_next_document() {
    use hyper_lsp_core::editor::*;
    let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 1 << 20).unwrap();
    let mut files = inventory();
    files.0.insert(
        MODEL.into(),
        "fn one(){1}\nfn two(){false}\nfn three(){return 3;}".into(),
    );
    files.0.insert(MAIN.into(), "fn four(){'x'}".into());
    let (p, h) = rust
        .bind_with_files(rt.session("a").unwrap(), Arc::new(files), 65536)
        .unwrap();
    let editor = Editor::new(&h, "a", &|| 1, Some(&p));
    let mut ticket = Some(editor.query("d", None, Action::Diagnostics(Scope::Project), 2));
    let mut found = vec![];
    while let Some(t) = ticket {
        let page = editor.run(t, &Cancellation::default());
        assert_eq!(page.status, Status::Partial);
        for issue in page.items {
            let Entry::Diagnostic { location, .. } = issue else {
                panic!()
            };
            found.push((location.document.uri, location.range.start.line));
        }
        ticket = page.next;
    }
    assert_eq!(
        found,
        [
            (MODEL.into(), 0),
            (MODEL.into(), 1),
            (MODEL.into(), 2),
            (MAIN.into(), 0)
        ]
    );
}

#[test]
fn project_diagnostics_read_each_clean_nonresident_source_once_per_pass() {
    use hyper_lsp_core::editor::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Files(AtomicUsize);
    impl WorkspaceFiles for Files {
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            for i in 0..257 {
                f(&format!("{ROOT}src/file{i:03}.rs"))?;
            }
            Ok(())
        }
        fn read(&self, _: &str) -> Result<Arc<str>> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok("fn clean() {}".into())
        }
    }

    let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 1 << 20).unwrap();
    let files = Arc::new(Files::default());
    let (p, h) = rust
        .bind_with_files(rt.session("a").unwrap(), files.clone(), 65536)
        .unwrap();
    let editor = Editor::new(&h, "a", &|| 1, Some(&p));
    let c = Cancellation::default();
    let query = || editor.query("diagnose", None, Action::Diagnostics(Scope::Project), 10);
    for _ in 0..2 {
        let page = editor.run(query(), &c);
        assert_eq!(page.status, Status::Partial);
        assert!(page.items.is_empty() && page.next.is_none());
        assert_eq!(files.0.swap(0, Ordering::Relaxed), 257);
        assert!(h.list().is_empty());
    }
    c.cancel();
    assert_eq!(editor.run(query(), &c).status, Status::Cancelled);
    assert_eq!(files.0.load(Ordering::Relaxed), 0);
}

#[cfg(windows)]
#[test]
fn memory_manifest_reuses_only_reauthorized_matching_facts() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    struct Changing(Inventory, AtomicUsize, AtomicUsize);
    impl WorkspaceFiles for Changing {
        fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            self.0.visit(c, f)
        }
        fn read(&self, uri: &str) -> Result<Arc<str>> {
            if uri == MODEL {
                self.1.fetch_add(1, Relaxed);
                match self.2.load(Relaxed) {
                    1 => {
                        let old = &self.0.0[MODEL];
                        let new = old.replace("pub trait Render { ", "\npub trait Render {");
                        assert_eq!(old.len(), new.len());
                        return Ok(new.into());
                    }
                    2 => return Err(Error::Denied),
                    _ => {}
                }
            }
            self.0.read(uri)
        }
    }
    let budget = Arc::new(Budget::new(8 << 20));
    let rt = Runtime::new("w", ROOT, budget.clone()).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 1 << 20).unwrap();
    let files = Arc::new(Changing(inventory(), 0.into(), 0.into()));
    let session = rt.session("a").unwrap();
    let (p, h) = rust
        .bind_with_files(session.clone(), files.clone(), 65536)
        .unwrap();
    let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"alias","sessionId":"a","revision":h.revision(),"operation":"definition","document":{"uri":MAIN,"version":1},"position":{"line":2,"character":14}})).unwrap();
    let baseline = budget.in_use();
    // Each lookup reads the target for analysis and both delivery guards.
    for (read, change, parses) in [(3, 0, 3), (6, 0, 3), (9, 1, 4)] {
        files.2.store(change, Relaxed);
        let page = collect(&p, &h, &q, &Cancellation::default());
        let hit = page.direct(&q).unwrap();
        assert_eq!(hit.uri, MODEL);
        assert_eq!(hit.range.start.line, change as u32);
        assert_eq!(files.1.load(Relaxed), read);
        assert_eq!(rust.parses(), parses);
        assert!(h.list().is_empty());
    }
    files.2.store(2, Relaxed);
    let denied = collect(&p, &h, &q, &Cancellation::default());
    assert!(denied.items.is_empty() && !denied.complete);
    assert_eq!(files.1.load(Relaxed), 10);
    assert_eq!(rust.parses(), 4);
    // Evict the idle facts while keeping the provider attached.
    drop(session.reserve((8 << 20) - baseline).unwrap());
    assert_eq!(budget.in_use(), baseline);
    files.2.store(0, Relaxed);
    let page = collect(&p, &h, &q, &Cancellation::default());
    assert_eq!(page.direct(&q).unwrap().range.start.line, 0);
    assert_eq!(rust.parses(), 7);
    drop((p, h, session));
    assert_eq!(budget.in_use(), 0);
}

#[cfg(windows)]
#[test]
fn editor_reuses_manifest_facts_and_still_checks_access() {
    use hyper_lsp_core::editor::{Action, Editor, Entry, Scope};
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    struct Inputs(AtomicBool);
    impl WorkspaceFiles for Inputs {
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            f("file:///pair/Cargo.toml")?;
            f("file:///pair/src/lib.rs")
        }
        fn read(&self, uri: &str) -> Result<Arc<str>> {
            match uri {
                "file:///pair/Cargo.toml" => Ok("[package]\nname='pair'".into()),
                "file:///pair/src/lib.rs" if !self.0.load(Relaxed) => {
                    Ok("fn add(a:i32,b:i32)->i32{a+b}\nfn f(){add(1,2);}".into())
                }
                _ => Err(Error::Denied),
            }
        }
    }
    let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "pair", 1 << 20).unwrap();
    let files = Arc::new(Inputs(false.into()));
    let (p, h) = rust
        .bind_with_files(rt.session("a").unwrap(), files.clone(), 65536)
        .unwrap();
    let editor = Editor::new(&h, "a", &|| 1, Some(&p));
    let doc = Document {
        uri: "file:///pair/src/lib.rs".into(),
        version: 1,
    };
    let run = |action| {
        editor.run(
            editor.query("e", Some(doc.clone()), action, 10),
            &Cancellation::default(),
        )
    };
    let hover = Action::Hover(Position {
        line: 1,
        character: 7,
    });
    for _ in 0..2 {
        let sig = run(Action::SignatureHelp(Position {
            line: 1,
            character: 13,
        }));
        assert!(matches!(
            sig.items.as_slice(),
            [Entry::SignatureHelp {
                active_parameter: Some(1),
                ..
            }]
        ));
        assert!(
            matches!(run(hover.clone()).items.as_slice(),[Entry::Hover{source,..}] if source.range.start.line==0)
        );
        assert_eq!(
            run(Action::Diagnostics(Scope::File)).status,
            Status::Partial
        );
        assert_eq!(rust.parses(), 1);
        assert!(h.list().is_empty());
    }
    files.0.store(true, Relaxed);
    let denied = run(hover);
    assert!(!denied.complete && denied.items.is_empty());
    assert_eq!(rust.parses(), 1);
}

#[test]
fn manifest_definitions_do_not_consume_other_files_reference_pages() {
    let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "pair", 1 << 20).unwrap();
    let a = "file:///pair/src/left.rs";
    let b = "file:///pair/src/right.rs";
    let left = "pub fn left(){crate::right::right();}";
    let right = "pub fn right(){crate::left::left();}\nfn call(){right();}";
    let files = Inventory(
        [
            ("file:///pair/Cargo.toml", "[package]\nname='pair'"),
            ("file:///pair/src/lib.rs", "mod left;mod right;"),
            (a, left),
            (b, right),
        ]
        .into_iter()
        .map(|(path, src)| (path.to_string(), Arc::from(src)))
        .collect(),
    );
    let (p, h) = rust
        .bind_with_files(rt.session("a").unwrap(), Arc::new(files), 65536)
        .unwrap();
    let c = Cancellation::default();
    let request = |uri: &str, col: usize| -> Request {
        serde_json::from_value(serde_json::json!({
           "contract":"H1","workspaceId":"w","sessionId":"a","revision":h.revision(),
           "requestId":"two-way","operation":"definition","document":{"uri":uri,"version":1},
           "position":{"line":0,"character":col}
        }))
        .unwrap()
    };
    let q = request(a, left.rfind("right").unwrap());
    let page = collect(&p, &h, &q, &c);
    let hit = page.direct(&q).unwrap();
    assert_eq!(hit.uri, b);
    let mut refs = request(b, hit.range.start.character as usize);
    refs.operation = Operation::References;
    refs.include_declaration = Some(false);
    refs.limit = Some(1);
    let first = collect(&p, &h, &refs, &c);
    assert_eq!(first.items.len(), 1);
    assert_eq!(first.items[0].uri, a);
    refs.cursor = Some(first.next_cursor.unwrap());
    let reverse = request(b, right.rfind("left").unwrap());
    assert_eq!(
        collect(&p, &h, &reverse, &c).direct(&reverse).unwrap().uri,
        a
    );
    let last = collect(&p, &h, &refs, &c);
    assert!(last.complete && last.next_cursor.is_none());
    assert_eq!(last.items.len(), 1);
    assert_eq!(last.items[0].uri, b);
    assert_eq!(last.items[0].range.start.line, 1);
    #[cfg(windows)]
    assert_eq!(rust.parses(), 3);
}

#[test]
fn joint_read_releases_each_sibling_before_loading_the_next() {
    use std::sync::{Mutex, Weak};
    struct Transient(Inventory, Mutex<Option<Weak<str>>>);
    impl WorkspaceFiles for Transient {
        fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            self.0.visit(c, f)
        }
        fn read(&self, uri: &str) -> Result<Arc<str>> {
            let content = self.0.read(uri)?;
            if !uri.contains("/src/part") {
                return Ok(content);
            }
            let mut last = self.1.lock().unwrap();
            if last.as_ref().and_then(Weak::upgrade).is_some() {
                return Err(Error::Conflict);
            }
            let fresh: Arc<str> = content.as_ref().into();
            *last = Some(Arc::downgrade(&fresh));
            Ok(fresh)
        }
    }
    let mut files = BTreeMap::new();
    files.insert(
        format!("{ROOT}Cargo.toml"),
        Arc::from("[package]\nname='example'"),
    );
    let mut lib = String::new();
    for i in 0..20 {
        lib.push_str(&format!("pub mod part{i};\n"));
        let text = format!("//{}\r\n/*🦀汉*/pub fn leaf{i}(){{}}", "a".repeat(1000));
        files.insert(format!("{ROOT}src/part{i}.rs"), Arc::from(text));
    }
    lib.push_str("fn call(){part19::leaf19();}");
    let uri = format!("{ROOT}src/lib.rs");
    files.insert(uri.clone(), Arc::from(lib));
    let budget = Arc::new(Budget::new(8 << 20));
    let rt = Runtime::new("w", ROOT, budget.clone()).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "example", 1 << 20).unwrap();
    let s = rt.session("a").unwrap();
    let files = Arc::new(Transient(Inventory(files), Mutex::new(None)));
    let (p, h) = rust.bind_with_files(s, files, 4096).unwrap();
    let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"definition","sessionId":"a","revision":h.revision(),"operation":"definition","document":{"uri":uri,"version":1},"position":{"line":20,"character":20}})).unwrap();
    let result = collect(&p, &h, &q, &Cancellation::default());
    let hit = result.direct(&q).unwrap();
    assert_eq!(hit.uri, format!("{ROOT}src/part19.rs"));
    assert_eq!(
        hit.range.start,
        Position {
            line: 1,
            character: 14
        }
    );
    assert_eq!(hit.range.end.character, 20);
    assert_eq!(rust.parses(), 21);
    drop((p, h));
    assert_eq!(budget.in_use(), 0);
}

#[cfg(feature = "sqlite")]
#[test]
fn uncalibrated_manifest_measures_source_scope_separately_from_fact_hits() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    #[derive(Default)]
    struct Meter {
        unordered: bool,
        visits: AtomicUsize,
        entries: AtomicUsize,
        reads: AtomicUsize,
        bytes: AtomicUsize,
        skipped: AtomicUsize,
    }
    impl WorkspaceFiles for Meter {
        fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            self.visits.fetch_add(1, Relaxed);
            let mut entries: Vec<_> = ["Cargo.toml".to_string(), "src/lib.rs".to_string()]
                .into_iter()
                .chain(
                    (0..210).flat_map(|i| [format!("src/m{i}.rs"), format!("src/unlinked{i}.rs")]),
                )
                .collect();
            if !self.unordered {
                entries.sort_unstable();
            }
            for name in entries {
                if c.cancelled() {
                    return Err(Error::Cancelled);
                }
                self.entries.fetch_add(1, Relaxed);
                if self.unordered {
                    println!("unordered visit {name}");
                }
                f(&format!("{ROOT}{name}"))?;
            }
            Ok(())
        }
        fn read(&self, u: &str) -> Result<Arc<str>> {
            self.reads.fetch_add(1, Relaxed);
            let t = match u.strip_prefix(ROOT).ok_or(Error::Denied)? {
                "Cargo.toml" => "[package]\nname='large'\nversion='1.0.0'".to_owned(),
                "src/lib.rs" => {
                    (0..210).map(|i| format!("mod m{i};\n")).collect::<String>()
                        + "fn check(){m209::tail();}"
                }
                name if name.starts_with("src/m") => format!(
                    "pub const KEY:&str=\"{name}{}\";\npub fn tail(){{}}",
                    "0123456789abcdef".repeat(6000)
                ),
                _ => {
                    self.skipped.fetch_add(1, Relaxed);
                    return Err(Error::Denied);
                }
            };
            self.bytes.fetch_add(t.len(), Relaxed);
            Ok(t.into())
        }
    }
    let dir = std::env::temp_dir().join(format!("rust-access-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let files = Arc::new(Meter::default());
    for mode in ["cold", "reopen"] {
        let budget = Arc::new(Budget::new(100_000_000));
        let rt = Runtime::open_cached("w", ROOT, budget.clone(), &dir, 64_000_000).unwrap();
        let rust = SharedRust::install(&rt, ROOT, "large", 2_000_000).unwrap();
        let session = rt.session("a").unwrap();
        let (p, h) = rust
            .bind_with_files(session.clone(), files.clone(), 20_000_000)
            .unwrap();
        let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"tail","sessionId":"a","revision":h.revision(),"operation":"definition","document":{"uri":format!("{ROOT}src/lib.rs"),"version":1},"position":{"line":210,"character":19}})).unwrap();
        if mode == "cold" {
            let invalid = Arc::new(Meter {
                unordered: true,
                ..Meter::default()
            });
            let (bad, bh) = rust
                .bind_with_files(session.clone(), invalid.clone(), 20_000_000)
                .unwrap();
            let bq = q.clone();
            let r = collect(&bad, &bh, &bq, &Cancellation::default());
            println!(
                "unordered status={:?} complete={} rows={} entries={} reads={} bytes={}",
                r.status,
                r.complete,
                r.items.len(),
                invalid.entries.load(Relaxed),
                invalid.reads.load(Relaxed),
                invalid.bytes.load(Relaxed)
            );
            assert!(!r.complete && r.items.is_empty() && r.direct(&bq).is_none());
            assert_eq!(rust.parses(), 0);
        }
        for round in 0..2 {
            let c = Cancellation::default();
            let before = rt.cache_stats().unwrap();
            let parses = rust.parses();
            let now = std::time::Instant::now();
            let page = collect(&p, &h, &q, &c);
            let elapsed = now.elapsed();
            let delta = rust.parses() - parses;
            let hits = rt.cache_stats().unwrap().hits - before.hits;
            let reads = files.reads.swap(0, Relaxed);
            let bytes = files.bytes.swap(0, Relaxed);
            println!(
                "manifest_uncalibrated {mode} {round} visit_calls={} entries={} reads={reads} bytes={bytes} sqlite_hits={hits} parses={delta} peak_lease={} elapsed={elapsed:?}",
                files.visits.swap(0, Relaxed),
                files.entries.swap(0, Relaxed),
                budget.peak()
            );
            println!(
                "sorted status={:?} complete={} rows={}",
                page.status,
                page.complete,
                page.items.len()
            );
            let d = page.direct(&q).unwrap();
            assert_eq!(d.uri, format!("{ROOT}src/m209.rs"));
            assert_eq!(
                d.range.start,
                Position {
                    line: 1,
                    character: 7
                }
            );
            assert_eq!(files.skipped.load(Relaxed), 0);
            if mode == "cold" && round == 0 {
                assert!(bytes > 20_000_000);
                assert_eq!(delta, 211);
            } else {
                assert_eq!(delta, 0);
            }
            if mode == "reopen" && round == 0 {
                assert_eq!(hits, 211);
            }
        }
        // Revocation fences the store. Only an orderly close permits reopen.
        if mode == "reopen" {
            rt.revoke();
            let denied = collect(&p, &h, &q, &Cancellation::default());
            assert!(denied.items.is_empty() && !denied.complete);
            assert_eq!(files.reads.load(Relaxed), 0);
        }
        drop((p, h, session, rust, rt));
        assert_eq!(budget.in_use(), 0);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

// Compare actual paths against the known dependency graph, not a read-count cap.
#[test]
fn access_oracle_rejects_correct_full_scans_and_stale_zero_read_answers() {
    use std::sync::{
        Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    };
    #[derive(Default)]
    struct Trace {
        entries: usize,
        reads: Vec<String>,
        bytes: usize,
    }
    impl Trace {
        fn ready_safe(&self, current: bool, delivered: bool, required: &Inventory) -> bool {
            if !current {
                return !delivered && self.reads.is_empty();
            }
            delivered
                && self.entries <= required.0.len()
                && self.reads.iter().all(|u| required.0.contains_key(u))
        }
    }
    struct Watch {
        files: Inventory,
        valid: AtomicBool,
        trace: Mutex<Trace>,
    }
    impl WorkspaceFiles for Watch {
        fn current(&self) -> bool {
            self.valid.load(Relaxed)
        }
        fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            self.files.visit(c, &mut |u| {
                self.trace.lock().unwrap().entries += 1;
                f(u)
            })
        }
        fn read(&self, u: &str) -> Result<Arc<str>> {
            let value = self.files.read(u)?;
            let mut t = self.trace.lock().unwrap();
            t.reads.push(u.into());
            t.bytes += value.len();
            Ok(value)
        }
    }
    let graph = inventory();
    let mut sizes = vec![];
    for count in [100, 10_000] {
        let mut all = inventory();
        for i in 0..count {
            all.0.insert(
                format!("{ROOT}unrelated/{i}.rs"),
                "pub trait Render {}".into(),
            );
        }
        let w = Arc::new(Watch {
            files: all,
            valid: AtomicBool::new(true),
            trace: Mutex::default(),
        });
        let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(32 << 20))).unwrap();
        let rust = SharedRust::install(&rt, ROOT, "demo", 1 << 20).unwrap();
        let (p, h) = rust
            .bind_with_files(rt.session("a").unwrap(), w.clone(), 2 << 20)
            .unwrap();
        let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"alias","sessionId":"a","revision":h.revision(),"operation":"definition","document":{"uri":MAIN,"version":1},"position":{"line":2,"character":14}})).unwrap();
        let c = Cancellation::default();
        let hit = collect(&p, &h, &q, &c);
        assert_eq!(hit.direct(&q).unwrap().uri, MODEL);
        let actual = std::mem::take(&mut *w.trace.lock().unwrap());
        println!(
            "uncalibrated unrelated={count} entries={} reads={} bytes={} parses={} ready_safe={}",
            actual.entries,
            actual.reads.len(),
            actual.bytes,
            rust.parses(),
            actual.ready_safe(true, true, &graph)
        );
        assert!(actual.reads.iter().all(|u| graph.0.contains_key(u)));
        sizes.push((actual.bytes, rust.parses()));
        // Inject a legal read of every source with the same correct result.
        for path in w.files.0.keys() {
            w.read(path).unwrap();
        }
        let scanned = std::mem::take(&mut *w.trace.lock().unwrap());
        assert!(!scanned.ready_safe(true, hit.direct(&q).is_some(), &graph));
        // Simulate a watcher gap and replay the previously valid answer with zero reads.
        w.valid.store(false, Relaxed);
        assert!(!Trace::default().ready_safe(false, hit.direct(&q).is_some(), &graph));
        let stale = collect(&p, &h, &q, &c);
        assert!(!stale.complete && stale.items.is_empty());
        assert!(
            w.trace
                .lock()
                .unwrap()
                .ready_safe(false, stale.direct(&q).is_some(), &graph)
        );
    }
    assert_eq!(sizes[0], sizes[1]);
}

#[test]
fn epoch_gap_invalidates_the_old_binding_even_after_recalibration() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    struct Grant {
        epoch: AtomicUsize,
        reads: AtomicUsize,
        files: Inventory,
    }
    impl WorkspaceFiles for Grant {
        fn trusted_epoch(&self) -> Option<u64> {
            let epoch = self.epoch.load(Relaxed);
            (epoch != 0).then_some(epoch as u64)
        }
        fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            self.files.visit(c, f)
        }
        fn read(&self, u: &str) -> Result<Arc<str>> {
            self.reads.fetch_add(1, Relaxed);
            self.files.read(u)
        }
    }
    let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 1 << 20).unwrap();
    let session = rt.session("a").unwrap();
    let grant = Arc::new(Grant {
        epoch: 1.into(),
        reads: 0.into(),
        files: inventory(),
    });
    let bind = || {
        rust.bind_with_files(session.clone(), grant.clone(), 65536)
            .unwrap()
    };
    let (p, h) = bind();
    let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"epoch","sessionId":"a","revision":h.revision(),"operation":"definition","document":{"uri":MAIN,"version":1},"position":{"line":2,"character":14}})).unwrap();
    let c = Cancellation::default();
    assert_eq!(collect(&p, &h, &q, &c).direct(&q).unwrap().uri, MODEL);
    let reads = grant.reads.load(Relaxed);
    for epoch in [0, 2] {
        grant.epoch.store(epoch, Relaxed);
        let stale = collect(&p, &h, &q, &c);
        assert_eq!(stale.status, Status::Stale);
        assert!(stale.items.is_empty() && !stale.complete);
        assert_eq!(grant.reads.load(Relaxed), reads);
    }
    let (fresh, new_handle) = bind();
    assert_eq!(new_handle.revision(), q.revision);
    assert_eq!(
        collect(&fresh, &new_handle, &q, &c).direct(&q).unwrap().uri,
        MODEL
    );
}

#[cfg(feature = "sqlite")]
#[test]
fn prepared_scope_excludes_unrelated_siblings() {
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    };
    #[derive(Default)]
    struct Trace {
        digests: usize,
        calls: usize,
        entries: usize,
        bytes: usize,
        reads: Vec<String>,
    }
    struct Host {
        epoch: AtomicUsize,
        inventory: Inventory,
        trace: Mutex<Trace>,
    }
    impl WorkspaceFiles for Host {
        fn confirmed_digest(&self, u: &str) -> Result<Option<[u8; 32]>> {
            self.trace.lock().unwrap().digests += 1;
            if self.epoch.load(SeqCst) == 3 && u.ends_with("noise7.rs") {
                return Ok(None);
            }
            Ok(Some(digest(self.inventory.0[u].as_bytes())?))
        }
        fn trusted_epoch(&self) -> Option<u64> {
            let n = self.epoch.load(SeqCst);
            (n != 0).then_some(n as u64)
        }
        fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            self.trace.lock().unwrap().calls += 1;
            self.inventory.visit(c, &mut |u| {
                self.trace.lock().unwrap().entries += 1;
                f(u)
            })
        }
        fn read(&self, u: &str) -> Result<Arc<str>> {
            let body = self.inventory.read(u)?;
            let mut t = self.trace.lock().unwrap();
            t.bytes += body.len();
            t.reads.push(u.into());
            Ok(body)
        }
    }

    // Windows 10+ CNG pseudo-handle BCRYPT_SHA256_ALG_HANDLE. No provider
    // initialization, subprocess, extra Cargo dependency or source buffering.
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptHash(
            algorithm: *mut std::ffi::c_void,
            secret: *const u8,
            secret_len: u32,
            input: *const u8,
            input_len: u32,
            output: *mut u8,
            output_len: u32,
        ) -> i32;
    }
    fn digest(input: &[u8]) -> Result<[u8; 32]> {
        let mut out = [0; 32];
        let len = input.len().try_into().map_err(|_| Error::BudgetExceeded)?;
        // SAFETY: the documented pseudo-handle (0x41) has no lifetime to manage.
        // The slices live for this synchronous call and the output is disjoint.
        let status = unsafe {
            BCryptHash(
                0x41usize as *mut _,
                std::ptr::null(),
                0,
                input.as_ptr(),
                len,
                out.as_mut_ptr(),
                32,
            )
        };
        if status < 0 {
            return Err(Error::Unavailable);
        }
        Ok(out)
    }

    let dir = std::env::temp_dir().join(format!("rust-ready-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut all = inventory();
    let lib = format!("{ROOT}api/src/lib.rs");
    let mut decl = String::new();
    for i in 0..8 {
        decl.push_str(&format!("pub mod noise{i};\n"));
        all.0.insert(
            format!("{ROOT}api/src/noise{i}.rs"),
            "pub struct Render;".into(),
        );
    }
    decl.push_str(&all.0[&lib]);
    // The owner and both consumers live in separate terminal modules. Neither
    // use nor impl spells the queried Render name, even as an import.
    decl.push_str("\npub mod bridge; pub mod user; pub mod worker;\n");
    let bridge = format!("{ROOT}api/src/bridge.rs");
    all.0
        .insert(bridge.clone(), "pub use super::Render as Pigment;".into());
    let user = format!("{ROOT}api/src/user.rs");
    let worker = format!("{ROOT}api/src/worker.rs");
    all.0.insert(
        user.clone(),
        "pub fn check<T: super::bridge::Pigment>() {}".into(),
    );
    all.0.insert(
        worker.clone(),
        "pub struct C; impl super::bridge::Pigment for C { fn draw(&self) {} }".into(),
    );
    all.0.insert(lib.clone(), decl.into());
    let host = Arc::new(Host {
        epoch: 1.into(),
        inventory: all,
        trace: Mutex::default(),
    });
    let c = Cancellation::default();
    let mut failures = Vec::new();
    for pass in ["seed", "reopen"] {
        let budget = Arc::new(Budget::new(100_000_000));
        let rt = Runtime::open_managed("w", ROOT, budget.clone(), &dir, 3 << 30).unwrap();
        let rust = SharedRust::install(&rt, ROOT, "demo", 2_000_000).unwrap();
        let session = rt.session("a").unwrap();
        let uris: Vec<_> = host
            .inventory
            .0
            .keys()
            .filter(|u| u.ends_with(".rs"))
            .map(String::as_str)
            .collect();
        let batch: Vec<_> = uris
            .iter()
            .map(|&u| Change::Saved {
                uri: u.into(),
                text: Arc::from(host.inventory.0[u].as_ref()),
            })
            .collect();
        rt.apply(&batch).unwrap();
        drop(batch);
        let views = uris
            .iter()
            .map(|&u| session.view(rust.analysis(), u).unwrap())
            .collect::<Vec<_>>();
        drop(session.facts_batch(&views, &c).unwrap());
        drop(views);
        rt.release_saved(&session, session.revision(), &uris, &c)
            .unwrap();
        println!(
            "calibration {pass} rows={} parses={}",
            uris.len(),
            rust.parses()
        );
        let bind = |s| rust.bind_with_files(s, host.clone(), 2_000_000).unwrap();
        let (p, h) = bind(session.clone());
        assert!(p.prepare_candidates(&h, "a", &c).unwrap());
        let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"alias","sessionId":"a","revision":h.revision(),"operation":"definition","document":{"uri":MAIN,"version":1},"position":{"line":2,"character":14}})).unwrap();
        for round in 0..2 {
            *host.trace.lock().unwrap() = Trace::default();
            let before = rust.parses();
            let hits = rt.cache_stats().unwrap().hits;
            let start = std::time::Instant::now();
            let r = collect(&p, &h, &q, &c);
            let t = std::mem::take(&mut *host.trace.lock().unwrap());
            let d = r.direct(&q).expect("reexport must stay direct");
            assert_eq!(d.uri, MODEL);
            assert_eq!(d.range.start.line, 0);
            let noise = t.reads.iter().filter(|u| u.contains("/noise")).count();
            println!(
                "provider {pass} {round} entries={} enumerations={} reads={} bytes={} unrelated={} sqlite_hits={} parses={} lease_peak={} us={} status={:?}",
                t.entries,
                t.calls,
                t.reads.len(),
                t.bytes,
                noise,
                rt.cache_stats().unwrap().hits - hits,
                rust.parses() - before,
                budget.peak(),
                start.elapsed().as_micros(),
                r.status
            );
            if t.calls != 0 || noise != 0 || rust.parses() != before {
                failures.push((pass, round));
            }
        }
        let b = rt.session("b").unwrap();
        rt.apply(&[Change::Edit {
            session: "b".into(),
            document: Document {
                uri: MODEL.into(),
                version: 2,
            },
            text: "\npub trait Render {}".into(),
        }])
        .unwrap();
        let (pb, hb) = bind(b.clone());
        pb.prepare_candidates(&hb, "b", &c).unwrap();
        let mut qb = q.clone();
        qb.session_id = "b".into();
        qb.revision = hb.revision();
        assert_eq!(
            collect(&pb, &hb, &qb, &c)
                .direct(&qb)
                .unwrap()
                .range
                .start
                .line,
            1
        );
        assert_eq!(
            collect(&p, &h, &q, &c).direct(&q).unwrap().range.start.line,
            0
        );
        let mut refs = q.clone();
        refs.operation = Operation::References;
        refs.include_declaration = Some(false);
        refs.limit = Some(200);
        for operation in [Operation::References, Operation::Implementation] {
            let mut page = refs.clone();
            page.operation = operation;
            page.limit = Some(1);
            let (oracle, oh) = bind(session.clone());
            let mut rows = 0;
            loop {
                let expected = collect(&oracle, &oh, &page, &c);
                *host.trace.lock().unwrap() = Trace::default();
                let got = collect(&p, &h, &page, &c);
                let trace = std::mem::take(&mut *host.trace.lock().unwrap());
                assert_eq!(
                    serde_json::to_value(&got).unwrap(),
                    serde_json::to_value(expected).unwrap()
                );
                let noise = trace
                    .reads
                    .iter()
                    .filter(|uri| uri.contains("/noise"))
                    .count();
                println!(
                    "relation {pass} {:?} reads={} unrelated={noise} entries={}",
                    page.operation,
                    trace.reads.len(),
                    trace.entries
                );
                assert_eq!((noise, trace.entries), (0, 0));
                rows += got.items.len();
                page.cursor = got.next_cursor;
                if page.cursor.is_none() {
                    break;
                }
            }
            assert_eq!(
                rows,
                if page.operation == Operation::Implementation {
                    3
                } else {
                    8
                }
            );
        }
        let answer = collect(&p, &h, &refs, &c);
        println!(
            "reference control {pass} {:?} {:?}",
            answer.status,
            answer
                .items
                .iter()
                .map(|v| (&v.uri, v.range.start.line))
                .collect::<Vec<_>>()
        );
        assert!(answer.complete);
        assert_eq!(
            answer
                .items
                .iter()
                .map(|it| (it.uri.as_str(), it.range.start.line))
                .collect::<Vec<_>>(),
            [
                (bridge.as_str(), 0),
                (lib.as_str(), 9),
                (user.as_str(), 0),
                (worker.as_str(), 0),
                (MAIN, 0),
                (MAIN, 2),
                (MAIN, 3),
                (MAIN, 5)
            ]
        );
        println!(
            "references {pass} status={:?} complete={} rows={}",
            answer.status,
            answer.complete,
            answer.items.len()
        );
        // The unprepared provider is the full semantic oracle. A re-export
        // can change the selected terminal without changing the spelling at the use.
        let control = rt.session("control").unwrap();
        for (n, statement) in [
            "pub use noise7::Render;",
            "pub use noise6::*;",
            "pub use model::Render; pub use noise7::Render;",
            "pub use model::Render; #[cfg(feature=\"other\")] pub use noise7::Render;",
            "mod absent; pub use model::Render;",
        ]
        .iter()
        .enumerate()
        {
            let original = &host.inventory.0[&lib];
            let source = original.replace("pub use model::Render;", statement);
            assert_ne!(source, original.as_ref());
            rt.apply(&[Change::Edit {
                session: "control".into(),
                document: Document {
                    uri: lib.clone(),
                    version: n as i64 + 2,
                },
                text: source.into(),
            }])
            .unwrap();
            let (oracle, oh) = bind(control.clone());
            let mut ask = q.clone();
            ask.session_id = "control".into();
            ask.revision = oh.revision();
            let expected = collect(&oracle, &oh, &ask, &c);
            let (candidate, ch) = bind(control.clone());
            let prepared = candidate.prepare_candidates(&ch, "control", &c).unwrap();
            if n == 4 {
                assert!(!prepared);
            } else {
                assert!(prepared);
            }
            for operation in [Operation::Implementation, Operation::References] {
                let mut request = ask.clone();
                request.operation = operation;
                request.include_declaration = Some(true);
                assert_eq!(
                    serde_json::to_value(collect(&candidate, &ch, &request, &c)).unwrap(),
                    serde_json::to_value(collect(&oracle, &oh, &request, &c)).unwrap(),
                    "{statement}"
                );
            }
            let got = collect(&candidate, &ch, &ask, &c);
            assert_eq!(
                serde_json::to_value(&got).unwrap(),
                serde_json::to_value(&expected).unwrap(),
                "{statement}"
            );
            if n == 0 {
                assert!(got.direct(&ask).unwrap().uri.ends_with("noise7.rs"));
            }
            if n >= 2 {
                assert!(got.direct(&ask).is_none());
            }
        }
        // Compare the full solver with the candidate path across revisions.
        let edits = rt.session("edits").unwrap();
        let (base, bh) = bind(edits.clone());
        let mut ask = q.clone();
        ask.session_id = "edits".into();
        ask.revision = bh.revision();
        assert_eq!(
            collect(&base, &bh, &ask, &c).direct(&ask).unwrap().uri,
            MODEL
        );
        let witness = bh
            .host
            .prepare_candidates("edits", rust.analysis(), &c)
            .unwrap()
            .unwrap();
        // Even the same session cannot rebind without a revision advance.
        assert!(!base.rebind_candidates(&bh, "edits", &witness, &c).unwrap());
        assert_eq!(
            collect(&base, &bh, &ask, &c).direct(&ask).unwrap().uri,
            MODEL
        );
        let mut previous = (base, bh);
        let child = format!("{ROOT}api/src/added.rs");
        let manifest = format!("{ROOT}app/Cargo.toml");
        let cargo = &host.inventory.0[&manifest];
        let missing = cargo.replace("../api", "../zzz");
        assert_ne!(&missing, cargo.as_ref());
        assert_eq!(missing.len(), cargo.len());
        for (i, statement) in [
            "mod added; pub use added::Render;",
            "mod added; pub use added::Render;",
            "pub use noise7::Render;",
            "mod added; pub use model::Render; #[cfg(feature=\"other\")] pub use added::Render;",
            "pub use model::Render;",
            "pub use model::Render;",
        ]
        .into_iter()
        .enumerate()
        {
            let edit = |uri: &str, body: &str| Change::Edit {
                session: "edits".into(),
                document: Document {
                    uri: uri.into(),
                    version: i as i64 + 2,
                },
                text: Arc::from(body),
            };
            let source = host.inventory.0[&lib].replace("pub use model::Render;", statement);
            let mut delta = vec![edit(&lib, &source)];
            match i {
                0 => delta.push(edit(&child, "pub trait Render {}")),
                1 => delta.push(edit(&child, "\npub trait Render {}")),
                4 => delta.push(edit(&manifest, &missing)),
                5 => delta.push(edit(&manifest, cargo)),
                _ => {}
            }
            rt.apply(&delta).unwrap();
            let stale = collect(&previous.0, &previous.1, &ask, &c);
            assert_eq!(stale.status, Status::Stale);
            assert!(!stale.complete && stale.items.is_empty());
            let (oracle, oh) = bind(edits.clone());
            ask.revision = oh.revision();
            let expected = collect(&oracle, &oh, &ask, &c);
            let (candidate, ch) = bind(edits.clone());
            *host.trace.lock().unwrap() = Trace::default();
            let stop = Cancellation::default();
            stop.cancel();
            assert!(matches!(
                candidate.rebind_candidates(&ch, "edits", &witness, &stop),
                Err(Error::Cancelled)
            ));
            assert!(matches!(
                hb.host.rebind_candidates("b", &witness, &c),
                Err(Error::Denied)
            ));
            let ready = candidate
                .rebind_candidates(&ch, "edits", &witness, &c)
                .unwrap();
            let got = collect(&candidate, &ch, &ask, &c);
            let t = std::mem::take(&mut *host.trace.lock().unwrap());
            println!(
                "transition {pass} {i} ready={ready} entries={} reads={} bytes={} status={:?}",
                t.entries,
                t.reads.len(),
                t.bytes,
                got.status
            );
            assert_eq!(
                serde_json::to_value(&got).unwrap(),
                serde_json::to_value(&expected).unwrap()
            );
            match i {
                0 | 1 => {
                    let d = got.direct(&ask).unwrap();
                    assert_eq!(d.uri, child);
                    assert_eq!(d.range.start.line, i as u32);
                }
                2 => assert!(got.direct(&ask).unwrap().uri.ends_with("noise7.rs")),
                3 | 4 => assert!(got.direct(&ask).is_none()),
                _ => assert_eq!(got.direct(&ask).unwrap().uri, MODEL),
            }
            assert_eq!(collect(&p, &h, &q, &c).direct(&q).unwrap().uri, MODEL);
            assert!(ready);
            assert_eq!(
                t.digests, 0,
                "unchanged saved coverage must not be recalibrated"
            );
            previous = (candidate, ch);
        }
        host.epoch.store(0, SeqCst);
        *host.trace.lock().unwrap() = Trace::default();
        for epoch in [0, 2] {
            host.epoch.store(epoch, SeqCst);
            for r in [collect(&p, &h, &q, &c), collect(&pb, &hb, &qb, &c)] {
                assert_eq!(r.status, Status::Stale);
                assert!(r.items.is_empty() && !r.complete);
            }
        }
        assert!(host.trace.lock().unwrap().reads.is_empty());
        let (fresh, new_h) = bind(session.clone());
        assert_eq!(
            collect(&fresh, &new_h, &q, &c).direct(&q).unwrap().uri,
            MODEL
        );
        if pass == "reopen" {
            host.epoch.store(3, SeqCst);
            let (missing, mh) = bind(session.clone());
            missing.prepare_candidates(&mh, "a", &c).unwrap();
            *host.trace.lock().unwrap() = Trace::default();
            let cancel = Cancellation::default();
            cancel.cancel();
            assert_eq!(
                collect(&missing, &mh, &q, &cancel).status,
                Status::Cancelled
            );
            assert!(host.trace.lock().unwrap().reads.is_empty());
            assert_eq!(
                collect(&missing, &mh, &q, &c).direct(&q).unwrap().uri,
                MODEL
            );
            assert!(
                host.trace
                    .lock()
                    .unwrap()
                    .reads
                    .iter()
                    .any(|u| u.ends_with("noise7.rs"))
            );
            rt.revoke();
            let r = collect(&missing, &mh, &q, &c);
            assert!(!r.complete && r.items.is_empty());
        }
        println!("fences {pass} ok");
    }
    std::fs::remove_dir_all(dir).unwrap();
    assert!(
        failures.is_empty(),
        "preindexed and epoch-bound full path cannot claim Ready: {failures:?}"
    );
}

#[cfg(all(windows, feature = "sqlite"))]
#[path = "support/symbol_projection.rs"]
mod symbol_projection;
