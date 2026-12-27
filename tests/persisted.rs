#![cfg(all(windows, feature = "sqlite"))]

use hyper_lsp_core::{hosted::*, shared::Runtime, *};
use hyper_rust_lsp::core::{SharedRust, TrustedLibraryTarget};
use std::{fs, path::PathBuf, process::Command, sync::Arc, time::Instant};

const ROOT: &str = "file:///pair/api/";
const LIB: &str = "file:///pair/api/src/lib.rs";
const MODEL: &str = "file:///pair/api/src/model.rs";
const BASE: &str = include_str!("../fixtures/pair/api/src/model.rs");
struct Scratch(PathBuf);
impl Scratch {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rust-facts-{label}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn open(&self, budget: &Arc<Budget>) -> Runtime {
        Runtime::open_cached("w", ROOT, budget.clone(), &self.0, 4_000_000).unwrap()
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn saved(uri: &str, text: &str) -> Change {
    Change::Saved {
        uri: uri.into(),
        text: text.into(),
    }
}
fn sources(rt: &Runtime, model: &str) {
    rt.apply(&[
        saved(
            "file:///pair/api/Cargo.toml",
            include_str!("../fixtures/pair/api/Cargo.toml"),
        ),
        saved(LIB, include_str!("../fixtures/pair/api/src/lib.rs")),
        saved(MODEL, model),
    ])
    .unwrap();
}
fn check(rust: &SharedRust, id: &str, line: u32) {
    let (p, h) = rust.connect(id, 65536).unwrap();
    let req=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"pair","sessionId":id,"revision":h.revision(),"operation":"definition","document":{"uri":LIB,"version":1},"position":{"line":1,"character":17}})).unwrap();
    let c = Cancellation::default();
    let hit = collect(&p, &h, &req, &c);
    let direct = hit.direct(&req).unwrap();
    assert_eq!(direct.uri, MODEL);
    assert_eq!(
        direct.range.start,
        Position {
            line,
            character: 10
        }
    );
    let generation = || h.revision();
    let v = Hosted::new(&h, id, &generation, Some(&p));
    let page = v.structure(
        &v.query(
            "s",
            Document {
                uri: MODEL.into(),
                version: 1,
            },
            None,
            10,
        ),
        &c,
    );
    assert_eq!(page.items[0].selection, direct.range);
    assert_eq!(page.items[1].signature.as_deref(), Some("fn draw(&self)"));
    p.release(&h, None, "done");
}

#[test]
fn batch_warms_h1_and_hosted_across_release_and_restart() {
    let dir = Scratch::new("batch");
    let budget = Arc::new(Budget::new(8 << 20));
    let c = Cancellation::default();
    for cold in [true, false] {
        let rt = dir.open(&budget);
        let rust = SharedRust::install(&rt, ROOT, "pair_api", 2 << 20).unwrap();
        let host = rt.session("batch").unwrap();
        sources(&rt, BASE);
        if cold {
            let views = [LIB, MODEL].map(|uri| host.view(rust.analysis(), uri).unwrap());
            assert_eq!(host.facts_batch(&views, &c).unwrap().len(), 2);
            assert_eq!(rt.cache_stats().unwrap().writes, 2);
            assert_eq!(rust.parses(), 2);
        }
        check(&rust, "reader", 0);
        assert_eq!(rust.parses(), if cold { 2 } else { 0 });
        if !cold {
            assert_eq!(rt.cache_stats().unwrap().hits, 2);
        }
        rt.release_saved(&host, host.revision(), &[LIB, MODEL], &c)
            .unwrap();
    }
    assert_eq!(budget.in_use(), 0);
}

