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

#[test]
fn only_proven_rust_payloads_authorize_symbol_visits() {
    use std::sync::atomic::{AtomicBool, Ordering};
    const MARKER: &str = "rust:symbol-rows:v1";
    struct Source {
        bad: bool,
        denied: AtomicBool,
    }
    impl WorkspaceFiles for Source {
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            f(LIB)
        }
        fn trusted_epoch(&self) -> Option<u64> {
            Some(7)
        }
        fn authorized_digest(&self, uri: &str, epoch: u64) -> Result<Option<[u8; 32]>> {
            if uri != LIB || epoch != 7 || self.denied.load(Ordering::Acquire) {
                return Err(Error::Denied);
            }
            Ok(Some(if self.bad {
                [
                    25, 144, 140, 85, 54, 23, 209, 59, 53, 22, 243, 169, 65, 127, 251, 104, 36, 73,
                    48, 166, 220, 80, 241, 252, 93, 141, 73, 208, 49, 167, 8, 155,
                ]
            } else {
                [
                    227, 176, 196, 66, 152, 252, 28, 20, 154, 251, 244, 200, 153, 111, 185, 36, 39,
                    174, 65, 228, 100, 155, 147, 76, 164, 149, 153, 27, 120, 82, 184, 85,
                ]
            }))
        }
        fn read(&self, _: &str) -> Result<Arc<str>> {
            panic!("saved payload visit must not read source")
        }
    }
    for bad in [false, true] {
        let dir = std::env::temp_dir().join(format!("symbol-{}-{bad}", std::process::id()));
        let host = Arc::new(Source {
            bad,
            denied: false.into(),
        });
        // A prior v24 analysis row with no projection may not authorize this configuration.
        {
            let rt =
                Runtime::open_managed("W", ROOT, Arc::new(Budget::new(32 << 20)), &dir, 3 << 30)
                    .unwrap();
            let old = Analysis {
                provider: "rust".into(),
                version: 24,
                config: serde_json::json!(["W", ROOT, "demo", null, "scope-v1"]).to_string(),
            };
            rt.install(old.clone(), 4096, |_, _, _| {
                Ok(vec![
                    8, 0, 0, 0, b'n', b'u', b'l', b'l', b'n', b'u', b'l', b'l',
                ])
            })
            .unwrap();
            rt.apply(&[saved(LIB, if bad { "fn broken(" } else { "" })])
                .unwrap();
            let s = rt.session("legacy").unwrap();
            drop(
                s.facts(&s.view(&old, LIB).unwrap(), &Cancellation::default())
                    .unwrap(),
            );
        }
        for seed in [true, false] {
            let budget = Arc::new(Budget::new(32 << 20));
            let rt = Runtime::open_managed("W", ROOT, budget, &dir, 3 << 30).unwrap();
            let rust = SharedRust::install(&rt, ROOT, "demo", 2 << 20).unwrap();
            let c = Cancellation::default();
            let s = rt.session("a").unwrap();
            if seed {
                let prior = s.handle_with_files(host.clone());
                assert!(
                    prior
                        .host
                        .prepare_section("a", rust.analysis(), MARKER, &c, &mut |_, _| Ok(
                            ProjectionRole::Member
                        ))
                        .unwrap()
                        .is_none()
                );
                rt.apply(&[saved(LIB, if bad { "fn broken(" } else { "" })])
                    .unwrap();
                drop(s.facts(&s.view(rust.analysis(), LIB).unwrap(), &c).unwrap());
                assert_eq!(rust.parses(), 1);
                continue;
            }
            let h = s.handle_with_files(host.clone());
            let scope = h
                .host
                .prepare_section("a", rust.analysis(), MARKER, &c, &mut |_, _| {
                    Ok(ProjectionRole::Member)
                })
                .unwrap();
            if bad {
                assert!(scope.is_none());
                continue;
            }
            let scope = scope.expect("valid empty file must be marked");
            let keys = [MARKER.to_owned()];
            let q = CandidateQuery {
                session: "a",
                analysis: rust.analysis(),
                revision: h.revision(),
                proven_keys: Some(&keys),
            };
            let mut plan = h
                .host
                .plan_projection(&scope, MARKER, q, &c)
                .unwrap()
                .unwrap();
            let mut n = 0;
            assert!(
                h.host
                    .next_section(&scope, &mut plan, &c, &mut |uri, row| {
                        assert_eq!(uri, LIB);
                        n += 1;
                        let Projected::Saved(bytes) = row else {
                            panic!("unexpected draft")
                        };
                        let p = Projection::decode(bytes)?;
                        assert!(p.locally_complete());
                        p.visit("", &c, |_, _, _| panic!("empty file cannot yield symbols"))
                    })
                    .unwrap()
            );
            assert_eq!(n, 1);
            assert_eq!(rust.parses(), 0);
            let mut plan = h
                .host
                .plan_projection(&scope, MARKER, q, &c)
                .unwrap()
                .unwrap();
            host.denied.store(true, Ordering::Release);
            assert!(
                h.host
                    .next_section(&scope, &mut plan, &c, &mut |_, _| panic!())
                    .is_err()
            );
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
