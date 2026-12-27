use hyper_lsp_core::{editor::*, shared::Runtime, *};
use hyper_rust_lsp::core::SharedRust;
use std::sync::Arc;
const ROOT: &str = "file:///example/";
const LIB: &str = "file:///example/src/lib.rs";
const API: &str = "file:///example/src/api.rs";
fn saved(uri: &str, text: &str) -> Change {
    Change::Saved {
        uri: uri.into(),
        text: text.into(),
    }
}
fn setup(code: &str) -> (Runtime, SharedRust) {
    let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "demo", 2 << 20).unwrap();
    rt.apply(&[
        saved("file:///example/Cargo.toml", "[package]\nname='demo'"),
        saved(LIB, code),
        saved(API, "pub fn add(a:i32,b:i32)->i32 {a+b}"),
    ])
    .unwrap();
    (rt, rust)
}
fn doc() -> Option<Document> {
    Some(Document {
        uri: LIB.into(),
        version: 1,
    })
}
fn pos(character: u32) -> Position {
    Position { line: 1, character }
}
#[test]
fn hover_follows_definition_and_expires() {
    let (rt, rust) = setup("mod api;\nfn f(){api::add(1,2);}");
    let (p, h) = rust.connect("a", 65536).unwrap();
    let e = Editor::new(&h, "a", &|| 1, Some(&p));
    let c = Cancellation::default();
    let page = e.run(e.query("h", doc(), Action::Hover(pos(13)), 10), &c);
    assert_eq!(page.status, Status::Ok);
    assert!(
        matches!(&page.items[..],[Entry::Hover{source,signature,..}] if source.document.uri==API && signature.contains("add(a:i32,b:i32)"))
    );
    assert_eq!(rust.parses(), 2);
    rt.apply(&[saved(API, "pub fn renamed(){}")]).unwrap();
    assert_eq!(e.revalidate(&page, &c), Err(Status::Stale));
    let changed = e.run(e.query("new", doc(), Action::Hover(pos(13)), 10), &c);
    assert!(changed.items.is_empty());
    assert_eq!(rust.parses(), 3);
}
#[test]
fn alias_hover_crosses_crates_but_does_not_choose_unknown_cfg() {
    let rt = Runtime::new("w", ROOT, Arc::new(Budget::new(8 << 20))).unwrap();
    let rust = SharedRust::install(&rt, ROOT, "pair_api", 2 << 20).unwrap();
    macro_rules! file {
        ($p:literal) => {
            saved(
                &format!("{ROOT}{}", $p),
                include_str!(concat!("../fixtures/pair/", $p)),
            )
        };
    }
    rt.apply(&[
        file!("Cargo.toml"),
        file!("api/Cargo.toml"),
        file!("api/src/lib.rs"),
        file!("api/src/model.rs"),
        file!("app/Cargo.toml"),
        file!("app/src/main.rs"),
    ])
    .unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    let e = Editor::new(&h, "a", &|| 1, Some(&p));
    let c = Cancellation::default();
    let ask = |line, character| {
        e.query(
            "hover",
            Some(Document {
                uri: format!("{ROOT}app/src/main.rs"),
                version: 1,
            }),
            Action::Hover(Position { line, character }),
            10,
        )
    };
    let page = e.run(ask(2, 14), &c);
    assert_eq!(page.status, Status::Ok);
    assert!(
        matches!(&page.items[..],[Entry::Hover{source,declaration,..}] if source.document.uri==format!("{ROOT}api/src/model.rs") && declaration.start.character==11 && declaration.end.character==16)
    );
    let unknown = e.run(ask(8, 12), &c);
    assert_eq!(unknown.status, Status::Partial);
    assert!(unknown.items.is_empty());
    c.cancel();
    assert_eq!(e.run(ask(2, 14), &c).status, Status::Cancelled);
    assert_eq!(rust.parses(), 3);
}
#[test]
fn signature_tracks_nested_arguments_and_utf16() {
    let (_, rust) = setup("mod api;\nfn f(){/*😀*/api::add((1,2).0, 3);}");
    let (p, h) = rust.connect("a", 65536).unwrap();
    let e = Editor::new(&h, "a", &|| 1, Some(&p));
    for (i, arg) in [(25, 0), (31, 1)] {
        let page = e.run(
            e.query("s", doc(), Action::SignatureHelp(pos(i)), 10),
            &Cancellation::default(),
        );
        assert_eq!(page.status, Status::Ok);
        assert!(
            matches!(&page.items[..],[Entry::SignatureHelp{signatures,active_parameter:Some(n),..}] if *n==arg && signatures[0].contains("add(a:i32,b:i32)"))
        );
    }
    assert_eq!(rust.parses(), 2);
}
#[test]
fn syntax_diagnostic_never_claims_semantic_coverage() {
    let code = "fn f(){\r\n    let x = 3\r\n    let y = x;\r\n}";
    let (_rt, rust) = setup(code);
    let (p, h) = rust.connect("a", 65536).unwrap();
    let e = Editor::new(&h, "a", &|| 1, Some(&p));
    let c = Cancellation::default();
    let ask = |op| e.run(e.query("d", doc(), op, 10), &c);
    let page = ask(Action::Diagnostics(hyper_lsp_core::editor::Scope::File));
    assert_eq!(page.status, Status::Partial);
    let [
        Entry::Diagnostic {
            id,
            location,
            fix_ids,
            ..
        },
    ] = page.items.as_slice()
    else {
        panic!("expected parser diagnostic")
    };
    assert_eq!(fix_ids.len(), 1);
    let act = ask(Action::CodeActions {
        diagnostic_id: id.clone(),
        range: location.range,
    });
    let [Entry::CodeAction { edits, .. }] = act.items.as_slice() else {
        panic!("expected a syntax repair")
    };
    assert_eq!(
        apply_edits(code, edits).unwrap(),
        code.replace("3\r", "3;\r")
    );
    assert!(
        ask(Action::CodeActions {
            diagnostic_id: "wrong".into(),
            range: location.range
        })
        .items
        .is_empty()
    );
}

