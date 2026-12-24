use hyper_lsp_core::{Cancellation, LanguageProvider, MemoryHost, Request, Status, collect};
use std::sync::Arc;
#[test]
fn shared_host_definition() {
    assert_local_direct("[package]\nname='demo'");
}
#[test]
fn unrelated_missing_dependency_does_not_hide_local_definition() {
    assert_local_direct("[package]\nname='demo'\n[dependencies]\nremote='1'");
}
fn assert_local_direct(manifest: &str) {
    let files = [
        ("file:///demo/Cargo.toml", manifest),
        ("file:///demo/src/lib.rs", "fn go(){} fn call(){go();}"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), Arc::from(v)))
    .collect();
    let host = Arc::new(MemoryHost::new("file:///demo/", 100_000, 7, files));
    let provider = hyper_rust_lsp::core::create_provider(host, "file:///demo/").unwrap();
    let h = provider.attach("W", serde_json::json!({}), 50_000).unwrap();
    let r:Request=serde_json::from_value(serde_json::json!({"contract":"H1","requestId":"1","workspaceId":"W","sessionId":"s","revision":7,"document":{"uri":"file:///demo/src/lib.rs","version":1},"operation":"definition","position":{"line":0,"character":21}})).unwrap();
    let page = collect(&provider, &h, &r, &Cancellation::default());
    assert_eq!(page.status, Status::Ok);
    assert_eq!(page.direct(&r).unwrap().range.start.character, 3);
}
#[test]
fn foreign_apply_cannot_modify_another_host() {
    use hyper_lsp_core::{Change, Error, Handle};
    let host = Arc::new(MemoryHost::new("file:///demo/", 100, 1, Default::default()));
    let provider = hyper_rust_lsp::core::create_provider(host, "file:///demo/").unwrap();
    let foreign = Handle {
        workspace: "other".into(),
        host: Arc::new(MemoryHost::new(
            "file:///other/",
            100,
            1,
            Default::default(),
        )),
    };
    let change = Change::Saved {
        uri: "file:///other/src/lib.rs".into(),
        text: "fn main(){}".into(),
    };
    assert!(matches!(
        provider.apply(&foreign, &[change]),
        Err(Error::Denied)
    ));
    assert_eq!(foreign.revision(), 1);
}
#[test]
fn sessions_cancel_and_return_shared_lease() {
    use hyper_lsp_core::{Change, Document, Error, HostServices};
    let uri = "file:///demo/src/lib.rs";
    let files = [
        ("file:///demo/Cargo.toml", "[package]\nname='demo'"),
        (uri, "fn go(){} fn call(){go();}"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), Arc::from(v)))
    .collect();
    let host = Arc::new(MemoryHost::new("file:///demo/", 2000, 7, files));
    let provider = hyper_rust_lsp::core::create_provider(host.clone(), "file:///demo/").unwrap();
    assert!(matches!(
        provider.attach("demo", serde_json::Value::Null, 2001),
        Err(Error::BudgetExceeded)
    ));
    let h = provider
        .attach("demo", serde_json::Value::Null, 2000)
        .unwrap();
    let second = provider
        .attach("demo", serde_json::Value::Null, 2000)
        .unwrap();
    let mut r:Request=serde_json::from_value(serde_json::json!({"contract":"H1","requestId":"1","workspaceId":"demo","sessionId":"draft","revision":7,"document":{"uri":uri,"version":1},"operation":"definition","position":{"line":0,"character":21}})).unwrap();
    let token = Cancellation::default();
    provider
        .apply(
            &h,
            &[Change::Edit {
                session: "draft".into(),
                document: Document {
                    uri: uri.into(),
                    version: 2,
                },
                text: "fn hi(){} fn call(){hi();}".into(),
            }],
        )
        .unwrap();
    assert_eq!(collect(&provider, &h, &r, &token).status, Status::Stale);
    r.document.as_mut().unwrap().version = 2;
    assert_eq!(collect(&provider, &h, &r, &token).items[0].name, "hi");
    r.session_id = "other".into();
    r.document.as_mut().unwrap().version = 1;
    assert_eq!(collect(&provider, &second, &r, &token).items[0].name, "go");
    token.cancel();
    assert_eq!(collect(&provider, &h, &r, &token).status, Status::Cancelled);
    provider.release(&h, Some("draft"), "close");
    provider.release(&h, None, "done");
    assert!(host.reserve(1).is_err());
    provider.release(&second, None, "done");
    assert!(host.reserve(2000).is_ok());
}
#[test]
fn identical_edit_still_invalidates_page_cursor() {
    use hyper_lsp_core::{Change, Document};
    let uri = "file:///demo/src/lib.rs";
    let text = "fn a(){} fn b(){}";
    let files = [
        ("file:///demo/Cargo.toml", "[package]\nname='demo'"),
        (uri, text),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), Arc::from(v)))
    .collect();
    let host = Arc::new(MemoryHost::new("file:///demo/", 2000, 7, files));
    let provider = hyper_rust_lsp::core::create_provider(host, "file:///demo/").unwrap();
    let h = provider
        .attach("demo", serde_json::Value::Null, 2000)
        .unwrap();
    let mut r:Request=serde_json::from_value(serde_json::json!({"contract":"H1","requestId":"1","workspaceId":"demo","sessionId":"draft","revision":7,"document":{"uri":uri,"version":1},"operation":"documentSymbol","limit":1})).unwrap();
    let c = Cancellation::default();
    r.cursor = collect(&provider, &h, &r, &c).next_cursor;
    assert!(r.cursor.is_some());
    provider
        .apply(
            &h,
            &[Change::Edit {
                session: "draft".into(),
                document: Document {
                    uri: uri.into(),
                    version: 2,
                },
                text: text.into(),
            }],
        )
        .unwrap();
    r.document.as_mut().unwrap().version = 2;
    r.request_id = "2".into();
    assert_eq!(collect(&provider, &h, &r, &c).status, Status::Stale);
}

