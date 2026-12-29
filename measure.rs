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
        if mode == "seed" {
            let (p, h) = rust
                .bind_with_files(s.clone(), files.clone(), 16_000_000)
                .unwrap();
            let start = Instant::now();
            let mut outs: Vec<_> = (0..terms.len())
                .map(|i| BufWriter::new(File::create(format!("target/oracle{i}")).unwrap()))
                .collect();
            let mut pages = [0; 6];
            let mut counts = [0; 6];
            let paths = p.symbol_oracle(
                &h,
                &c,
                |i, page| {
                    if pages[i] == 0 {
                        println!(
                            "oracle i={i} status={:?} complete={} reason={:?}",
                            page.status, page.complete, page.reason
                        );
                    }
                    pages[i] += 1;
                    counts[i] += page.items.len();
                    serde_json::to_writer(&mut outs[i], &page).unwrap();
                    writeln!(outs[i]).unwrap();
                },
                &terms,
            );
            println!(
                "oracle reachable={} pages={pages:?} counts={counts:?} time={:?} reads={} bytes={} peak={} ws={:?}",
                paths.len(),
                start.elapsed(),
                files.1.load(Relaxed),
                files.3.load(Relaxed),
                budget.peak(),
                ws()
            );
        }

        #[cfg(feature = "symbol-preview")]
        if mode == "reopen" {
            let (p, h) = rust
                .bind_with_files(s.clone(), files.clone(), 16_000_000)
                .unwrap();
            let reset = || {
                for x in [&files.1, &files.2, &files.3, &files.5] {
                    x.store(0, Relaxed)
                }
            };
            reset();
            let start = Instant::now();
            let catalog = p.symbol_catalog(&h, "a", &c).unwrap();
            println!(
                "catalog ready={} us={} reads={} bytes={} entries={} auth={} parses={} db={:?} ws={:?} lease={}",
                catalog.is_some(),
                start.elapsed().as_micros(),
                files.1.load(Relaxed),
                files.3.load(Relaxed),
                files.2.load(Relaxed),
                files.5.load(Relaxed),
                rust.parses(),
                rt.cache_stats().unwrap(),
                ws(),
                budget.peak()
            );
            let catalog = catalog.expect("mixed Cargo proof");
            for round in 0..21 {
                for (i, &(term, limit)) in terms.iter().enumerate() {
                    let mut source =
                        BufReader::new(File::open(format!("target/oracle{i}")).unwrap()).lines();
                    let mut pages = 0;
                    let mut count = 0;
                    let mut first = Duration::ZERO;
                    let mut tail = Duration::ZERO;
                    let mut cursor = Duration::ZERO;
                    let mut check = Duration::ZERO;
                    reset();
                    let before = rt.cache_stats().unwrap().hits;
                    let start = Instant::now();
                    let result = catalog
                        .stream(term, limit, &c, |items, partial| {
                            let t = Instant::now();
                            let elapsed = t.duration_since(start).saturating_sub(check);
                            if pages == 0 {
                                first = elapsed;
                            }
                            tail = elapsed.saturating_sub(cursor);
                            cursor = elapsed;
                            let oracle: Page =
                                serde_json::from_str(&source.next().unwrap().unwrap()).unwrap();
                            assert_eq!(
                                oracle.status,
                                if partial { Status::Partial } else { Status::Ok }
                            );
                            assert_eq!(oracle.complete, !partial);
                            assert_eq!(oracle.items, items);
                            count += items.len();
                            pages += 1;
                            check += t.elapsed();
                            Ok(())
                        })
                        .unwrap();
                    let elapsed = start.elapsed().saturating_sub(check);
                    assert_eq!(result.total, count);
                    assert!(source.next().is_none());
                    assert_eq!(rust.parses(), 0);
                    let hit = rt.cache_stats().unwrap().hits - before;
                    println!(
                        "section {round} {i} {limit} {count} {pages} {} {} {} {} {} {} {hit} {} {} {} {} {}",
                        first.as_micros(),
                        tail.as_micros(),
                        elapsed.as_micros(),
                        result.sections,
                        result.bytes,
                        files.1.load(Relaxed),
                        files.2.load(Relaxed),
                        files.5.load(Relaxed),
                        budget.in_use(),
                        budget.peak(),
                        private_ws()
                    );
                    assert_eq!(hit, 0);
                    assert_eq!(files.1.load(Relaxed), 0);
                    assert_eq!(files.2.load(Relaxed), 0);
                }
            }
            let cancel = Cancellation::default();
            assert!(matches!(
                catalog.stream("a", 100, &cancel, |_, _| {
                    cancel.cancel();
                    Ok(())
                }),
                Err(Error::Cancelled)
            ));
            let initial = files.0.get(&uri).copied().unwrap();
            let src =
                std::fs::read_to_string("public/desktop/src-tauri/src/turn_changes.rs").unwrap();
            let edited = format!("{src}\npub fn draft_only_123(){{}}");
            rt.apply(&[Change::Edit {
                session: "a".into(),
                document: Document {
                    uri: uri.clone(),
                    version: 2,
                },
                text: edited.into(),
            }])
            .unwrap();
            assert!(matches!(
                catalog.stream("a", 100, &c, |_, _| panic!()),
                Err(Error::Stale)
            ));
            let (p2, h2) = rust
                .bind_with_files(s.clone(), files.clone(), 16_000_000)
                .unwrap();
            assert!(p2.symbol_catalog(&h2, "a", &c).unwrap().is_none());
            let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","requestId":"draft","sessionId":"a","workspaceId":"w","revision":h2.revision(),"operation":"workspaceSymbol","query":"draft_only_123"})).unwrap();
            let a = collect(&p2, &h2, &q, &c);
            assert_eq!(a.items.len(), 1);
            assert_eq!(a.items[0].uri, uri);
            let other = rt.session("b").unwrap();
            let (pb, hb) = rust
                .bind_with_files(other.clone(), files.clone(), 16_000_000)
                .unwrap();
            let b = pb.symbol_catalog(&hb, "b", &c).unwrap().unwrap();
            assert_eq!(
                b.stream("draft_only_123", 100, &c, |_, _| Ok(()))
                    .unwrap()
                    .total,
                0
            );
            let changed = src.replacen("let a = lines(before);", "let a  =lines(before);", 1);
            assert_ne!(digest(changed.as_bytes()).unwrap(), initial);
            assert_eq!(changed.len(), src.len());
            files.4.store(0, Relaxed);
            std::fs::write("public/desktop/src-tauri/src/turn_changes.rs", &changed).unwrap();
            assert!(b.stream("a", 100, &c, |_, _| panic!()).is_err());
            std::fs::write("public/desktop/src-tauri/src/turn_changes.rs", &src).unwrap();
            files.4.store(2, Relaxed);
            assert!(b.stream("a", 100, &c, |_, _| panic!()).is_err());
            let (pc, hc) = rust
                .bind_with_files(other, files.clone(), 16_000_000)
                .unwrap();
            let fresh = pc.symbol_catalog(&hc, "b", &c).unwrap().unwrap();
            rt.revoke();
            assert!(fresh.stream("a", 100, &c, |_, _| panic!()).is_err());
            println!("fences all passed");
        }
    }
}
