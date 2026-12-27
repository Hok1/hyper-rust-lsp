use hyper_rust_lsp::{Provider, create_provider};
use serde_json::{Value, json};
use std::{sync::atomic::AtomicBool, time::Instant};

const URI: &str = "file:///large/src/lib.rs";
fn source() -> String {
    (0..10_001)
        .map(|i| format!("fn symbol{i}(){{}}\n"))
        .collect()
}
fn provider() -> Provider {
    create_provider(
        "file:///large",
        "W",
        vec![
            ("Cargo.toml", "[package]\nname='large'"),
            ("src/lib.rs", &source()),
        ],
    )
    .unwrap()
}
fn query() -> Value {
    json!({"contract":"H1","workspaceId":"W","sessionId":"a","requestId":"q","revision":1,"operation":"workspaceSymbol","query":"SYMBOL","limit":200})
}
fn scan(p: &Provider, mut q: Value, all: bool, verify: bool) -> usize {
    let mut count = 0;
    loop {
        let page = p.query(&q);
        assert_eq!(page["status"], "ok");
        let items = page["items"].as_array().unwrap();
        if verify {
            for (i, item) in items.iter().enumerate() {
                assert_eq!(item["name"], format!("symbol{}", count + i));
                assert_eq!(item["range"]["start"]["line"], count + i);
            }
        }
        count += items.len();
        if !all || page["nextCursor"].is_null() {
            return count;
        }
        q["cursor"] = page["nextCursor"].clone();
    }
}

#[test]
fn every_symbol_in_order_and_continuation_expires() {
    let mut p = provider();
    let mut q = query();
    assert_eq!(scan(&p, q.clone(), true, true), 10_001);
    let mut document = q.clone();
    document["operation"] = json!("documentSymbol");
    document["document"] = json!({"uri":URI,"version":1});
    assert_eq!(scan(&p, document, true, true), 10_001);
    q["cursor"] = p.query(&q)["nextCursor"].clone();
    assert!(q["cursor"].is_string());
    assert_eq!(
        p.query_with(&q, &AtomicBool::new(true))["status"],
        "cancelled"
    );
    p.apply("a", URI, 2, "fn symbol_changed(){}").unwrap();
    assert_eq!(p.query(&q)["status"], "stale");
    q["revision"] = json!(p.revision());
    assert_eq!(p.query(&q)["status"], "stale");
    q["cursor"] = Value::Null;
    assert_eq!(p.query(&q)["items"][0]["name"], "symbol_changed");
}

#[test]
#[ignore = "manual wall time and Windows process sample, no timing gate"]
fn sample_symbol_pages() {
    let p = provider();
    let q = query();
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
            "lookup rows={expected} n=20 median_us={} p95_us={}",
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
                "lookup rows={expected} current_peak_ws_bytes={:?}",
                String::from_utf8_lossy(&output.stdout)
            );
        }
    }
}

#[test]
#[ignore = "manual Core lease sample on the same source, not a process measurement"]
fn sample_core_leases() {
    use hyper_lsp_core::{shared::Runtime, *};
    use hyper_rust_lsp::core::SharedRust;
    use std::sync::Arc;
    let root = "file:///large/";
    let budget = Arc::new(Budget::new(100_000_000));
    let rt = Runtime::new("W", root, budget.clone()).unwrap();
    let rust = SharedRust::install(&rt, root, "large", 2_000_000).unwrap();
    let save = |uri: &str, text: &str| Change::Saved {
        uri: uri.into(),
        text: text.into(),
    };
    rt.apply(&[
        save("file:///large/Cargo.toml", "[package]\nname='large'"),
        save(URI, &source()),
    ])
    .unwrap();
    let (p, h) = rust.connect("a", 4_000_000).unwrap();
    let mut req: Request = serde_json::from_value(query()).unwrap();
    req.revision = h.revision();
    let mut rows = 0;
    loop {
        let page = collect(&p, &h, &req, &Cancellation::default());
        assert_eq!(page.status, Status::Ok);
        rows += page.items.len();
        if rows == 200 || page.next_cursor.is_none() {
            eprintln!(
                "lookup shared_rows={rows} lease_peak={} retained={} parses={}",
                budget.peak(),
                budget.in_use(),
                rust.parses()
            );
        }
        req.cursor = page.next_cursor;
        if req.cursor.is_none() {
            break;
        }
    }
    assert_eq!(rows, 10_001);
    assert_eq!(rust.parses(), 1);
}
