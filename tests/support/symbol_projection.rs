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
#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptHash(
        algorithm: *mut std::ffi::c_void,
        secret: *const u8,
        secret_len: u32,
        input: *const u8,
        input_len: u32,
        output: *mut u8,
        output_len: u32,
    ) -> i32;
}
fn digest(input: &[u8]) -> Result<[u8; 32]> {
    let mut out = [0; 32];
    let len = input.len().try_into().map_err(|_| Error::BudgetExceeded)?;
    // SAFETY: the documented pseudo-handle (0x41) has no lifetime to manage.
    // The slices live for this synchronous call and the output is disjoint.
    let status = unsafe {
        BCryptHash(
            0x41usize as *mut _,
            std::ptr::null(),
            0,
            input.as_ptr(),
            len,
            out.as_mut_ptr(),
            32,
        )
    };
    if status < 0 {
        return Err(Error::Unavailable);
    }
    Ok(out)
}

#[test]
fn stable_section_pages() {
    use std::collections::BTreeMap;
    struct Sources(BTreeMap<String, Arc<str>>);
    impl WorkspaceFiles for Sources {
        fn trusted_epoch(&self) -> Option<u64> {
            Some(9)
        }
        fn authorized_digest(&self, u: &str, e: u64) -> Result<Option<[u8; 32]>> {
            if e != 9 {
                return Err(Error::Stale);
            }
            self.confirmed_digest(u)
        }
        fn confirmed_digest(&self, u: &str) -> Result<Option<[u8; 32]>> {
            digest(self.0[u].as_bytes()).map(Some)
        }
        fn visit(&self, _: &Cancellation, f: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
            for k in self.0.keys() {
                f(k)?
            }
            Ok(())
        }
        fn read(&self, u: &str) -> Result<Arc<str>> {
            self.0.get(u).cloned().ok_or(Error::Denied)
        }
    }
    let dir = std::env::temp_dir().join(format!("symbol-stream-{}", std::process::id()));
    let rt =
        Runtime::open_managed("W", ROOT, Arc::new(Budget::new(64 << 20)), &dir, 3 << 30).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 2 << 20).unwrap();
    let a = "file:///demo/src/a.rs";
    let z = "file:///demo/src/z.rs";
    let mut body = String::from(
        "/*\u{1f600}*/ pub fn \u{130}tem(){}\r\npub struct A;\r\nimpl A{pub fn same(&self){}}\r\n",
    );
    for n in 0..305 {
        body.push_str(&format!("fn tail{n}(){{}}\r\n"));
    }
    let src = Arc::new(Sources(BTreeMap::from([
        (
            "file:///demo/Cargo.toml".into(),
            Arc::from("[package]\nname='demo'"),
        ),
        (LIB.into(), Arc::from("mod z; mod a;")),
        (
            z.into(),
            Arc::from("pub struct Z; impl Z {fn same(&self){}}"),
        ),
        (
            "file:///demo/src/not_mounted.rs".into(),
            Arc::from("struct Unreachable;"),
        ),
        (a.into(), Arc::from(body)),
    ])));
    let c = Cancellation::default();
    let s = rt.session("a").unwrap();
    for u in [z, LIB, a] {
        rt.apply(&[saved(u, &src.0[u])]).unwrap();
        drop(s.facts(&s.view(rust.analysis(), u).unwrap(), &c).unwrap());
        rt.release_saved(&s, s.revision(), &[u], &c).unwrap();
    }
    let (p, h) = rust
        .bind_with_files(s.clone(), src.clone(), 2 << 20)
        .unwrap();
    let catalog = p.symbol_catalog(&h, "a", &c).unwrap().unwrap();
    for term in ["", "s", "SAME", "i\u{307}t", "TAIL304", "unused"] {
        for limit in [100, 150] {
            let mut q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"W","requestId":"r","sessionId":"a","revision":h.revision(),"operation":"workspaceSymbol","query":term,"limit":limit})).unwrap();
            let mut count = 0;
            let result = catalog
                .stream(term, limit, &c, |items, partial| {
                    let page = collect(&p, &h, &q, &c);
                    assert_eq!(page.status, Status::Ok);
                    assert!(!partial);
                    assert!(page.complete);
                    assert_eq!(page.items, items);
                    if term == "i\u{307}t" {
                        assert_eq!(items.len(), 1);
                        assert_eq!(items[0].range.start.character, 14);
                        assert_eq!(items[0].range.end.character, 18);
                    }
                    count += items.len();
                    q.cursor = page.next_cursor;
                    Ok(())
                })
                .unwrap();
            assert!(q.cursor.is_none());
            assert_eq!(count, result.total);
            // Each changed query must select declaration names before fetching payloads.
            // A negative lookup cannot visit even one file's declaration section.
            if !term.is_empty() {
                let expected_sections = match term {
                    "unused" => 0,
                    "TAIL304" | "i\u{307}t" => 1,
                    "SAME" | "s" => 2,
                    _ => unreachable!(),
                };
                assert_eq!(result.sections, expected_sections, "{term:?}");
            }
            if term == "SAME" {
                assert_eq!(count, 2);
            }
            if term.is_empty() {
                assert_eq!(count, 310);
            }
        }
    }
    let stop = Cancellation::default();
    assert!(matches!(
        catalog.stream("", 100, &stop, |_, _| {
            stop.cancel();
            Ok(())
        }),
        Err(Error::Cancelled)
    ));
    rt.apply(&[Change::Edit {
        session: "a".into(),
        document: Document {
            uri: a.into(),
            version: 2,
        },
        text: "fn new_name(){}".into(),
    }])
    .unwrap();
    assert!(matches!(
        catalog.stream("", 100, &c, |_, _| panic!()),
        Err(Error::Stale)
    ));
    let (fresh, h2) = rust
        .bind_with_files(s.clone(), src.clone(), 2 << 20)
        .unwrap();
    assert!(fresh.symbol_catalog(&h2, "a", &c).unwrap().is_none());
    let q:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"W","requestId":"r","sessionId":"a","revision":h2.revision(),"operation":"workspaceSymbol","query":"new_name"})).unwrap();
    assert_eq!(collect(&fresh, &h2, &q, &c).items[0].name, "new_name");
    let (pb, hb) = rust
        .bind_with_files(rt.session("b").unwrap(), src.clone(), 2 << 20)
        .unwrap();
    let b = pb.symbol_catalog(&hb, "b", &c).unwrap().unwrap();
    assert_eq!(
        b.stream("new_name", 100, &c, |_, _| Ok(())).unwrap().total,
        0
    );
    pb.release(&hb, Some("b"), "close");
    assert!(matches!(
        b.stream("", 100, &c, |_, _| panic!()),
        Err(Error::Stale)
    ));
    let (pc, hc) = rust
        .bind_with_files(rt.session("c").unwrap(), src, 2 << 20)
        .unwrap();
    let fresh_c = pc.symbol_catalog(&hc, "c", &c).unwrap().unwrap();
    rt.revoke();
    assert!(fresh_c.stream("", 100, &c, |_, _| panic!()).is_err());
    assert!(b.stream("", 100, &c, |_, _| panic!()).is_err());
}
#[test]
fn only_proven_rust_payloads_authorize_symbol_visits() {
    use std::sync::atomic::{AtomicBool, Ordering};
    const MARKER: &str = "rust:local-declaration-section:v1";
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
                        assert_eq!(bytes, b"\x01RSY1");
                        Ok(())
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