#[test]
fn released_module_needs_resubmission_before_sqlite_reuse() {
    let dir = Scratch::new("release");
    let budget = Arc::new(Budget::new(8 << 20));
    let rt = dir.open(&budget);
    let rust = SharedRust::install(&rt, ROOT, "pair_api", 2 << 20).unwrap();
    let host = rt.session("host").unwrap();
    let c = Cancellation::default();
    sources(&rt, BASE);
    check(&rust, "cold", 0);
    assert_eq!(rust.parses(), 2);

    let old = host.view(rust.analysis(), MODEL).unwrap();
    assert_eq!(
        rt.release_saved(&host, host.revision(), &[MODEL], &c),
        Ok(BASE.len())
    );
    assert!(matches!(host.facts(&old, &c), Err(Error::Stale)));
    assert!(matches!(
        host.view(rust.analysis(), MODEL),
        Err(Error::Missing)
    ));
    let (p, h) = rust.connect("missing", 65536).unwrap();
    let req=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"missing","sessionId":"missing","revision":h.revision(),"operation":"workspaceSymbol","query":"Render"})).unwrap();
    let page = collect(&p, &h, &req, &c);
    assert_eq!(page.status, Status::Partial);
    assert!(page.items.is_empty());
    p.release(&h, None, "done");

    rt.apply(&[saved(MODEL, BASE)]).unwrap();
    check(&rust, "warm", 0);
    let stats = rt.cache_stats().unwrap();
    assert_eq!((rust.parses(), stats.hits, stats.writes), (2, 1, 2));
    rt.release_saved(&host, host.revision(), &[MODEL], &c)
        .unwrap();
    rt.apply(&[saved(MODEL, &format!("\n{BASE}"))]).unwrap();
    check(&rust, "changed", 1);
    assert_eq!(rust.parses(), 3);
}

#[test]
fn pair_restart_incremental_and_invalidation() {
    let dir = Scratch::new("pair");
    let budget = Arc::new(Budget::new(8 << 20));
    let changed = format!("\n{BASE}");
    for (step, text, line, expected, hits) in [
        (0, BASE, 0, 2, 0),
        (1, BASE, 0, 0, 2),
        (2, &changed[..], 1, 1, 1),
        (3, &changed[..], 1, 1, 1),
        (4, &changed[..], 1, 2, 0),
    ] {
        let start = Instant::now();
        let rt = dir.open(&budget);
        let targets = if step == 4 {
            vec![TrustedLibraryTarget {
                source: "host".into(),
                package: "pair-api".into(),
                library: "pair_api".into(),
                triple: "x86_64-pc-windows-msvc".into(),
                target_os: "windows".into(),
                windows: true,
                test: false,
                features: Some(Default::default()),
            }]
        } else {
            vec![]
        };
        let rust =
            SharedRust::install_with_targets(&rt, ROOT, "pair_api", 2 << 20, &targets).unwrap();
        let anchor = rt.session("host").unwrap();
        assert!(matches!(
            anchor.view(rust.analysis(), MODEL),
            Err(Error::Missing)
        ));
        sources(&rt, text);
        let ready = Instant::now();
        check(&rust, "a", line);
        let first = ready.elapsed();
        let warm = Instant::now();
        check(&rust, "b", line);
        let second = warm.elapsed();
        let stats = rt.cache_stats().unwrap();
        eprintln!(
            "step {step} total {:?} first {first:?} second {second:?} parses {} leases {} peak {} stats {stats:?}",
            start.elapsed(),
            rust.parses(),
            budget.in_use(),
            budget.peak()
        );
        assert_eq!(
            (rust.parses(), stats.hits, stats.writes),
            (expected, hits, expected as u64)
        );
        if step == 2 {
            rt.invalidate(rust.analysis(), &[LIB]).unwrap();
        }
        drop((anchor, rust, rt));
        assert_eq!(budget.in_use(), 0);
    }
    assert!(matches!(
        Runtime::open_cached("other", ROOT, budget, &dir.0, 4_000_000),
        Err(Error::Denied)
    ));
}

