#![cfg(all(windows, feature = "symbol-preview"))]
use hyper_lsp_core::{shared::*, *};
use hyper_rust_lsp::core::SharedRust;
use std::sync::Arc;
const ROOT: &str = "file:///demo/";
const LIB: &str = "file:///demo/src/lib.rs";
fn saved(uri: &str, text: &str) -> Change {
    Change::Saved {
        uri: uri.into(),
        text: text.into(),
    }
}
#[test]
fn empty_module_has_distinct_sealed_projection() {
    let rt = Runtime::new("W", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 2 << 20).unwrap();
    rt.apply(&[saved(LIB, "// intentionally empty")]).unwrap();
    let s = rt.session("a").unwrap();
    let v = s.view(rust.analysis(), LIB).unwrap();
    let f = s.facts(&v, &Cancellation::default()).unwrap();
    assert!(
        f.as_slice().ends_with(b"RSY1"),
        "empty symbols must be distinguishable from a legacy payload"
    );
}

use hyper_rust_lsp::core::symbols::Projection;
#[test]
fn symbols_follow_h1_order_across_files_edits_and_unicode() {
    let rt = Runtime::new("W", ROOT, Arc::new(Budget::new(64 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 2 << 20).unwrap();
    let a = "file:///demo/src/a.rs";
    let z = "file:///demo/src/z.rs";
    let mut body = String::from(
        "/*\u{1f600}*/ pub fn \u{130}tem(){}\r\npub struct A;\r\nimpl A{pub fn same(&self){}}\r\n",
    );
    for n in 0..305 {
        body.push_str(&format!("fn tail{n}(){{}}\r\n"));
    }
    rt.apply(&[
        saved("file:///demo/Cargo.toml", "[package]\nname='demo'"),
        saved(z, "pub struct Z; impl Z {fn same(&self){}}"),
        saved(LIB, "mod z; mod a;"),
        saved(a, &body),
    ])
    .unwrap();
    let c = Cancellation::default();
    let s = rt.session("a").unwrap();
    let b = rt.session("b").unwrap();
    let (p, h) = rust.bind(s.clone(), 2_000_000).unwrap();
    for term in ["", "s", "SAME", "i\u{307}t", "TAIL304", "unused"] {
        for limit in [100, 150] {
            let mut q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"W","requestId":"r","sessionId":"a","revision":h.revision(),"operation":"workspaceSymbol","query":term,"limit":limit})).unwrap();
            let mut rows = Vec::new();
            for uri in [a, LIB, z] {
                let f = s.facts(&s.view(rust.analysis(), uri).unwrap(), &c).unwrap();
                let projection = Projection::decode(f.as_slice()).unwrap();
                assert!(projection.locally_complete());
                projection
                    .visit(&term.to_lowercase(), &c, |name, kind, range| {
                        rows.push((uri.to_string(), name.to_string(), kind.to_string(), range));
                        Ok(())
                    })
                    .unwrap();
            }
            if term == "SAME" {
                assert_eq!(rows.len(), 2);
            }
            if term == "i\u{307}t" {
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0].3.start.character, 14);
                assert_eq!(rows[0].3.end.character, 18);
            }
            let mut offset = 0;
            loop {
                let page = collect(&p, &h, &q, &c);
                assert_eq!(page.status, Status::Ok);
                assert!(page.complete);
                let end = (offset + limit).min(rows.len());
                assert_eq!(page.items.len(), end - offset);
                for (d, expected) in page.items.iter().zip(&rows[offset..end]) {
                    assert_eq!(
                        (&d.uri, &d.name, &d.kind, d.range),
                        (&expected.0, &expected.1, &expected.2, expected.3)
                    );
                }
                assert_eq!(page.next_cursor.is_some(), end < rows.len());
                offset = end;
                if page.next_cursor.is_none() {
                    break;
                }
                q.cursor = page.next_cursor;
            }
        }
    }
    let old = s.view(rust.analysis(), a).unwrap();
    rt.apply(&[Change::Edit {
        session: "a".into(),
        document: Document {
            uri: a.into(),
            version: 2,
        },
        text: "fn broken(".into(),
    }])
    .unwrap();
    assert!(matches!(s.facts(&old, &c), Err(Error::Stale)));
    for (session, complete) in [(&s, false), (&b, true)] {
        let f = session
            .facts(&session.view(rust.analysis(), a).unwrap(), &c)
            .unwrap();
        let proj = Projection::decode(f.as_slice()).unwrap();
        assert_eq!(proj.locally_complete(), complete);
        let stop = Cancellation::default();
        stop.cancel();
        assert_eq!(
            proj.visit("", &stop, |_, _, _| panic!()),
            Err(Error::Cancelled)
        );
        assert!(Projection::decode(&f.as_slice()[..f.as_slice().len() - 1]).is_err());
    }
    let current = s.view(rust.analysis(), a).unwrap();
    rt.revoke();
    assert!(s.facts(&current, &c).is_err());
}
