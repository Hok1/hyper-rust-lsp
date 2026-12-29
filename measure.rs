#[test]
fn public_snapshot() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn K32GetProcessMemoryInfo(h: isize, p: *mut u64, n: u32) -> i32;
    }
    fn ws() -> (u64, u64) {
        let mut v = [0u64; 12];
        unsafe {
            assert_ne!(K32GetProcessMemoryInfo(-1, v.as_mut_ptr(), 96), 0);
        }
        (v[1], v[10])
    }
    use hyper_lsp_core::editor::{Action, Editor, Entry};
    use hyper_rust_lsp::core::TrustedLibraryTarget;
    use std::{
        sync::atomic::{AtomicUsize, Ordering::Relaxed},
        time::Instant,
    };

    fn private_ws() -> usize {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn K32QueryWorkingSet(h: isize, p: *mut usize, n: u32) -> i32;
        }
        let mut buf = vec![0usize; 65536];
        assert_ne!(
            unsafe { K32QueryWorkingSet(-1, buf.as_mut_ptr(), (buf.len() * 8) as u32) },
            0
        );
        buf[1..=buf[0]]
            .iter()
            .filter(|&&v| v & (1 << 8) == 0)
            .count()
            * 4096
    }
    struct Files(
        BTreeMap<String, [u8; 32]>,
        AtomicUsize,
        AtomicUsize,
        AtomicUsize,
        AtomicUsize,
        AtomicUsize,
    );
    impl WorkspaceFiles for Files {
        fn confirmed_digest(&self, u: &str) -> Result<Option<[u8; 32]>> {
            self.0.get(u).copied().map(Some).ok_or(Error::Denied)
        }
        fn authorized_digest(&self, u: &str, epoch: u64) -> Result<Option<[u8; 32]>> {
            if self.trusted_epoch() != Some(epoch) {
                return Err(Error::Stale);
            }
            self.5.fetch_add(1, Relaxed);
            self.confirmed_digest(u)
        }
        fn trusted_epoch(&self) -> Option<u64> {
            let e = self.4.load(Relaxed);
            (e > 0).then_some(e as u64)
        }
        fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            for u in self.0.keys() {
                if c.cancelled() {
                    return Err(Error::Cancelled);
                }
                self.2.fetch_add(1, Relaxed);
                f(u)?
            }
            Ok(())
        }
        fn read(&self, u: &str) -> Result<Arc<str>> {
            self.1.fetch_add(1, Relaxed);
            if !self.0.contains_key(u) {
                return Err(Error::Denied);
            }
            let path = u.strip_prefix(ROOT).ok_or(Error::Denied)?;
            let t: Arc<str> = std::fs::read_to_string(format!("public/desktop/src-tauri/{path}"))
                .unwrap()
                .into();
            self.3.fetch_add(t.len(), Relaxed);
            Ok(t)
        }
    }

    use std::{
        fs::File,
        io::{BufRead, BufReader, BufWriter, Write},
        time::Duration,
    };
    let terms = [
        ("", 100),
        ("a", 150),
        ("A", 100),
        ("save", 100),
        ("session", 150),
        ("owner", 100),
    ];
    let cache = std::env::current_dir().unwrap().join("target/symbol-db");
    let uri = format!("{ROOT}src/turn_changes.rs");
    let mode = std::env::var("MODE").unwrap();
    let start = Instant::now();
    let mut map = BTreeMap::new();
    for path in std::fs::read_to_string("snapshot.txt").unwrap().lines() {
        let body = std::fs::read(format!("public/desktop/src-tauri/{path}")).unwrap();
        map.insert(format!("{ROOT}{path}"), digest(&body).unwrap());
    }
    assert_eq!(map.len(), 245);
    println!("calibration {mode} elapsed={:?}", start.elapsed());
    let files = Arc::new(Files(map, 0.into(), 0.into(), 0.into(), 1.into(), 0.into()));
    {
        let mut load = Duration::ZERO;
        let opened = Instant::now();
        let budget = Arc::new(Budget::new(100_000_000));
        let rt = if mode == "memory" {
            Runtime::new("w", ROOT, budget.clone())
        } else {
            Runtime::open_managed("w", ROOT, budget.clone(), &cache, 3 << 30)
        }
        .unwrap();
        let rust = SharedRust::install_with_targets(
            &rt,
            ROOT,
            "desktop_lib",
            2_000_000,
            &[TrustedLibraryTarget {
                source: "rustc".into(),
                package: "desktop".into(),
                library: "desktop_lib".into(),
                triple: "x86_64-pc-windows-msvc".into(),
                target_os: "windows".into(),
                windows: true,
                test: true,
                features: None,
            }],
        )
        .unwrap();
        let s = rt.session("a").unwrap();
        let c = Cancellation::default();
        if mode != "reopen" {
            let keys: Vec<&str> = files
                .0
                .keys()
                .filter(|u| u.ends_with(".rs"))
                .map(String::as_str)
                .collect();
            assert_eq!(keys.len(), 243);
            let begin = Instant::now();
            let mut kept = 0;
            for group in keys.chunks(16) {
                let t = Instant::now();
                let before = rt.cache_stats().unwrap();
                let mut bytes = 0;
                let batch = group
                    .iter()
                    .map(|&u| {
                        let path = u.strip_prefix(ROOT).unwrap();
                        let body: Arc<str> =
                            std::fs::read_to_string(format!("public/desktop/src-tauri/{path}"))
                                .unwrap()
                                .into();
                        bytes += body.len();
                        Change::Saved {
                            uri: u.into(),
                            text: body,
                        }
                    })
                    .collect::<Vec<_>>();
                let charge = budget.reserve(bytes).unwrap();
                rt.apply(&batch).unwrap();
                drop(batch);
                let revision = s.revision();
                let views = group
                    .iter()
                    .map(|&u| s.view(rust.analysis(), u).unwrap())
                    .collect::<Vec<_>>();
                let stamp = Instant::now();
                let facts = s.facts_batch_parallel(&views, &c, 4).unwrap();
                assert_eq!(facts.len(), group.len());
                load += stamp.elapsed();
                drop((facts, views));
                assert_eq!(rt.release_saved(&s, revision, group, &c).unwrap(), bytes);
                drop(charge);
                let stats = rt.cache_stats().unwrap();
                let hit = stats.hits - before.hits;
                let write = stats.writes - before.writes;
                assert_eq!(hit + write, group.len() as u64);
                kept += group.len();
                println!(
                    "batch {kept} {:.3} {:.3} {hit} {write} {} {} {} {:?}",
                    t.elapsed().as_secs_f64() * 1000.,
                    begin.elapsed().as_secs_f64() * 1000.,
                    rust.parses(),
                    budget.in_use(),
                    budget.peak(),
                    ws()
                );
            }
            "";
        }

        println!(
            "cost {mode} elapsed={:?} load={load:?} parses={} peak={} ws={:?} db={:?}",
            opened.elapsed(),
            rust.parses(),
            budget.peak(),
            ws(),
            rt.cache_stats().unwrap()
        );
        assert_eq!(rust.parses(), if mode == "reopen" { 0 } else { 243 });
        if mode=="seed" {return}
        let (p,h)=rust.bind_with_files(s.clone(),files.clone(),16_000_000).unwrap();
        let (full,fh)=rust.bind_with_files(s.clone(),files.clone(),16_000_000).unwrap();
        let start=Instant::now();
        assert!(p.prepare_candidates(&h,"a",&c).unwrap());
        println!("ready {:?} reads={} bytes={} entries={}",start.elapsed(),files.1.load(Relaxed),files.3.load(Relaxed),files.2.load(Relaxed));
        let doc=Document{uri:uri.clone(),version:1};
        let pos=|id:&str,line:usize,name:&str| {
            let code=std::fs::read_to_string(format!("public/desktop/src-tauri/src/{id}.rs")).unwrap();
            let text=code.lines().nth(line-1).unwrap();
            Position{line:(line-1) as u32,character:text[..text.find(name).unwrap()].encode_utf16().count() as u32}
        };
        let at=pos("turn_changes",990,"save(");
        let mut q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"probe","sessionId":"a","revision":h.revision(),"operation":"definition","document":doc,"position":at})).unwrap();
        for (i,op) in [Operation::Definition,Operation::References,Operation::Implementation,Operation::Implementation].into_iter().enumerate() {
            q.operation=op;if i>0{q.include_declaration=Some(false);}
            if i>=2 {
                let (id,line,name)=if i==2{("terminal_pty",119,"PtyEventSink")}else{("browser/native_glass",11,"NativeGlassBackend")};
                q.document.as_mut().unwrap().uri=format!("{ROOT}src/{id}.rs");
                q.position=Some(pos(id,line,name));
            }
            let mut oracle=None;
            for (provider,handle,label) in [(&full,&fh,"full"),(&p,&h,"prepared")] {
                let mut times=Vec::new();
                for round in 0..21 {
                    for x in [&files.1,&files.2,&files.3,&files.5] {x.store(0,Relaxed);}
                    let now=Instant::now();
                    let page=collect(provider,handle,&q,&c);
                    times.push(now.elapsed().as_micros());
                    let payload=serde_json::to_value(&page).unwrap();
                    if round==0 {
                        println!("result {i} {label} {:?} complete={} direct={} count={} reads={} bytes={} entries={} us={} lease={} private={}",page.status,page.complete,page.direct(&q).is_some(),page.items.len(),files.1.load(Relaxed),files.3.load(Relaxed),files.2.load(Relaxed),times[0],budget.peak(),private_ws());
                        if i==0{let dest=page.direct(&q).unwrap();assert!(dest.uri.ends_with("/session_recovery.rs"));assert_eq!(dest.range.start.line,40);}
                        if i==1{assert!(!page.complete);assert_eq!(page.items.len(),5);}
                    }
                    if label=="prepared" {assert_eq!(files.2.load(Relaxed),0);}
                    assert_eq!(oracle.get_or_insert_with(||payload.clone()),&payload);
                }
                times[1..].sort();
                println!("hot {i} {label} p95={} parses={}",times[19],rust.parses());
            }
        }
        let editor=Editor::new(&h,"a",&||1,Some(&p));
        let ask=|act|editor.run(editor.query("e",Some(doc.clone()),act,50),&c);
        let hover=ask(Action::Hover(at));
        assert!(matches!(hover.items.as_slice(),[Entry::Hover{source,signature,..}] if source.document.uri.ends_with("/session_recovery.rs") && source.range.start.line==40 && signature.contains("fn save(")));
        let sig=ask(Action::SignatureHelp(pos("turn_changes",990,"owner,")));
        assert!(matches!(sig.items.as_slice(),[Entry::SignatureHelp{active_parameter:Some(1),signatures,..}] if signatures[0].contains("owner: &SessionIdentity")));
        assert_eq!(rust.parses(),0);
        println!("verified hover signature");
    }
}