#[test]
fn only_authorized_base_facts_survive() {
    let dir = Scratch::new("draft");
    let budget = Arc::new(Budget::new(8 << 20));
    let marker = "private-comment-marker";
    let base = format!(
        "pub fn run(/*{marker}*/ a: &str) {{let x=\"private-body\";}}\n#[cfg(feature=\"private-cfg\")] fn guarded(){{}}"
    );
    for step in 0..2 {
        let rt = dir.open(&budget);
        let rust = SharedRust::install(&rt, ROOT, "pair_api", 2 << 20).unwrap();
        sources(&rt, &base);
        let (p, h) = rust.connect("a", 65536).unwrap();
        let generation = || h.revision();
        let v = Hosted::new(&h, "a", &generation, Some(&p));
        let query = |version| {
            v.query(
                "s",
                Document {
                    uri: MODEL.into(),
                    version,
                },
                None,
                10,
            )
        };
        let stop = Cancellation::default();
        stop.cancel();
        assert_eq!(v.structure(&query(1), &stop).status, Status::Cancelled);
        assert_eq!(rust.parses(), 0);
        let c = Cancellation::default();
        let rows = v.structure(&query(1), &c);
        assert!(rows.items[0].signature.as_ref().unwrap().contains(marker));
        assert_eq!(rust.parses(), 1 - step);
        if step == 0 {
            let old = query(1);
            rt.apply(&[Change::Edit {
                session: "a".into(),
                document: Document {
                    uri: MODEL.into(),
                    version: 2,
                },
                text: "fn PrivateDraftOnly(){}".into(),
            }])
            .unwrap();
            assert_eq!(v.structure(&old, &c).status, Status::Stale);
            assert_eq!(v.structure(&query(2), &c).items[0].name, "PrivateDraftOnly");
            assert_eq!(rt.cache_stats().unwrap().writes, 1);
        } else {
            assert_eq!(rt.cache_stats().unwrap().hits, 1);
            rt.try_revoke().unwrap();
            assert!(v.structure(&query(1), &c).items.is_empty());
        }
        p.release(&h, None, "done");
        drop((p, h, rust, rt));
        assert_eq!(budget.in_use(), 0);
        for entry in fs::read_dir(&dir.0).unwrap() {
            let file = entry.unwrap().path();
            if file.is_file() {
                let bytes = fs::read(file).unwrap();
                for needle in [marker, "private-body", "private-cfg", "PrivateDraftOnly"] {
                    assert!(
                        !bytes.windows(needle.len()).any(|v| v == needle.as_bytes()),
                        "found {needle}"
                    );
                }
            }
        }
    }
}

#[test]
fn cli_query_reopens_cache_and_rejects_project_directory() {
    let tmp = Scratch::new("cli");
    let cache = tmp.0.join("db");
    fs::create_dir(&cache).unwrap();
    let root = fs::canonicalize("fixtures/pair/api").unwrap();
    let uri = url::Url::from_directory_path(&root)
        .unwrap()
        .join("src/lib.rs")
        .unwrap();
    let request = tmp.0.join("q.json");
    fs::write(&request,serde_json::json!({"contract":"H1","workspaceId":"w","sessionId":"s","requestId":"r","revision":1,"operation":"definition","document":{"uri":uri.as_str(),"version":1},"position":{"line":1,"character":17}}).to_string()).unwrap();
    let run = |dir: &std::path::Path| {
        Command::new(env!("CARGO_BIN_EXE_hyper-rust-lsp"))
            .args(["query", "--root"])
            .arg(&root)
            .arg("--request")
            .arg(&request)
            .arg("--cache-dir")
            .arg(dir)
            .args(["--cache-stats", "--json"])
            .output()
            .unwrap()
    };
    for (hits, parses) in [(0, 2), (2, 0)] {
        let result = run(&cache);
        assert!(result.status.success(), "{result:?}");
        let page: Page = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(page.items[0].name, "Render");
        assert_eq!(page.revision, 1);
        let stats: serde_json::Value = serde_json::from_slice(&result.stderr).unwrap();
        assert_eq!(stats["hits"], hits);
        assert_eq!(stats["parses"], parses);
    }
    assert!(!run(&root).status.success());
}

