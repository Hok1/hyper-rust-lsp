use hyper_rust_lsp::{Provider, create_provider};
use serde_json::{Value, json};
use std::{sync::atomic::AtomicBool, time::Instant};

const URI: &str = "file:///large/src/lib.rs";
fn source(op: &str) -> (String, Value) {
    let (code, col) = if op == "references" {
        (
            format!(
                "fn hit(){{}}\nfn caller(){{\n{}}}",
                "hit();\n".repeat(10_001)
            ),
            3,
        )
    } else {
        let mut code = String::from("trait Work {}\n");
        for i in 0..10_001 {
            code.push_str(&format!("struct S{i}; impl Work for S{i} {{}}\n"));
        }
        (code, 6)
    };
    let q = json!({"contract":"H1","workspaceId":"W","sessionId":"a","requestId":"q","revision":1,"operation":op,"document":{"uri":URI,"version":1},"position":{"line":0,"character":col},"includeDeclaration":false,"limit":200});
    (code, q)
}
fn fixture(op: &str) -> (Provider, Value) {
    let (code, q) = source(op);
    let provider = create_provider(
        "file:///large",
        "W",
        vec![
            ("Cargo.toml", "[package]\nname='large'"),
            ("src/lib.rs", &code),
        ],
    )
    .unwrap();
    (provider, q)
}
fn scan(p: &Provider, mut q: Value, all: bool, verify: bool) -> usize {
    let mut count = 0;
    loop {
        let page = p.query(&q);
        assert_eq!(page["status"], "ok");
        let items = page["items"].as_array().unwrap();
        if verify {
            for item in items {
                let line = if q["operation"] == "implementation" {
                    count + 1
                } else if q["includeDeclaration"] == false {
                    count + 2
                } else if count == 0 {
                    0
                } else {
                    count + 1
                };
                assert_eq!(item["range"]["start"]["line"], line);
                count += 1;
            }
        } else {
            count += items.len();
        }
        if !all || page["nextCursor"].is_null() {
            return count;
        }
        q["cursor"] = page["nextCursor"].clone();
    }
}
#[test]
fn occurrence_pages_are_ordered_unique_and_session_bound() {
    for op in ["references", "implementation"] {
        let (mut p, mut q) = fixture(op);
        assert_eq!(scan(&p, q.clone(), true, true), 10_001);
        if op == "references" {
            q["includeDeclaration"] = json!(true);
            assert_eq!(scan(&p, q.clone(), true, true), 10_002);
        }
        q["cursor"] = p.query(&q)["nextCursor"].clone();
        assert_eq!(
            p.query_with(&q, &AtomicBool::new(true))["status"],
            "cancelled"
        );
        let mut foreign = q.clone();
        foreign["sessionId"] = json!("b");
        assert_eq!(p.query(&foreign)["status"], "stale");
        p.apply("a", URI, 2, "fn changed(){}").unwrap();
        assert_eq!(p.query(&q)["status"], "stale");
    }
}
#[test]
fn conditional_implementation_on_last_page_keeps_first_page_partial() {
    let code = "trait Work {} struct A; impl Work for A {} struct B; impl Work for B {} struct C; #[cfg(other)] impl Work for C {}";
    let p = create_provider(
        "file:///large",
        "W",
        vec![
            ("Cargo.toml", "[package]\nname='large'"),
            ("src/lib.rs", code),
        ],
    )
    .unwrap();
    let mut q = json!({"contract":"H1","workspaceId":"W","sessionId":"a","requestId":"q","revision":1,"operation":"implementation","document":{"uri":URI,"version":1},"position":{"line":0,"character":6},"limit":1});
    for confidence in ["exact", "exact", "inferred"] {
        let page = p.query(&q);
        assert_eq!(page["status"], "partial");
        assert_eq!(page["complete"], false);
        assert_eq!(page["items"][0]["confidence"], confidence);
        q["cursor"] = page["nextCursor"].clone();
    }
    assert!(q["cursor"].is_null());
}
#[test]
#[ignore = "manual timing sample"]
fn sample_occurrences() {
    let op = std::env::var("SAMPLE_OPERATION").unwrap();
    let (p, q) = fixture(&op);
    for all in [false, true] {
        let expected = if all { 10_001 } else { 200 };
        assert_eq!(scan(&p, q.clone(), all, false), expected);
        let mut times = Vec::new();
        for _ in 0..20 {
            let start = Instant::now();
            assert_eq!(scan(&p, q.clone(), all, false), expected);
            times.push(start.elapsed().as_micros());
        }
        times.sort_unstable();
        eprintln!(
            "ab {op} rows={expected} median_us={} p95_us={}",
            (times[9] + times[10]) / 2,
            times[18]
        );
        #[cfg(windows)]
        {
            let output = std::process::Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    &format!(
                        "$p=Get-Process -Id {}; Write-Output ($p.WorkingSet64,$p.PeakWorkingSet64)",
                        std::process::id()
                    ),
                ])
                .output()
                .unwrap();
            assert!(output.status.success());
            eprintln!(
                "ab {op} ws_peak={:?}",
                String::from_utf8_lossy(&output.stdout)
            );
        }
    }
}

#[test]
#[ignore]
fn shared_lease_sample() {
    use hyper_lsp_core::{
        shared::{Runtime, WorkspaceFiles},
        *,
    };
    use hyper_rust_lsp::core::SharedRust;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    const MANIFEST: &str = "file:///large/Cargo.toml";
    struct Files(Arc<str>, AtomicUsize, AtomicUsize);
    impl WorkspaceFiles for Files {
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            f(MANIFEST)?;
            f(URI)
        }
        fn read(&self, uri: &str) -> Result<Arc<str>> {
            match uri {
                MANIFEST => {
                    self.1.fetch_add(1, Ordering::Relaxed);
                    Ok("[package]\nname='large'".into())
                }
                URI => {
                    self.2.fetch_add(1, Ordering::Relaxed);
                    Ok(self.0.clone())
                }
                _ => Err(Error::Missing),
            }
        }
    }
    for op in ["references", "implementation"] {
        let (code, q) = source(op);
        let files = Arc::new(Files(code.into(), AtomicUsize::new(0), AtomicUsize::new(0)));
        let budget = Arc::new(Budget::new(100_000_000));
        let rt = Runtime::new("W", "file:///large/", budget.clone()).unwrap();
        let rust = SharedRust::install(&rt, "file:///large/", "large", 2_000_000).unwrap();
        let (p, h) = rust
            .bind_with_files(rt.session("a").unwrap(), files.clone(), 4_000_000)
            .unwrap();
        let mut req: Request = serde_json::from_value(q).unwrap();
        req.revision = h.revision();
        let mut count = 0;
        loop {
            let page = collect(&p, &h, &req, &Cancellation::default());
            count += page.items.len();
            if count == 200 || page.next_cursor.is_none() {
                eprintln!(
                    "ab shared {op} rows={count} status={:?} peak={} retained={} parses={} manifest={} source={}",
                    page.status,
                    budget.peak(),
                    budget.in_use(),
                    rust.parses(),
                    files.1.load(Ordering::Relaxed),
                    files.2.load(Ordering::Relaxed)
                );
            }
            assert_eq!(page.status, Status::Ok);
            if page.next_cursor.is_none() {
                break;
            }
            req.cursor = page.next_cursor;
        }
        assert_eq!(count, 10_001);
        rt.revoke();
        let page = collect(&p, &h, &req, &Cancellation::default());
        assert!(page.items.is_empty() && !page.complete);
    }
}