#[test]
fn malformed_or_clean_rust_never_gets_an_unverified_edit() {
    for code in [
        "fn f(){let a = 1;}",
        "fn f(){let a = ;}",
        "fn f(){let x = 1 // keep\nlet y=x;}",
    ] {
        let (_rt, rust) = setup(code);
        let (p, h) = rust.connect("a", 65536).unwrap();
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let page = e.run(
            e.query(
                "d",
                doc(),
                Action::Diagnostics(hyper_lsp_core::editor::Scope::File),
                10,
            ),
            &Cancellation::default(),
        );
        assert_eq!(page.status, Status::Partial);
        assert!(!page.complete);
        assert_eq!(page.items.len(), usize::from(!code.contains("1;}")));
        for item in page.items {
            assert!(matches!(item,Entry::Diagnostic{fix_ids,..} if fix_ids.is_empty()));
        }
    }
}

#[test]
fn completion_pages_filter_private_names_and_replace_prefix() {
    let (rt, rust) = setup("mod api;\nfn f(){api::ad();}");
    rt.apply(&[saved(API, "pub fn add(){} fn admin(){} pub fn adapt(){}")])
        .unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    let e = Editor::new(&h, "a", &|| 1, Some(&p));
    let c = Cancellation::default();
    let mut ticket = Some(e.query(
        "c",
        doc(),
        Action::Completion {
            position: pos(14),
            trigger: None,
        },
        1,
    ));
    let mut names = vec![];
    while let Some(t) = ticket {
        let page = e.run(t, &c);
        assert_eq!(page.status, Status::Partial);
        let [Entry::Completion { replace, label, .. }] = page.items.as_slice() else {
            panic!("missing completion")
        };
        assert_eq!(replace.expected, "ad");
        assert_eq!(
            replace.range,
            Range {
                start: pos(12),
                end: pos(14)
            }
        );
        names.push(label.clone());
        ticket = page.next;
    }
    assert_eq!(names, ["adapt", "add"]);
    assert_eq!(rust.parses(), 2);
}

#[test]
fn format_preserves_unselected_text_macros_and_strings() {
    let code = "fn f(){let before=1;\r\nlet item=\"x=y\"; m!(a=b);\r\nlet after=2;}";
    let (_rt, rust) = setup(code);
    let (p, h) = rust.connect("a", 65536).unwrap();
    let e = Editor::new(&h, "a", &|| 1, Some(&p));
    let selection = Some(Range {
        start: pos(0),
        end: pos(23),
    });
    let page = e.run(
        e.query(
            "f",
            doc(),
            Action::Format {
                selection,
                newline: "\r\n".into(),
                style: "default".into(),
            },
            10,
        ),
        &Cancellation::default(),
    );
    assert_eq!(page.status, Status::Ok);
    let [Entry::Format { edits, .. }] = page.items.as_slice() else {
        panic!("expected format edits")
    };
    assert_eq!(
        apply_edits(code, edits).unwrap(),
        code.replace("item=", "item = ")
    );
}

#[test]
fn format_call_separators_preserves_nested_syntax_and_is_idempotent() {
    let input =
        "fn f(){let s=outer(inner(1 ,2),\"😀,x\",m!(x,y),|a,b|a+b,);\r\nx.call(1,\r\n 2,  3);}";
    let expected =
        "fn f(){let s = outer(inner(1, 2), \"😀,x\", m!(x,y), |a,b|a+b,);\r\nx.call(1,\r\n 2, 3);}";
    for code in [input, expected] {
        let (_rt, rust) = setup(code);
        let (p, h) = rust.connect("a", 65536).unwrap();
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let page = e.run(
            e.query(
                "f",
                doc(),
                Action::Format {
                    selection: None,
                    newline: "\r\n".into(),
                    style: "default".into(),
                },
                10,
            ),
            &Cancellation::default(),
        );
        let [Entry::Format { edits, .. }] = page.items.as_slice() else {
            panic!()
        };
        assert_eq!(apply_edits(code, edits).unwrap(), expected);
        if code == expected {
            assert!(edits.is_empty());
        }
    }
}