#[test]
fn elastic_dense_file_survives_restart_edit_and_full_structure_paging() {
    let scratch = Scratch::new("elastic");
    let mut source = String::new();
    for i in 0..5000 {
        source.push_str(&format!("pub fn item_{i}(){{}}\n"));
    }
    for pass in 0..3 {
        if pass == 1 {
            // An actual global shortage must not materialize or reparse the cached payload.
            let budget = Arc::new(Budget::new(2_000_000));
            let rt =
                Runtime::open_cached("w", ROOT, budget.clone(), &scratch.0, 16_000_000).unwrap();
            let rust = SharedRust::install(&rt, ROOT, "api", 2_000_000).unwrap();
            rt.apply(&[saved(LIB, &source)]).unwrap();
            let session = rt.session("limited").unwrap();
            let view = session.view(rust.analysis(), LIB).unwrap();
            assert!(matches!(
                session.facts(&view, &Cancellation::default()),
                Err(Error::BudgetExceeded)
            ));
            assert_eq!(rust.parses(), 0);
            assert!(budget.peak() <= 2_000_000);
        }
        if pass == 2 {
            source = source.replace("item_4999", "last_4999");
        }
        let budget = Arc::new(Budget::new(100_000_000));
        let rt = Runtime::open_cached("w", ROOT, budget.clone(), &scratch.0, 16_000_000).unwrap();
        let rust = SharedRust::install(&rt, ROOT, "api", 2_000_000).unwrap();
        rt.apply(&[
            saved("file:///pair/api/Cargo.toml", "[package]\nname='api'"),
            saved(LIB, &source),
        ])
        .unwrap();
        let session = rt.session("a").unwrap();
        let (p, h) = rust.bind(session.clone(), 4_000_000).unwrap();
        let c = Cancellation::default();
        let ticket = session.view(rust.analysis(), LIB).unwrap();
        let start = Instant::now();
        let facts = session.facts(&ticket, &c).unwrap();
        eprintln!(
            "pass={pass} time={:?} payload={} peak={} retained={}",
            start.elapsed(),
            facts.as_slice().len(),
            budget.peak(),
            budget.in_use()
        );
        assert!(facts.as_slice().len() > 2_000_000);
        assert_eq!(rust.parses(), usize::from(pass != 1));
        assert_eq!(rt.cache_stats().unwrap().hits, u64::from(pass == 1));
        assert_eq!(rt.cache_stats().unwrap().writes, u64::from(pass != 1));
        let v = Hosted::new(&h, "a", &|| 1, Some(&p));
        let mut q = v.query(
            "s",
            Document {
                uri: LIB.into(),
                version: 1,
            },
            None,
            200,
        );
        let mut count = 0;
        loop {
            let page = v.structure(&q, &c);
            assert_eq!(page.status, Status::Ok);
            for row in &page.items {
                assert_eq!(row.selection.start.line, count);
                assert_eq!(
                    row.name,
                    if pass == 2 && count == 4999 {
                        "last_4999".to_owned()
                    } else {
                        format!("item_{count}")
                    }
                );
                count += 1;
            }
            let Some(next) = page.next_query("next") else {
                break;
            };
            q = next;
        }
        assert_eq!(count, 5000);
        c.cancel();
        assert!(matches!(session.facts(&ticket, &c), Err(Error::Cancelled)));
        if pass == 2 {
            rt.revoke();
            assert!(session.facts(&ticket, &Cancellation::default()).is_err());
        }
    }
}

#[test]
fn split_impl_outline_rebuilds_after_version_change_then_reopens_without_parsing() {
    let dir = Scratch::new("split-impl");
    let budget = Arc::new(Budget::new(8 << 20));
    let code = "struct Host; impl Host {fn a(){}} impl Host {fn b(){}}";
    {
        // Seed a prior-version key only. An attempted decode of this sentinel
        // as current facts must fail rather than accidentally pass the test.
        let rt = dir.open(&budget);
        let rust = SharedRust::install(&rt, ROOT, "pair_api", 1 << 20).unwrap();
        let mut previous = rust.analysis().clone();
        previous.version -= 1;
        rt.install(previous.clone(), 4096, |_, _, _| Ok(vec![0]))
            .unwrap();
        rt.apply(&[saved(LIB, code)]).unwrap();
        let session = rt.session("old").unwrap();
        let view = session.view(&previous, LIB).unwrap();
        session.facts(&view, &Cancellation::default()).unwrap();
        assert_eq!(rt.cache_stats().unwrap().writes, 1);
    }
    let mut ids = None;
    for warm in [false, true] {
        let rt = dir.open(&budget);
        let rust = SharedRust::install(&rt, ROOT, "pair_api", 1 << 20).unwrap();
        rt.apply(&[
            saved(LIB, code),
            saved("file:///pair/api/Cargo.toml", "[package]\nname='pair-api'"),
        ])
        .unwrap();
        let (p, h) = rust.connect("a", 65536).unwrap();
        let v = Hosted::new(&h, "a", &|| 1, Some(&p));
        let page = v.structure(
            &v.query(
                "check",
                Document {
                    uri: LIB.into(),
                    version: 1,
                },
                None,
                10,
            ),
            &Cancellation::default(),
        );
        assert_eq!(page.status, Status::Ok);
        assert_eq!(page.items.len(), 5);
        assert_eq!(page.items[4].name, "b");
        assert_eq!(
            page.items[4].parent_id.as_ref(),
            Some(&page.items[3].symbol_id)
        );
        let current: Vec<_> = page.items.into_iter().map(|row| row.symbol_id).collect();
        if let Some(expected) = ids.replace(current.clone()) {
            assert_eq!(current, expected);
        }
        assert_eq!(rust.parses(), usize::from(!warm));
        assert_eq!(rt.cache_stats().unwrap().hits, u64::from(warm));
        assert_eq!(rt.cache_stats().unwrap().writes, u64::from(!warm));
    }
}

