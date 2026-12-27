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

#[test]
fn public_snapshot() {
    let seed=std::env::var_os("SEED").is_some();
    if seed {std::env::set_current_dir("..").unwrap();}
    use hyper_lsp_core::editor::{Action, Editor, Entry, Scope, apply_edits};
    use hyper_rust_lsp::core::TrustedLibraryTarget;
    use std::time::Instant;
    fn measure<T>(key: &str, r: &SharedRust, b: &Budget, mut f: impl FnMut() -> T) -> T {
        let v = f();
        let n = r.parses();
        let mut times = vec![];
        for _ in 0..20 {
            let t = Instant::now();
            std::hint::black_box(f());
            times.push(t.elapsed().as_micros());
        }
        times.sort();
        println!(
            "metric {key} p95us={} parses20={} leasePeak={} us={times:?}",
            times[18],
            r.parses() - n,
            b.peak()
        );
        v
    }
    for (path, lib, package) in [
        ("public/desktop/src-tauri", "desktop_lib", "desktop"),
        ("core-src", "hyper_lsp_core", "hyper-lsp-core"),
    ] {
        let aaw = package == "desktop";
        let mut files = BTreeMap::new();
        for rel in std::fs::read_to_string(if aaw { "snapshot.txt" } else { "cores.txt" })
            .unwrap()
            .lines()
        {
            files.insert(
                format!("{ROOT}{rel}"),
                Arc::<str>::from(std::fs::read_to_string(format!("{path}/{rel}")).unwrap()),
            );
        }
        if aaw {
            assert_eq!(files.len(), 245)
        }
        let files = Arc::new(Inventory(files));
        let uri = format!("{ROOT}src/{}.rs", if aaw { "turn_changes" } else { "lib" });
        let src = &files.0[&uri];
        let at = |line: u32, needle: &str| {
            let row = src.lines().nth(line as usize - 1).unwrap();
            let byte = row.find(needle).unwrap();
            Position {
                line: line - 1,
                character: row[..byte].encode_utf16().count() as u32,
            }
        };
        let cache = std::env::current_dir()
            .unwrap()
            .join(format!("target/reopen-{package}"));
        for pass in ["memory", "persist", "reopen", "edit"] {
            if pass=="edit" && !aaw {continue;}
            let files = if pass=="edit" {
                let mut updated=files.0.clone();
                let key=format!("{ROOT}src/session_recovery.rs");
                let before=&updated[&key];
                let after=before.replacen("let key = Sha256::digest", "let key =\nSha256::digest",1);
                assert_eq!(before.len(),after.len());
                assert_ne!(before.as_ref(),after.as_str());
                updated.insert(key,after.into());
                Arc::new(Inventory(updated))
            }else{files.clone()};
            if seed && pass!="persist"{continue}
            let budget = Arc::new(Budget::new(100_000_000));
            let rt = if pass == "memory" {
                Runtime::new("w", ROOT, budget.clone())
            } else {
                Runtime::open_cached("w", ROOT, budget.clone(), &cache, 64_000_000)
            }
            .unwrap();
            let rust = SharedRust::install_with_targets(
                &rt,
                ROOT,
                lib,
                2_000_000,
                &[TrustedLibraryTarget {
                    source: "rustc".into(),
                    package: package.into(),
                    library: lib.into(),
                    triple: "x86_64-pc-windows-msvc".into(),
                    target_os: "windows".into(),
                    windows: true,
                    test: true,
                    features: None,
                }],
            )
            .unwrap();
            assert_eq!(rust.analysis().version, if seed {23}else{24});
            let session = rt.session("a").unwrap();
            let bind = || {
                rust.bind_with_files(session.clone(), files.clone(), 16_000_000)
                    .unwrap()
            };
            let (p, h) = bind();
            let c = Cancellation::default();
            let doc = Document {
                uri: uri.clone(),
                version: 1,
            };
            let pos = if aaw {
                at(990, "save(")
            } else {
                at(131, "LanguageProvider")
            };
            let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"probe","sessionId":"a","revision":h.revision(),"operation":"definition","document":doc,"position":pos})).unwrap();
            let mut ops = vec![Operation::Definition, Operation::References];
            if !aaw {
                ops.push(Operation::Implementation)
            }
            for op in ops {
                let mut ask = q.clone();
                if op != Operation::Definition {
                    ask.include_declaration = Some(false);
                }
                let key = format!("{package}_{op:?}");
                ask.operation = op;
                let fetch = || collect(&p, &h, &ask, &c);
                let page = if pass == "memory" {
                    measure(&key, &rust, &budget, fetch)
                } else {
                    fetch()
                };
                if aaw && op==Operation::Definition {
                    assert_eq!(page.items.len(),1);
                    assert_eq!(page.items[0].uri,format!("{ROOT}src/session_recovery.rs"));
                    assert_eq!(page.items[0].range.start,Position{line:if pass=="edit"{41}else{40},character:7});
                    assert_eq!(page.direct(&ask).is_some(),!seed);
                }
                if aaw && op==Operation::References {assert_eq!(page.status,Status::Partial);assert_eq!(page.items.len(),5);}
                let hits: Vec<_> = page
                    .items
                    .iter()
                    .take(12)
                    .map(|i| format!("{}:{}:{:?}", i.uri, i.range.start.line + 1, i.confidence))
                    .collect();
                println!(
                    "h1 {key} {pass} {:?} {:?} direct={} complete={} rows={} {hits:?}",
                    page.status,
                    page.reason,
                    page.direct(&ask).is_some(),
                    page.complete,
                    page.items.len()
                );
            }
            if pass != "memory" {
                let st = rt.cache_stats().unwrap();
                println!("fact version {} seed={seed}",rust.analysis().version);
                assert_eq!(rust.analysis().version,if seed {23}else{24});
                if pass=="reopen"{assert_eq!(rust.parses(),0);}
                else if pass=="edit"{assert_eq!(rust.parses(),1);}else if aaw{assert_eq!(rust.parses(),223);}
                println!(
                    "cache {package} {pass} parses={} hits={} writes={}",
                    rust.parses(),
                    st.hits,
                    st.writes
                );
                continue;
            }
            if !aaw {
                continue;
            }
            let e = Editor::new(&h, "a", &|| 1, Some(&p));
            let ask = |action| e.run(e.query("e", Some(doc.clone()), action, 50), &c);
            let mut prefix = pos;
            prefix.character += 2;
            for (key, act) in [
                (
                    "qualified",
                    Action::Completion {
                        position: prefix,
                        trigger: None,
                    },
                ),
                ("local_hover", Action::Hover(at(230, "lines("))),
                ("local_sig", Action::SignatureHelp(at(586, "path)?"))),
                ("cross_hover", Action::Hover(pos)),
                ("cross_sig", Action::SignatureHelp(at(990, "owner,"))),
                ("clean", Action::Diagnostics(Scope::File)),
            ] {
                let page = measure(key, &rust, &budget, || ask(act.clone()));
                if key=="cross_hover" {assert!(matches!(page.items.as_slice(),[Entry::Hover{source,signature,..}] if source.document.uri==format!("{ROOT}src/session_recovery.rs") && source.range.start==Position{line:if pass=="edit"{41}else{40},character:7} && signature.contains("fn save(")),"{:?}",page.items);}
                if key=="cross_sig" {assert!(matches!(page.items.as_slice(),[Entry::SignatureHelp{active_parameter:Some(1),signatures,..}] if signatures[0].contains("owner: &SessionIdentity")),"{:?}",page.items);}
                let summary = format!("{:?}", page.items);
                println!(
                    "editor {key} {:?} {:?} {}",
                    page.status,
                    page.reason,
                    summary.chars().take(400).collect::<String>()
                );
            }
            let fail = ask(Action::SignatureHelp(at(230, "let ")));
            assert!(fail.items.is_empty());
            let cancel = Cancellation::default();
            cancel.cancel();
            assert_eq!(collect(&p, &h, &q, &cancel).status, Status::Cancelled);
            let original = "let a = lines(before);";
            for (version, text) in [
                (2, src.replacen(original, "let a=lines(before);", 1)),
                (3, src.replacen(original, "let a = lines(before)", 1)),
            ] {
                assert_ne!(text, src.as_ref());
                let mut draft = doc.clone();
                draft.version = version;
                rt.apply(&[Change::Edit {
                    session: "a".into(),
                    document: draft.clone(),
                    text: text.clone().into(),
                }])
                .unwrap();
                assert_eq!(collect(&p, &h, &q, &c).status, Status::Stale);
                let (pp, hh) = bind();
                let ed = Editor::new(&hh, "a", &|| 1, Some(&pp));
                let run = |action| ed.run(ed.query("fix", Some(draft.clone()), action, 50), &c);
                if version == 2 {
                    let a = Action::Format {
                        selection: Some(Range {
                            start: Position {
                                line: 229,
                                character: 0,
                            },
                            end: Position {
                                line: 230,
                                character: 0,
                            },
                        }),
                        newline: "\n".into(),
                        style: "default".into(),
                    };
                    let out = measure("format", &rust, &budget, || run(a.clone()));
                    println!("format {:?} {:?}", out.status, out.reason);
                    if let [Entry::Format { edits, .. }] = out.items.as_slice() {
                        assert_eq!(apply_edits(&text, edits).unwrap(), src.as_ref());
                        println!("format exact");
                    }
                } else {
                    let out = measure("diagnostic", &rust, &budget, || {
                        run(Action::Diagnostics(Scope::File))
                    });
                    println!(
                        "diagnostic {:?} {:?} {:?}",
                        out.status,
                        out.reason,
                        out.items.first()
                    );
                    if let Some(Entry::Diagnostic { id, location, .. }) = out.items.first() {
                        let a = Action::CodeActions {
                            diagnostic_id: id.clone(),
                            range: location.range,
                        };
                        let fix = measure("quickfix", &rust, &budget, || run(a.clone()));
                        println!("fix {:?} {:?}", fix.status, fix.reason);
                        if let [Entry::CodeAction { edits, .. }] = fix.items.as_slice() {
                            assert_eq!(apply_edits(&text, edits).unwrap(), src.as_ref());
                            println!("quickfix exact");
                        }
                        assert!(
                            run(Action::CodeActions {
                                diagnostic_id: "wrong".into(),
                                range: location.range
                            })
                            .items
                            .is_empty()
                        );
                    }
                }
            }
            let new_uri = format!("{ROOT}src/q106_new.rs");
            rt.apply(&[Change::Edit {
                session: "a".into(),
                document: Document {
                    uri: new_uri.clone(),
                    version: 1,
                },
                text: "fn extra(){}".into(),
            }])
            .unwrap();
            let (_p2, h2) = bind();
            assert!(h2.list().contains(&new_uri));
            let peer = rt.session("b").unwrap();
            assert!(!peer.handle().list().contains(&new_uri));
            rt.revoke();
            assert!(collect(&p, &h, &q, &c).items.is_empty());
            println!("controls passed");
        }
    }
}