#[test]
fn child_completion_uses_only_the_unique_visible_import() {
    for (imports, expected) in [
        ("use super::*;", true),
        ("", false),
        ("use super::*; use remote::*;", false),
        ("#[cfg(unknown)] use super::*;", false),
        ("use super::*; pub fn collect_rows(){}", true),
    ] {
        let source = format!("fn collect_rows(){{}} mod child {{ {imports}\nfn f(){{col();}} }}");
        let (_rt, rust) = setup(&source);
        let (p, h) = rust.connect("a", 65536).unwrap();
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let page = e.run(
            e.query(
                "c",
                doc(),
                Action::Completion {
                    position: pos(10),
                    trigger: None,
                },
                10,
            ),
            &Cancellation::default(),
        );
        assert_eq!(page.status, Status::Partial);
        let hits: Vec<_> = page
            .items
            .iter()
            .filter_map(|entry| match entry {
                Entry::Completion {
                    label,
                    qualified_name,
                    ..
                } if label == "collect_rows" => Some(qualified_name),
                _ => None,
            })
            .collect();
        assert_eq!(hits.len(), usize::from(expected), "{imports}");
        if imports.contains("fn collect_rows") {
            assert!(hits[0].contains("::child::"));
        }
    }
}

#[test]
fn cross_module_generic_call_displays_only_explicit_type_arguments() {
    for (args, annotation, expected) in [
        (
            "::<Vec<u8>, Result<u16, String>>",
            Some("[T = Vec<u8>, E = Result<u16, String>]"),
            Status::Ok,
        ),
        (
            " /* nested /* ::<_> */ */ ::<u8, u16>",
            Some("[T = u8, E = u16]"),
            Status::Ok,
        ),
        (
            " // comment 😀\r\n::<u8, u16>",
            Some("[T = u8, E = u16]"),
            Status::Ok,
        ),
        (" /* note */ ::<_, u16>", None, Status::Partial),
        (" /* note */ ::<make!(), u16>", None, Status::Partial),
        (" /* ::<_, _> */ ", None, Status::Ok),
        ("::<Vec<u8>, _>", None, Status::Partial),
        ("::<Vec<_>, u16>", None, Status::Partial),
        ("::<generated!(), u16>", None, Status::Partial),
        ("::<u8>", None, Status::Partial),
        ("", None, Status::Ok),
    ] {
        let call = format!("fn f(){{/*😀*/api::choose{args}(first(), second());}}");
        let code = format!("mod api;\r\n{call}");
        let (rt, rust) = setup(&code);
        rt.apply(&[saved(
            API,
            "pub fn choose<T: Clone, E>(value: T, other: E) -> Result<T,E> { Ok(value) }",
        )])
        .unwrap();
        let (p, h) = rust.connect("a", 65536).unwrap();
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let at = |needle: &str| position(&code, code.find(needle).unwrap()).unwrap();
        for action in [
            Action::Hover(at("choose")),
            Action::SignatureHelp(at("second")),
        ] {
            let page = e.run(
                e.query("generic", doc(), action, 10),
                &Cancellation::default(),
            );
            assert_eq!(page.status, expected, "{args}");
            let signature = match page.items.as_slice() {
                [
                    Entry::Hover {
                        signature, source, ..
                    },
                ] => {
                    assert_eq!(source.document.uri, API);
                    signature
                }
                [
                    Entry::SignatureHelp {
                        signatures,
                        active_parameter: Some(1),
                        ..
                    },
                ] => &signatures[0],
                _ => panic!("missing call information {args}"),
            };
            assert!(signature.contains("choose<T: Clone, E>"));
            if let Some(note) = annotation {
                assert!(signature.ends_with(note), "{signature}");
            } else {
                assert!(!signature.contains("[T ="));
            }
        }
    }
}

#[test]
fn return_shape_diagnostics_page_without_guessing_types() {
    let code = "fn a(){/*😀*/ true}\r\nfn b()->(i32,i32){(1,2,3)}\r\nfn c()->(){return 42;}\r\nfn d()->(i32,){return;}";
    let (_rt, rust) = setup(code);
    let (p, h) = rust.connect("a", 65536).unwrap();
    let e = Editor::new(&h, "a", &|| 1, Some(&p));
    for scope in [Scope::File, Scope::Affected(vec![doc().unwrap()])] {
        let file = matches!(scope, Scope::File);
        let mut ticket = Some(e.query(
            "return",
            if file { doc() } else { None },
            Action::Diagnostics(scope),
            2,
        ));
        let mut ranges = vec![];
        while let Some(t) = ticket {
            let page = e.run(t, &Cancellation::default());
            assert_eq!(page.status, Status::Partial);
            assert!(!page.complete);
            for item in page.items {
                let Entry::Diagnostic {
                    rule,
                    location,
                    fix_ids,
                    ..
                } = item
                else {
                    panic!()
                };
                assert_eq!(rule, "rust.return-shape");
                assert!(fix_ids.is_empty());
                ranges.push(location.range);
            }
            ticket = page.next;
        }
        assert_eq!(ranges.len(), 4);
        for (r, expected) in ranges.iter().zip(["true", "(1,2,3)", "42", "return"]) {
            assert_eq!(
                &code[byte_offset(code, r.start).unwrap()..byte_offset(code, r.end).unwrap()],
                expected
            );
        }
    }
    assert_eq!(rust.parses(), 1);
}