#[test]
fn authorized_nonresident_pages_reopen_edit_and_revoke() {
    use hyper_lsp_core::shared::WorkspaceFiles;
    use std::sync::atomic::{AtomicUsize, Ordering};
    const CARGO: &str = "file:///pair/api/Cargo.toml";
    const OTHER: &str = "file:///pair/api/src/other.rs";
    struct Input {
        body: Arc<str>,
        reads: AtomicUsize,
        other: AtomicUsize,
    }
    impl WorkspaceFiles for Input {
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            for uri in [CARGO, LIB, MODEL, OTHER] {
                f(uri)?;
            }
            Ok(())
        }
        fn read(&self, uri: &str) -> Result<Arc<str>> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            match uri {
                CARGO => Ok("[package]\nname='pair-api'".into()),
                LIB => Ok("pub fn hit(){} mod model; mod other;".into()),
                MODEL => Ok(self.body.clone()),
                OTHER => {
                    self.other.fetch_add(1, Ordering::Relaxed);
                    Ok("pub fn unrelated(){}".into())
                }
                _ => Err(Error::Missing),
            }
        }
    }
    for cached in [false, true] {
        let dir = Scratch::new("authorized-pages");
        for pass in 0..3 {
            let budget = Arc::new(Budget::new(100_000_000));
            let rt = if cached {
                dir.open(&budget)
            } else {
                Runtime::new("w", ROOT, budget.clone()).unwrap()
            };
            let rust = SharedRust::install(&rt, ROOT, "pair_api", 2_000_000).unwrap();
            let files = Arc::new(Input {
                body: format!(
                    "fn call(){{{}\n{}}}",
                    if pass == 2 { "\n" } else { " " },
                    "crate::hit();\n".repeat(401)
                )
                .into(),
                reads: AtomicUsize::default(),
                other: AtomicUsize::default(),
            });
            let (p, h) = rust
                .bind_with_files(rt.session("a").unwrap(), files.clone(), 65536)
                .unwrap();
            let mut req: Request =serde_json::from_value(serde_json::json!({
                "contract":"H1","workspaceId":"w","sessionId":"a","revision":h.revision(),"requestId":"page","operation":"references",
                "document":{"uri":LIB,"version":1},"position":{"line":0,"character":7},"limit":200,"includeDeclaration":false
            })).unwrap();
            let start = Instant::now();
            let mut rows = 0;
            let mut pages = 0;
            loop {
                let page = collect(&p, &h, &req, &Cancellation::default());
                assert_eq!(page.status, Status::Ok);
                pages += 1;
                for row in page.items {
                    assert_eq!(row.uri, MODEL);
                    assert_eq!(row.range.start.line, rows + 1 + u32::from(pass == 2));
                    rows += 1;
                }
                let Some(cursor) = page.next_cursor else {
                    break;
                };
                req.cursor = Some(cursor);
            }
            let other = files.other.load(Ordering::Relaxed);
            let reads = files.reads.load(Ordering::Relaxed);
            eprintln!(
                "manifest cached={cached} pass={pass} pages={pages} rows={rows} elapsed={:?} reads={reads} other={other} parses={} peak={} retained={}",
                start.elapsed(),
                rust.parses(),
                budget.peak(),
                budget.in_use()
            );
            assert_eq!((pages, rows), (3, 401));
            assert!(h.list().is_empty());
            if cached {
                let expected = [3, 0, 1][pass];
                assert_eq!(rust.parses(), expected);
                // Each of the three leaves hits SQLite once, on the first
                // authorized read after a write or reopen. Later pages still
                // read the host but reuse the verified payload in memory.
                let stats = rt.cache_stats().unwrap();
                assert_eq!((stats.hits, stats.writes), (3, expected as u64));
            }
            if pass == 2 {
                rt.revoke();
                let denied = collect(&p, &h, &req, &Cancellation::default());
                assert!(denied.items.is_empty() && !denied.complete);
            }
            assert_eq!(other, pages);
        }
    }
}