#[cfg(windows)]
#[test]
fn editor_reuses_manifest_facts_and_still_checks_access() {
    use hyper_lsp_core::editor::{Action, Editor, Entry, Scope};
    use std::sync::atomic::{AtomicBool,Ordering::Relaxed};
    struct Inputs(AtomicBool);
    impl WorkspaceFiles for Inputs {
        fn visit(&self,_:&Cancellation,f:&mut dyn FnMut(&str)->Result<()>)->Result<()>{
            f("file:///pair/Cargo.toml")?;
            f("file:///pair/src/lib.rs")
        }
        fn read(&self,uri:&str)->Result<Arc<str>>{
            match uri {
                "file:///pair/Cargo.toml"=>Ok("[package]\nname='pair'".into()),
                "file:///pair/src/lib.rs" if !self.0.load(Relaxed)=>Ok("fn add(a:i32,b:i32)->i32{a+b}\nfn f(){add(1,2);}".into()),
                _=>Err(Error::Denied),
            }
        }
    }
    let rt=Runtime::new("w",ROOT,Arc::new(Budget::new(8<<20))).unwrap();
    let rust=SharedRust::install(&rt,ROOT,"pair",1<<20).unwrap();
    let files=Arc::new(Inputs(false.into()));
    let (p,h)=rust.bind_with_files(rt.session("a").unwrap(),files.clone(),65536).unwrap();
    let editor=Editor::new(&h,"a",&||1,Some(&p));
    let doc=Document{uri:"file:///pair/src/lib.rs".into(),version:1};
    let run=|action| editor.run(editor.query("e",Some(doc.clone()),action,10),&Cancellation::default());
    let hover=Action::Hover(Position{line:1,character:7});
    for _ in 0..2 {
        let sig=run(Action::SignatureHelp(Position{line:1,character:13}));
        assert!(matches!(sig.items.as_slice(),[Entry::SignatureHelp{active_parameter:Some(1),..}]));
        assert!(matches!(run(hover.clone()).items.as_slice(),[Entry::Hover{source,..}] if source.range.start.line==0));
        assert_eq!(run(Action::Diagnostics(Scope::File)).status,Status::Partial);
        assert_eq!(rust.parses(),1);
        assert!(h.list().is_empty());
    }
    files.0.store(true,Relaxed);
    let denied=run(hover);
    assert!(!denied.complete && denied.items.is_empty());
    assert_eq!(rust.parses(),1);
}