#[test]
fn trusted_library_features_are_scoped_and_unknown_is_not_empty() {
    use hyper_rust_lsp::core::{TrustedLibraryTarget, create_provider_with_targets};
    let uri = "file:///demo/src/lib.rs";
    let text = r#"#[cfg(all(windows,feature="fast"))] fn go(){}
#[cfg(all(windows,not(feature="fast")))] fn go(){}
fn call(){go();}"#;
    for (workspace, features, line) in [
        ("unspecified", None, None),
        ("off", Some(Default::default()), Some(1)),
        (
            "on",
            Some(["fast".to_owned()].into_iter().collect()),
            Some(0),
        ),
    ] {
        let files = [
            ("file:///demo/Cargo.toml", "[package]\nname='demo'"),
            (uri, text),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), Arc::from(v)))
        .collect();
        let host = Arc::new(MemoryHost::new("file:///demo/", 4096, 1, files));
        let target = TrustedLibraryTarget {
            source: "test fixture".into(),
            package: "demo".into(),
            library: "demo".into(),
            triple: "x86_64-pc-windows-msvc".into(),
            target_os: "windows".into(),
            windows: true,
            test: true,
            features,
        };
        let p = create_provider_with_targets(host, "file:///demo/", &[target]).unwrap();
        let h = p.attach(workspace, serde_json::Value::Null, 2048).unwrap();
        let request=serde_json::from_value(serde_json::json!({
            "contract":"H1","workspaceId":workspace,"sessionId":"s","requestId":"q","revision":1,
            "document":{"uri":uri,"version":1},"operation":"definition","position":{"line":2,"character":10}
        })).unwrap();
        let page = collect(&p, &h, &request, &Cancellation::default());
        assert_eq!(page.direct(&request).map(|i| i.range.start.line), line);
        if line.is_none() {
            assert_eq!(page.items.len(), 2);
            assert!(
                page.items
                    .iter()
                    .all(|i| i.confidence == hyper_lsp_core::Confidence::Inferred)
            );
        }
        p.release(&h, None, "done");
    }
}