#[test]
fn return_shape_ignores_unproven_and_valid_bodies() {
    let code = "fn good(){42;} fn pair()->(u8,u8){(1,2)} fn f()->Alias{1}
 #[cfg(unknown)] fn conditional(){1} fn expansion(){other!()}
 fn nested(){let _=||{return true;};} fn diverges()->(i32,){loop{}}
 fn argument(){call(42)} fn attrs(){#[cfg(other)] return true;}";
    let (_rt, rust) = setup(code);
    let (p, h) = rust.connect("a", 65536).unwrap();
    let e = Editor::new(&h, "a", &|| 1, Some(&p));
    let page = e.run(
        e.query("clean", doc(), Action::Diagnostics(Scope::File), 1),
        &Cancellation::default(),
    );
    assert_eq!(page.status, Status::Partial);
    assert!(page.items.is_empty());
}

#[test]
fn fields_require_a_proven_local_receiver() {
    for (body, valid) in [
        ("fn f(x:&Model){x.na}", true),
        ("fn f(x:&Model){send(&x.na.clone());}", true),
        ("fn f(x:Model){let y = (x.na, 1);}", true),
        ("fn f(x:Model){if let Some(x)=other() && x.na {}}", false),
        ("fn f(x:Model){call(|x| x.na);}", false),
        ("fn f(x:Model){match other(){Some(x)=>x.na,_=>0}}", false),
        ("fn f(){let x:Model=make();let _=x.na;}", true),
        ("fn f(){let x=Model{name:1,native:2};x.na}", true),
        ("fn f(x:Model){let x=make();x.na}", false),
        ("fn f(x:Model){let (x,)=make();x.na}", false),
        ("fn f(x:Model){let _=|x| x.na;}", false),
        ("fn f<Model>(x:Model){x.na}", false),
        ("fn f(x:&dyn Trait){x.na}", false),
        ("fn f(x:Model){#[cfg(test)] let x=make();x.na}", false),
        ("fn f(x:Model){use elsewhere::Model;x.na}", false),
        ("fn f(x:Model){shadow!();x.na}", false),
    ] {
        let code = format!(
            "struct Model{{name:u8,native:u8,#[cfg(other)] nascent:u8}} struct Other{{nasty:u8}}\n{body}"
        );
        let (_rt, rust) = setup(&code);
        let (p, h) = rust.connect("a", 65536).unwrap();
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let mut ticket = Some(e.query(
            "fields",
            doc(),
            Action::Completion {
                position: pos((body.find(".na").unwrap() + 3) as u32),
                trigger: None,
            },
            1,
        ));
        let mut labels = vec![];
        while let Some(t) = ticket {
            let page = e.run(t, &Cancellation::default());
            assert_eq!(page.status, Status::Partial, "{body}");
            for item in page.items {
                let Entry::Completion {
                    label,
                    replace,
                    kind,
                    ..
                } = item
                else {
                    panic!()
                };
                assert_eq!(kind, "field");
                assert_eq!(replace.expected, "na");
                labels.push(label);
            }
            ticket = page.next;
        }
        if valid {
            assert_eq!(labels, ["name", "native"], "{body}");
        } else {
            assert!(labels.is_empty(), "{body}");
        }
        assert_eq!(rust.parses(), 1);
    }
}

#[test]
fn explicit_module_fields_require_visible_authorized_unique_struct() {
    let model =
        "pub struct Model{pub name:u8,nasty:u8,pub(super) narrow:u8,#[cfg(other)] pub native:u8}";
    for (module, api, body, valid) in [
        ("mod api;", model, "fn f(x:&crate::api::Model){x.na}", true),
        (
            "mod api;",
            model,
            "fn f(){let x:self::api::Model=make();x.na}",
            true,
        ),
        (
            "mod api;",
            model,
            "fn f(x:crate::api::Model){let x=other();x.na}",
            false,
        ),
        ("mod api;", model, "fn f(x:other::Model){x.na}", false),
        (
            "mod api;",
            "struct Model{pub name:u8}",
            "fn f(x:crate::api::Model){x.na}",
            false,
        ),
        (
            "mod api;",
            "pub struct Model{pub name:u8} pub struct Model{pub nasty:u8}",
            "fn f(x:crate::api::Model){x.na}",
            false,
        ),
        (
            "#[cfg(other)] mod api;",
            model,
            "fn f(x:crate::api::Model){x.na}",
            false,
        ),
        ("", model, "fn f(x:crate::api::Model){x.na}", false),
    ] {
        let (rt, rust) = setup(&format!("{module} struct Model{{nasty:u8}}\n{body}"));
        rt.apply(&[saved(API, api)]).unwrap();
        let (p, h) = rust.connect("a", 65536).unwrap();
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let query = || {
            e.query(
                "fields",
                doc(),
                Action::Completion {
                    position: pos((body.find(".na").unwrap() + 3) as u32),
                    trigger: None,
                },
                10,
            )
        };
        let page = e.run(query(), &Cancellation::default());
        assert_eq!(page.status, Status::Partial);
        if valid {
            let [Entry::Completion { label, replace, .. }] = page.items.as_slice() else {
                panic!("{body}")
            };
            assert_eq!(label, "name");
            assert_eq!(replace.expected, "na");
            let ticket = query();
            rt.revoke();
            assert!(e.run(ticket, &Cancellation::default()).items.is_empty());
        } else {
            assert!(page.items.is_empty(), "{body}");
        }
    }
}

#[test]
fn sibling_receiver_binds_at_crate_root_not_caller() {
    let body = "mod api {pub struct Model{pub nasty:u8}}\nfn f(x:&crate::api::Model){x.na}";
    for (root, valid) in [
        ("mod api;mod caller;", true),
        ("#[cfg(unknown)] mod api;mod caller;", false),
        ("mod caller;", false),
    ] {
        let (rt, rust) = setup(root);
        let caller = "file:///example/src/caller.rs";
        rt.apply(&[
            saved(caller, body),
            saved(API, "pub struct Model{pub name:u8,native:u8}"),
        ])
        .unwrap();
        let (p, h) = rust.connect("a", 65536).unwrap();
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let page = e.run(
            e.query(
                "sibling",
                Some(Document {
                    uri: caller.into(),
                    version: 1,
                }),
                Action::Completion {
                    position: pos((body.lines().nth(1).unwrap().find(".na").unwrap() + 3) as u32),
                    trigger: None,
                },
                10,
            ),
            &Cancellation::default(),
        );
        assert_eq!(page.status, Status::Partial);
        if valid {
            assert!(matches!(page.items.as_slice(),[Entry::Completion{label,..}] if label=="name"));
        } else {
            assert!(page.items.is_empty());
        }
    }
}

#[test]
fn bare_dot_completion_only_repairs_one_proven_receiver() {
    for (body, valid) in [
        ("fn f(x:&Model){/*😀*/ x.}", true),
        ("fn f(){let x:Model=make();send(x.);}", true),
        ("fn f(x:Model){let x=make();x.}", false),
        ("fn f(x:Model){let _=|x| x.;}", false),
        ("fn f(x:Model){show!(x.);}", false),
        ("fn f(x:Model){/* x. */}", false),
        ("fn f(x:Model){let _=\"x.\";}", false),
        ("fn f(x:Model){x..end}", false),
        ("fn f(x:Model){x.;let z=;}", false),
    ] {
        let code = format!("struct Model{{name:u8,native:u8,#[cfg(other)] hidden:u8}}\r\n{body}");
        let (_rt, rust) = setup(&code);
        let (p, h) = rust.connect("a", 65536).unwrap();
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let caret = pos(body[..body.find("x.").unwrap() + 2].encode_utf16().count() as u32);
        let mut ticket = Some(e.query(
            "dot",
            doc(),
            Action::Completion {
                position: caret,
                trigger: Some('.'),
            },
            1,
        ));
        let mut labels = vec![];
        while let Some(t) = ticket {
            let page = e.run(t, &Cancellation::default());
            assert_eq!(page.status, Status::Partial, "{body}");
            for entry in page.items {
                let Entry::Completion { label, replace, .. } = entry else {
                    panic!()
                };
                assert_eq!(
                    replace.range,
                    Range {
                        start: caret,
                        end: caret
                    }
                );
                assert_eq!(replace.expected, "");
                assert_eq!(replace.insert, label);
                labels.push(label);
            }
            ticket = page.next;
        }
        if valid {
            assert_eq!(labels, ["name", "native"], "{body}");
            assert_eq!(rust.parses(), 2);
            let diagnostics = e.run(
                e.query("syntax", doc(), Action::Diagnostics(Scope::File), 10),
                &Cancellation::default(),
            );
            assert_eq!(diagnostics.items.len(), 1);
            assert_eq!(rust.parses(), 2);
        } else {
            assert!(labels.is_empty(), "{body}");
        }
    }
}

#[test]
fn bare_dot_draft_is_session_scoped_and_expires() {
    let (rt, rust) = setup("struct Model{saved:u8}\nfn f(x:Model){x.}");
    let (p, h) = rust.connect("a", 65536).unwrap();
    let (other, clean) = rust.connect("b", 65536).unwrap();
    let draft = Document {
        uri: LIB.into(),
        version: 2,
    };
    rt.apply(&[Change::Edit {
        session: "a".into(),
        document: draft.clone(),
        text: "struct Model{draft:u8,extra:u8}\nfn f(x:Model){x.}".into(),
    }])
    .unwrap();
    let a = Editor::new(&h, "a", &|| 1, Some(&p));
    let b = Editor::new(&clean, "b", &|| 1, Some(&other));
    let action = || Action::Completion {
        position: pos(16),
        trigger: Some('.'),
    };
    let c = Cancellation::default();
    let page = a.run(a.query("draft", Some(draft), action(), 1), &c);
    assert!(matches!(page.items.as_slice(),[Entry::Completion{label,..}] if label=="draft"));
    let base = b.run(b.query("base", doc(), action(), 1), &c);
    assert!(matches!(base.items.as_slice(),[Entry::Completion{label,..}] if label=="saved"));
    rt.revoke();
    assert!(a.run(page.next.unwrap(), &c).items.is_empty());
}

#[test]
fn bare_dot_to_definition_and_diagnostics_on_the_applied_edit() {
    use hyper_lsp_core::hosted::Hosted;
    let code = "struct Model{name:u8}\r\nfn read(x:&Model)->u8{/*😀*/x.}";
    let (rt, rust) = setup(code);
    let (p, h) = rust.connect("a", 65536).unwrap();
    let e = Editor::new(&h, "a", &|| 1, Some(&p));
    let c = Cancellation::default();
    let caret = position(code, code.rfind('.').unwrap() + 1).unwrap();
    let first = e.run(
        e.query(
            "dot",
            doc(),
            Action::Completion {
                position: caret,
                trigger: Some('.'),
            },
            5,
        ),
        &c,
    );
    assert_eq!(first.status, Status::Partial);
    let [Entry::Completion { replace, .. }] = first.items.as_slice() else {
        panic!("no unique field")
    };
    let start = byte_offset(code, replace.range.start).unwrap();
    let end = byte_offset(code, replace.range.end).unwrap();
    assert_eq!(&code[start..end], replace.expected);
    assert_eq!(replace.insert, "name");
    let mut applied = code.to_owned();
    applied.replace_range(start..end, &replace.insert);
    let updated = Document {
        uri: LIB.into(),
        version: 2,
    };
    rt.apply(&[Change::Edit {
        session: "a".into(),
        document: updated.clone(),
        text: applied.into(),
    }])
    .unwrap();
    assert_eq!(e.revalidate(&first, &c), Err(Status::Stale));
    let diagnostics = e.run(
        e.query(
            "after",
            Some(updated.clone()),
            Action::Diagnostics(Scope::File),
            5,
        ),
        &c,
    );
    assert_eq!(diagnostics.status, Status::Partial);
    assert!(diagnostics.items.is_empty());
    let r:Request=serde_json::from_value(serde_json::json!({"contract":"H1","requestId":"go","workspaceId":"w","sessionId":"a","revision":h.revision(),"document":{"uri":LIB,"version":2},"operation":"definition","position":caret})).unwrap();
    let page = collect(&p, &h, &r, &c);
    let hit = page.direct(&r).expect("field definition after completion");
    assert_eq!(hit.uri, LIB);
    assert_eq!(hit.name, "name");
    assert_eq!(
        hit.range.start,
        Position {
            line: 0,
            character: 13
        }
    );
    let hosted = Hosted::new(&h, "a", &|| 1, Some(&p));
    let structure = hosted.structure(&hosted.query("outline", updated, None, 10), &c);
    assert!(
        structure
            .items
            .iter()
            .any(|row| row.name == "name" && row.selection == hit.range)
    );
    assert_eq!(rust.parses(), 3);
}

#[test]
fn crate_visible_record_preserves_rust_field_names_and_checks_helper_scope() {
    let imports = "use serde::{Deserialize, Serialize};";
    let attrs = r#"#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "camelCase")]"#;
    let model = "pub(crate) struct Record {pub key_id:u32, pub(crate) key_code:u8, key_private:u8, pub(self) key_self:u8, #[cfg(other)] pub key_flag:u8}";
    let caller = "file:///example/src/caller.rs";
    let body = "fn lookup(record:&crate::api::Record){\nlet value=record.key.as_ref();}";
    for (source, valid) in [
        (format!("{imports}{attrs}{model}"), true),
        (model.to_string(), true),
        (format!("{attrs}{model}"), false),
        (
            format!("{imports} use unknown::attr as serde;{attrs}{model}"),
            false,
        ),
        (format!("{imports} opaque!();{attrs}{model}"), false),
        (
            format!("{imports} {attrs} #[serde(default)] {model}"),
            false,
        ),
        (
            format!("{imports} #[serde(rename_all=\"camelCase\")] {model}"),
            false,
        ),
        (
            format!("use other::{{Deserialize,Serialize}};{attrs}{model}"),
            false,
        ),
        (format!("{imports} use other::*;{attrs}{model}"), false),
        (format!("{imports} mod serde{{}} {attrs}{model}"), false),
        (format!("{imports} #[unknown] {attrs}{model}"), false),
        (
            format!("{imports} #[derive(Unknown)] {attrs}{model}"),
            false,
        ),
        (
            format!("{imports} #[derive(Serialize)] #[serde(flatten)] {model}"),
            false,
        ),
        (format!("{imports} #[cfg(maybe)] {attrs}{model}"), false),
        (
            format!("{imports} {attrs}{model} pub struct Record{{pub key_bad:u8}}"),
            false,
        ),
        (
            format!("{imports}{attrs}struct Record{{pub key_id:u8}}"),
            false,
        ),
    ] {
        let (rt, rust) = setup("mod api;mod caller;");
        rt.apply(&[saved(caller, body), saved(API, &source)])
            .unwrap();
        let (p, h) = rust.connect("a", 65536).unwrap();
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let page = e.run(
            e.query(
                "visible",
                Some(Document {
                    uri: caller.into(),
                    version: 1,
                }),
                Action::Completion {
                    position: pos(20),
                    trigger: None,
                },
                10,
            ),
            &Cancellation::default(),
        );
        assert_eq!(page.status, Status::Partial);
        let labels: Vec<_> = page
            .items
            .iter()
            .map(|entry| {
                let Entry::Completion { label, replace, .. } = entry else {
                    panic!()
                };
                assert_eq!(replace.expected, "key");
                label.as_str()
            })
            .collect();
        if valid {
            assert_eq!(labels, ["key_code", "key_id"], "{source}");
        } else {
            assert!(labels.is_empty(), "{source}");
        }
    }
}

#[test]
fn sibling_dot_edit_survives_method_suffix_and_navigates_to_the_field() {
    let caller = "file:///example/src/caller.rs";
    let model = r#"use serde::{Serialize,Deserialize};
#[derive(Clone,Serialize,Deserialize)]
#[serde(rename_all="camelCase")]
pub(crate) struct Record {pub key_id:Option<String>,pub category:String,private:u8,#[cfg(other)] pub hidden:u8}"#;
    for (expr, name) in [
        ("let v=r..as_deref().ok_or(())?;", "key_id"),
        ("send(&r.);", "category"),
    ] {
        let (rt, rust) = setup("mod api;mod caller;");
        let source =
            format!("//! Module docs\nfn f(r:&crate::api::Record){{\r\n/*😀*/ {expr}\r\n}}");
        rt.apply(&[saved(API, model), saved(caller, &source)])
            .unwrap();
        let (p, h) = rust.connect("a", 65536).unwrap();
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let c = Cancellation::default();
        let at = source.find("r.").unwrap() + 2;
        let caret = position(&source, at).unwrap();
        let doc = |version| Document {
            uri: caller.into(),
            version,
        };
        let mut ticket = Some(e.query(
            "dot",
            Some(doc(1)),
            Action::Completion {
                position: caret,
                trigger: Some('.'),
            },
            1,
        ));
        let mut labels = vec![];
        let mut applied = source.clone();
        while let Some(t) = ticket {
            let page = e.run(t, &c);
            assert_eq!(page.status, Status::Partial);
            for item in page.items {
                let Entry::Completion { label, replace, .. } = item else {
                    panic!()
                };
                assert_eq!(
                    replace.range,
                    Range {
                        start: caret,
                        end: caret
                    }
                );
                assert!(replace.expected.is_empty());
                if label == name {
                    applied.insert_str(at, &replace.insert);
                }
                labels.push(label);
            }
            ticket = page.next;
        }
        assert_eq!(labels, ["category", "key_id"], "{expr}");
        assert_eq!(applied, source.replacen("r.", &format!("r.{name}"), 1));
        rt.apply(&[Change::Edit {
            session: "a".into(),
            document: doc(2),
            text: applied.into(),
        }])
        .unwrap();
        let r:Request=serde_json::from_value(serde_json::json!({"contract":"H1","requestId":"go","workspaceId":"w","sessionId":"a","revision":h.revision(),"document":{"uri":caller,"version":2},"operation":"definition","position":caret})).unwrap();
        let page = collect(&p, &h, &r, &c);
        let hit = page.direct(&r).expect("unique field");
        assert_eq!(hit.uri, API);
        assert_eq!(
            hit.range.start,
            position(model, model.find(name).unwrap()).unwrap()
        );
    }
}

#[test]
fn child_dot_needs_authorized_unambiguous_module_and_current_ticket() {
    for (module, valid) in [
        ("mod api;", true),
        ("", false),
        ("#[cfg(other)] mod api;", false),
    ] {
        let code = format!("{module}\nfn f(x:&self::api::Model){{send(x.);}}");
        let (rt, rust) = setup(&code);
        rt.apply(&[saved(
            API,
            "pub struct Model{pub one:u8, pub two:u8, hidden:u8}",
        )])
        .unwrap();
        let (p, h) = rust.connect("a", 65536).unwrap();
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let c = Cancellation::default();
        let page = e.run(
            e.query(
                "dot",
                doc(),
                Action::Completion {
                    position: position(&code, code.find("x.").unwrap() + 2).unwrap(),
                    trigger: Some('.'),
                },
                1,
            ),
            &c,
        );
        assert_eq!(page.status, Status::Partial);
        if valid {
            assert!(matches!(page.items.as_slice(),[Entry::Completion{label,..}] if label=="one"));
            rt.revoke();
            assert!(e.run(page.next.unwrap(), &c).items.is_empty());
        } else {
            assert!(page.items.is_empty());
        }
    }
}

#[test]
fn literal_docs_do_not_suppress_proven_returns_or_reuse_stale_diagnostics() {
    let code = "//! file docs 😀\r\n/// typed docs\r\nfn first(){/*😀*/ true}\r\n#[doc = \"docs\"]\r\nfn second()->(u8,){return \"x//y\";}\r\n#[cfg(other)] fn conditional(){true}\r\n#[doc = include_str!(\"absent\")] fn opaque(){false}\r\n#[unknown] fn generated(){1}\r\nfn ok(){let _ = \"return 1;\";}";
    let (rt, rust) = setup(code);
    let (p, h) = rust.connect("a", 65536).unwrap();
    let e = Editor::new(&h, "a", &|| 1, Some(&p));
    let c = Cancellation::default();
    let ask = || e.query("doc", doc(), Action::Diagnostics(Scope::File), 1);
    let first = e.run(ask(), &c);
    assert_eq!(first.status, Status::Partial);
    let verify = |items: &[Entry], expected: &str| {
        let [
            Entry::Diagnostic {
                rule,
                location,
                fix_ids,
                ..
            },
        ] = items
        else {
            panic!("missing documented return diagnostic");
        };
        assert_eq!(rule, "rust.return-shape");
        assert!(fix_ids.is_empty());
        let range = location.range;
        assert_eq!(
            &code[byte_offset(code, range.start).unwrap()..byte_offset(code, range.end).unwrap()],
            expected
        );
    };
    verify(&first.items, "true");
    let second = e.run(first.next.unwrap(), &c);
    verify(&second.items, "\"x//y\"");
    assert!(second.next.is_none());
    assert_eq!(rust.parses(), 1);
    let old = e.run(ask(), &c).next.unwrap();
    rt.apply(&[Change::Edit {
        session: "a".into(),
        document: Document {
            version: 2,
            ..doc().unwrap()
        },
        text: "//! docs\nfn first(){}".into(),
    }])
    .unwrap();
    assert_eq!(e.revalidate(&second, &c), Err(Status::Stale));
    rt.apply(&[Change::Close {
        session: "a".into(),
        uri: LIB.into(),
    }])
    .unwrap();
    assert_eq!(e.run(old, &c).status, Status::Stale);
    let current = e.run(ask(), &c);
    verify(&current.items, "true");
    rt.revoke();
    assert!(e.run(current.next.unwrap(), &c).items.is_empty());
}

#[test]
fn inner_cfg_or_computed_docs_still_block_return_diagnostics() {
    for prefix in ["#![cfg(unknown)]", "#![doc = include_str!(\"absent\")]"] {
        let (_rt, rust) = setup(&format!("{prefix}\n/// docs\nfn unchecked(){{true}}"));
        let (p, h) = rust.connect("a", 65536).unwrap();
        let e = Editor::new(&h, "a", &|| 1, Some(&p));
        let page = e.run(
            e.query("opaque", doc(), Action::Diagnostics(Scope::File), 10),
            &Cancellation::default(),
        );
        assert_eq!(page.status, Status::Partial);
        assert!(page.items.is_empty());
    }
}

#[test]
fn closure_receivers_shadow_outer_fields_and_methods_only_in_their_body() {
    let code = "mod api;
struct Outer { value: u8 }
impl Outer { fn read(&self) {} }
fn run(x: &Outer) {
    let typed = |x: &crate::api::Inner| { x.read(); x.value };
    let capture = || { x.read(); x.value };
    let inferred = |x| { x.read(); x.value };
    let destructure = |(x, _)| { x.read(); x.value };
    x.read(); sink(x.value);
}";
    let (rt, rust) = setup(code);
    rt.apply(&[saved(
        API,
        "pub struct Inner { pub value: u16 }\nimpl Inner { pub fn read(&self) {} }",
    )])
    .unwrap();
    let (p, h) = rust.connect("a", 65536).unwrap();
    let editor = Editor::new(&h, "a", &|| 1, Some(&p));
    let c = Cancellation::default();
    for (line, target) in [
        (4, Some(API)),
        (5, Some(LIB)),
        (6, None),
        (7, None),
        (8, Some(LIB)),
    ] {
        let row = code.lines().nth(line).unwrap();
        for name in ["read", "value"] {
            let offset = row.find(name).unwrap();
            let at = Position {
                line: line as u32,
                character: offset as u32,
            };
            let page = editor.run(editor.query("h", doc(), Action::Hover(at), 10), &c);
            let uri = match page.items.as_slice() {
                [Entry::Hover { source, .. }] => Some(source.document.uri.as_str()),
                [] => None,
                _ => panic!("unexpected hover"),
            };
            assert_eq!(uri, target, "{line} {name}");
        }
    }
    for (line, expected) in [(4, vec![4]), (5, vec![5, 8])] {
        let row = code.lines().nth(line).unwrap();
        for name in ["read", "value"] {
            let req: Request = serde_json::from_value(serde_json::json!({
                "contract":"H1","workspaceId":"w","sessionId":"a","requestId":"refs",
                "revision":h.revision(),"operation":"references","document":doc(),
                "position":{"line":line,"character":row.find(name).unwrap()},
                "includeDeclaration":false
            }))
            .unwrap();
            let refs = collect(&p, &h, &req, &c);
            let lines: Vec<_> = refs.items.iter().map(|i| i.range.start.line).collect();
            assert_eq!(lines, expected, "{line} {name}");
        }
    }
}
