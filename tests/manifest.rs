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

#[test]
fn public_snapshot() {
    use hyper_rust_lsp::core::TrustedLibraryTarget;
    use hyper_lsp_core::editor::{Action,Editor,Entry};
    let mut files = BTreeMap::new();
    let mut probes = vec![];
    let mut rs = 0;
    for path in std::fs::read_to_string("snapshot.txt").unwrap().lines() {
        let uri=format!("{ROOT}{path}");
        let mut code=std::fs::read_to_string(format!("public/desktop/src-tauri/{path}")).unwrap();
        if path.ends_with(".rs") {
            rs+=1;
            if path.starts_with("src/") {
                let parsed=syn::parse_file(&code).unwrap_or_else(|e|panic!("{path}: {e}"));
                for it in parsed.items {
                    let syn::Item::Struct(s)=it else {continue};
                    for f in s.fields {
                        if !f.attrs.iter().any(|a| matches!(&a.meta,syn::Meta::List(l) if l.path.is_ident("cfg") && l.tokens.to_string()=="windows")){continue}
                        let Some(id)=f.ident else {continue};
                        let start=id.span().start();
                        let loc=Position{line:(start.line-1) as u32,character:code.lines().nth(start.line-1).unwrap().chars().take(start.column).map(|c|c.len_utf16() as u32).sum()};
                        let row=format!("fn snapshot_probe_{}(x:&{}){{sink(x.{id});}}",probes.len(),s.ident);
                        code.push('\n');
                        let pos=Position{line:code.matches('\n').count() as u32,character:row.find("x.").unwrap() as u32+2};
                        code.push_str(&row);
                        probes.push((uri.clone(),id.to_string(),loc,pos));
                    }
                }
            }
        }
        files.insert(uri,Arc::<str>::from(code));
    }
    println!("inventory rs={rs} total={} probes={}",files.len(),probes.len());
    assert_eq!((rs,files.len()),(243,245));
    assert!(!probes.is_empty());
    let files=Arc::new(Inventory(files));
    for root_only in [false,true] {
        let full=true;
        let mut inputs=files.0.clone();
        if root_only { inputs.retain(|k,_|!k.contains("/vendor/")); }
        println!("root_only={root_only}");
        let files=Arc::new(Inventory(inputs));
        let budget=Arc::new(Budget::new(100_000_000));
        let path=std::env::current_dir().unwrap().join(format!("target/public-{root_only}"));
        let rt=Runtime::open_cached("w",ROOT,budget.clone(),&path,64_000_000).unwrap();
        let lib=if full{"desktop_lib"}else{"demo"};
        let rust=SharedRust::install_with_targets(&rt,ROOT,lib,2_000_000,&[TrustedLibraryTarget{
            source:"rustc".into(),package:if full{"desktop"}else{"demo"}.into(),library:lib.into(),
            triple:"x86_64-pc-windows-msvc".into(),target_os:"windows".into(),windows:true,test:true,features:None
        }]).unwrap();
        let session=rt.session("a").unwrap();
        let cancel=Cancellation::default();
        let mut tally=[0usize;5];
        for (u,name,loc,pos) in probes.iter().take(1) {
            let (uri,inputs)=if full {(u.clone(),files.clone())} else {
                let alt=format!("{ROOT}src/lib.rs");
                (alt.clone(),Arc::new(Inventory([(format!("{ROOT}Cargo.toml"),Arc::<str>::from("[package]\nname='demo'")),(alt,files.0[u].clone())].into())))
            };
            let (p,h)=rust.bind_with_files(session.clone(),inputs,16_000_000).unwrap();
            let doc=Document{uri:uri.clone(),version:1};
            let mut q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"a","sessionId":"a","revision":h.revision(),"operation":"definition","document":doc,"position":pos})).unwrap();
            let d=collect(&p,&h,&q,&cancel);
            let correct=|i:&Item|i.uri==uri && i.name==*name && i.range.start==*loc;
            println!("result {:?}", d);let direct=d.direct(&q).is_some_and(correct);
            assert!(d.direct(&q).is_none()||direct);
            q.operation=Operation::References;q.include_declaration=Some(false);
            let refs=collect(&p,&h,&q,&cancel);
            let editor=Editor::new(&h,"a",&||1,Some(&p));
            let hover=editor.run(editor.query("h",Some(doc.clone()),Action::Hover(*pos),10),&cancel);
            let dot=editor.run(editor.query("c",Some(doc),Action::Completion{position:*pos,trigger:Some('.')},100),&cancel);
            let result=[d.items.iter().any(correct),direct,refs.items.iter().any(|i|i.uri==uri&&i.range.start==*pos),hover.items.iter().any(|i|matches!(i,Entry::Hover{source,..} if source.document.uri==uri && source.range.start==*loc)),dot.items.iter().any(|i|matches!(i,Entry::Completion{label,..} if label==name))];
            println!("field full={full} {u} {name} {:?} {:?} {result:?}",d.status,refs.status);
            for (i,v) in result.iter().enumerate(){tally[i]+=usize::from(*v);}
        }
        println!("snapshot full={full} tally={tally:?} parses={} peak={}",rust.parses(),budget.peak());
    }
}

