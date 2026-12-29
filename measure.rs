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
    struct Files(
        Inventory,
        AtomicUsize,
        AtomicUsize,
        AtomicUsize,
        AtomicUsize,
    );
    impl WorkspaceFiles for Files {
        fn confirmed_digest(&self, u: &str) -> Result<Option<[u8; 32]>> {
            Ok(Some(digest(self.0.0[u].as_bytes())?))
        }
        fn trusted_epoch(&self) -> Option<u64> {
            let e = self.4.load(Relaxed);
            (e > 0).then_some(e as u64)
        }
        fn visit(&self, c: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            self.0.visit(c, &mut |u| {
                self.2.fetch_add(1, Relaxed);
                f(u)
            })
        }
        fn read(&self, u: &str) -> Result<Arc<str>> {
            self.1.fetch_add(1, Relaxed);
            if !self.0.0.contains_key(u) {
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
    let mut map = BTreeMap::new();
    for path in std::fs::read_to_string("snapshot.txt").unwrap().lines() {
        map.insert(
            format!("{ROOT}{path}"),
            Arc::<str>::from(
                std::fs::read_to_string(format!("public/desktop/src-tauri/{path}")).unwrap(),
            ),
        );
    }
    assert_eq!(map.len(), 245);
    let uri = format!("{ROOT}src/turn_changes.rs");
    let target = format!("{ROOT}src/session_layout.rs");
    let src = map[&uri].clone();
    let files = Arc::new(Files(
        Inventory(map),
        0.into(),
        0.into(),
        0.into(),
        1.into(),
    ));

    for cycle in 0..1 {
        let cache = std::env::current_dir()
            .unwrap()
            .join(format!("target/{}-{cycle}", std::process::id()));
        use hyper_rust_lsp::core::symbols::Projection;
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
        let mut paths: Vec<String> = Vec::new();
        for mode in ["seed", "reopen"] {
            let mut totals = [0usize; 5];
            let mut matched = 0;
            let mut inputs: Vec<_> = (0..if mode == "seed" { 0 } else { terms.len() })
                .map(|i| BufReader::new(File::open(format!("target/oracle{i}")).unwrap()).lines())
                .collect();
            let mut queues: Vec<std::collections::VecDeque<Item>> =
                (0..terms.len()).map(|_| Default::default()).collect();
            let mut pages = [0; 6];
            let mut counts = [0; 6];
            let mut cost = [Duration::ZERO; 6];
            let mut cursor = cost;
            let mut first = cost;
            let mut last = cost;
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
            {
                let keys: Vec<&str> = files
                    .0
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
                    for (uri, payload) in group.iter().zip(&facts) {
                        let bytes = payload.as_slice();
                        let p = Projection::decode(bytes).unwrap();
                        totals[0] += bytes.len();
                        totals[1] += p.encoded_len();
                        totals[2] = totals[2].max(bytes.len());
                        totals[3] = totals[3].max(p.encoded_len());
                        totals[4] += usize::from(!p.locally_complete());
                        if mode != "reopen"
                            || paths
                                .binary_search(&uri.strip_prefix(ROOT).unwrap().to_owned())
                                .is_err()
                        {
                            continue;
                        }
                        matched += 1;
                        for (i, (term, limit)) in terms.iter().enumerate() {
                            let needle = term.to_lowercase();
                            let t = Instant::now();
                            let mut oracle = std::time::Duration::ZERO;
                            p.visit(&needle, &c, |name, kind, range| {
                                if queues[i].is_empty() {
                                    let stamp = Instant::now();
                                    let next: Page =
                                        serde_json::from_str(&inputs[i].next().unwrap().unwrap())
                                            .unwrap();
                                    pages[i] += 1;
                                    queues[i] = next.items.into();
                                    oracle += stamp.elapsed();
                                }
                                let item: Item = queues[i].pop_front().unwrap();
                                assert_eq!(item.uri, *uri);
                                assert_eq!(item.name, name);
                                assert_eq!(item.kind, kind);
                                assert_eq!(item.range, range);
                                counts[i] += 1;
                                if counts[i] == *limit {
                                    first[i] = cost[i] + t.elapsed().saturating_sub(oracle);
                                }
                                if counts[i] % limit == 0 {
                                    let now = cost[i] + t.elapsed().saturating_sub(oracle);
                                    last[i] = now - cursor[i];
                                    cursor[i] = now;
                                }
                                Ok(())
                            })
                            .unwrap();
                            cost[i] += t.elapsed().saturating_sub(oracle);
                        }
                    }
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
                "cost {mode} total={:?} load={load:?} sizes={totals:?} parses={} lease={} ws={:?}",
                opened.elapsed(),
                rust.parses(),
                budget.peak(),
                ws()
            );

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
                paths = p.symbol_oracle(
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
            } else {
                assert_eq!(matched, paths.len());
                assert_eq!(rust.parses(), 0);
                assert_eq!(rt.cache_stats().unwrap().hits, 243);
                for (i, (term, limit)) in terms.iter().enumerate() {
                    if counts[i] == 0 {
                        let empty: Page =
                            serde_json::from_str(&inputs[i].next().unwrap().unwrap()).unwrap();
                        assert!(empty.items.is_empty());
                    }
                    assert!(queues[i].is_empty() && inputs[i].next().is_none());
                    let tail = if counts[i] % limit == 0 {
                        last[i]
                    } else {
                        cost[i] - cursor[i]
                    };
                    println!(
                        "diff {term} {limit} {} {} {:?} {:?} {:?}",
                        counts[i], pages[i], first[i], tail, cost[i]
                    );
                }
            }
        }
    }
}
