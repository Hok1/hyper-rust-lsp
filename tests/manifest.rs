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
fn public_snapshot(){
 use hyper_lsp_core::editor::{Editor,Action,Entry};
 use hyper_rust_lsp::core::TrustedLibraryTarget;
 use std::{time::Instant,sync::atomic::{AtomicUsize,Ordering::Relaxed}};
 struct Files(Inventory,AtomicUsize);
 impl WorkspaceFiles for Files {
    fn visit(&self,c:&Cancellation,f:&mut dyn FnMut(&str)->Result<()>)->Result<()> {self.0.visit(c,f)}
    fn read(&self,u:&str)->Result<Arc<str>> {self.1.fetch_add(1,Relaxed);self.0.read(u)}
 }
 let mut map=BTreeMap::new();
 for path in std::fs::read_to_string("snapshot.txt").unwrap().lines(){
   map.insert(format!("{ROOT}{path}"),Arc::<str>::from(std::fs::read_to_string(format!("public/desktop/src-tauri/{path}")).unwrap()));
 }
 assert_eq!(map.len(),245);
 let uri=format!("{ROOT}src/turn_changes.rs");
 let target=format!("{ROOT}src/session_layout.rs");
 let src=map[&uri].clone();
 let files=Arc::new(Files(Inventory(map),AtomicUsize::new(0)));
 for (name,line,to) in [("session_id",949,30),("project",1005,29)] {
 let row=src.lines().nth(line-1).unwrap();
 let col=row.find(&format!("owner.{name}")).unwrap()+6;
 let at=row.as_ptr() as usize-src.as_ptr() as usize+col;
 let pos=Position{line:line as u32-1,character:row[..col].encode_utf16().count() as u32};
 let mut dot=src.to_string();dot.replace_range(at..at+name.len(),"");
 let path=std::env::current_dir().unwrap().join(format!("target/cache-{name}"));
 for mode in ["mem","disk","reopen"]{
 let budget=Arc::new(Budget::new(100_000_000));
 let rt=if mode=="mem"{Runtime::new("w",ROOT,budget.clone())}else{Runtime::open_cached("w",ROOT,budget.clone(),&path,64_000_000)}.unwrap();
 let rust=SharedRust::install_with_targets(&rt,ROOT,"desktop_lib",2_000_000,&[TrustedLibraryTarget{
 source:"rustc".into(),package:"desktop".into(),library:"desktop_lib".into(),triple:"x86_64-pc-windows-msvc".into(),target_os:"windows".into(),windows:true,test:true,features:None}]).unwrap();
 let s=rt.session("a").unwrap();
 let c=Cancellation::default();
 for (phase,version,code,repeat) in [("dot",2,dot.as_str(),10),("def",3,src.as_ref(),10),("edit",4,dot.as_str(),1)]{
 let doc=Document{uri:uri.clone(),version};
 let changed=format!("{code}\n// changed\n");
 rt.apply(&[Change::Edit{session:"a".into(),document:doc.clone(),text:if phase=="edit"{changed.as_str()}else{code}.into()}]).unwrap();
 let (p,h)=rust.bind_with_files(s.clone(),files.clone(),16_000_000).unwrap();
 let editor=Editor::new(&h,"a",&||1,Some(&p));
 for n in 0..if mode=="reopen"{1}else{repeat}{
 let stats=||rt.cache_stats().unwrap_or_default();
 let b=stats();let parses=rust.parses();files.1.store(0,Relaxed);
 let t=Instant::now();
 let (status,hit,reason)=if phase=="def"{
 let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"a","sessionId":"a","revision":h.revision(),"operation":"definition","document":doc,"position":pos})).unwrap();
 let ans=collect(&p,&h,&q,&c);
 let ok=ans.direct(&q).is_some_and(|d|d.name==name && d.uri==target && d.range.start.line+1==to);
 (ans.status,ok,ans.reason)
 }else{
 let ans=editor.run(editor.query("dot",Some(doc.clone()),Action::Completion{position:pos,trigger:Some('.')},100),&c);
 let ok=ans.items.iter().any(|x|matches!(x,Entry::Completion{label,replace,..} if label==name && replace.insert==name && replace.range.start==pos && replace.range.end==pos));
 (ans.status,ok,ans.reason)
 };
 let ms=t.elapsed().as_secs_f64()*1000.;
 let a=stats();
 println!("sample {name} {mode} {phase} {n} {ms:.2} {} {} {} {} {} {status:?} {hit} {reason:?}",rust.parses()-parses,a.hits-b.hits,a.writes-b.writes,files.1.load(Relaxed),budget.peak());
 }
 }
 }
 }
}
