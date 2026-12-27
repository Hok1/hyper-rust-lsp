use hyper_rust_lsp::create_provider;
use serde_json::json;
fn query(op: &str, line: u32, col: u32) -> serde_json::Value {
    json!({"contract":"H1","workspaceId":"W","sessionId":"s","requestId":"q","revision":1,"operation":op,"document":{"uri":"file:///pair/app/src/main.rs","version":1},"position":{"line":line,"character":col}})
}
#[test]
fn alias_definition() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let r = p.query(&query("definition", 2, 15));
    assert_eq!(r["items"][0]["uri"], "file:///pair/api/src/model.rs");
    assert_eq!(
        r["items"][0]["range"],
        json!({"start":{"line":0,"character":10},"end":{"line":0,"character":16}})
    );
}
fn files() -> Vec<(&'static str, &'static str)> {
    macro_rules! file {
        ($p:literal) => {
            ($p, include_str!(concat!("../fixtures/pair/", $p)))
        };
    }
    vec![
        file!("Cargo.toml"),
        file!("api/Cargo.toml"),
        file!("api/src/lib.rs"),
        file!("api/src/model.rs"),
        file!("app/Cargo.toml"),
        file!("app/src/main.rs"),
    ]
}
#[test]
fn implementations() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let r = p.query(&query("implementation", 2, 14));
    assert_eq!(
        r["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["range"]["start"].clone())
            .collect::<Vec<_>>(),
        [
            json!({"line":3,"character":15}),
            json!({"line":5,"character":15})
        ]
    );
}
#[test]
fn cfg_candidates() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let r = p.query(&query("definition", 8, 13));
    assert_eq!(r["status"], "partial");
    assert_eq!(r["items"].as_array().unwrap().len(), 2);
    assert!(
        r["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["confidence"] == "inferred")
    );
}
#[test]
fn generic_method() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let r = p.query(&query("definition", 2, 29));
    assert_eq!(
        r["items"][0]["range"]["start"],
        json!({"line":0,"character":22})
    );
}
#[test]
fn references() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let mut q = query("references", 2, 14);
    q["includeDeclaration"] = json!(false);
    let r = p.query(&q);
    assert_eq!(
        r["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["range"]["start"]["line"].clone())
            .collect::<Vec<_>>(),
        [1, 0, 2, 3, 5]
    );
}

#[test]
fn including_declaration() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let mut q = query("references", 2, 14);
    q["includeDeclaration"] = json!(true);
    let r = p.query(&q);
    assert_eq!(r["items"].as_array().unwrap().len(), 6);
}
#[test]
fn session_overlay() {
    let mut p = create_provider("file:///pair", "W", files()).unwrap();
    let q = query("definition", 2, 14);
    p.apply("s", "file:///pair/app/src/main.rs", 2, "fn main(){}")
        .unwrap();
    assert_eq!(p.query(&q)["status"], "stale");
    let mut other = q.clone();
    other["sessionId"] = json!("other");
    assert_eq!(p.query(&other)["items"][0]["name"], "Render");
    assert!(p.apply("s", "file:///pair/app/src/main.rs", 1, "").is_err());
    p.release("s");
    assert_eq!(p.query(&q)["items"][0]["name"], "Render");
}

#[test]
fn cancelled() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    assert_eq!(
        p.query_with(
            &query("definition", 2, 14),
            &std::sync::atomic::AtomicBool::new(true)
        )["status"],
        "cancelled"
    );
}

#[test]
fn root_guard() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let mut q = query("definition", 2, 14);
    q["workspaceId"] = json!("W2");
    assert_eq!(p.query(&q)["status"], "error");
    assert!(create_provider("file:///pair", "W", vec![("../outside.rs", "")]).is_err());
}

#[test]
fn budget() {
    assert!(matches!(
        hyper_rust_lsp::with_budget("file:///pair", "W", files(), 32),
        Err("budgetExceeded")
    ));
}

#[test]
fn unsupported() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    assert_eq!(p.query(&query("routes", 2, 14))["status"], "unsupported");
}
#[test]
fn page_bound() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let mut q = query("implementation", 2, 14);
    q["limit"] = json!(1);
    let r = p.query(&q);
    assert_eq!(r["items"].as_array().unwrap().len(), 1);
    q["cursor"] = r["nextCursor"].clone();
    q["requestId"] = json!("q2");
    assert_eq!(p.query(&q)["items"][0]["name"], "B");
    q["sessionId"] = json!("b");
    assert_eq!(p.query(&q)["status"], "stale");
}
#[test]
fn document_structure() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let r = p.query(&query("documentSymbol", 0, 0));
    assert_eq!(r["items"][0]["name"], "A");
    assert_eq!(r["items"][1]["name"], "show");
}
#[test]
fn qualified_unicode() {
    let mut p = create_provider("file:///pair", "W", files()).unwrap();
    p.apply(
        "s",
        "file:///pair/app/src/main.rs",
        2,
        "// 中文\r\nfn f(){ /*🚀*/ sdk::Render; }",
    )
    .unwrap();
    let mut q = query("definition", 1, 22);
    q["document"]["version"] = json!(2);
    assert_eq!(p.query(&q)["items"][0]["name"], "Render");
}
#[test]
fn workspace_search() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let mut q = query("workspaceSymbol", 0, 0);
    q.as_object_mut().unwrap().remove("document");
    q["query"] = json!("rend");
    assert_eq!(p.query(&q)["items"][0]["name"], "Render");
}
#[test]
fn hover() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let r = p.query(&query("hover", 2, 14));
    assert_eq!(r["items"][0]["detail"], "trait pair_api::model::Render");
    assert_eq!(r["items"][0]["range"]["start"]["line"], 2);
}
#[test]
fn type_definition() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let r = p.query(&query("typeDefinition", 8, 29));
    assert_eq!(r["items"][0]["name"], "A");
    assert_eq!(r["items"][0]["range"]["start"]["line"], 1);
}

#[test]
fn missing_dependency() {
    let mut sources = files();
    sources.retain(|(name, _)| !name.starts_with("api/"));
    let missing = create_provider("file:///pair", "W", sources).unwrap();
    let r = missing.query(&query("definition", 2, 14));
    assert_eq!(r["status"], "partial");
    assert!(r["reason"].is_string());
}
#[test]
fn trait_method_impls() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let r = p.query(&query("implementation", 2, 29));
    assert_eq!(
        r["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["range"]["start"].clone())
            .collect::<Vec<_>>(),
        [
            json!({"line":3,"character":22}),
            json!({"line":5,"character":22})
        ]
    );
}
#[test]
fn unknown_macro() {
    let mut p = create_provider("file:///pair", "W", files()).unwrap();
    p.apply(
        "s",
        "file:///pair/app/src/main.rs",
        2,
        r#"fn log() {}
fn main(){ log!(); }"#,
    )
    .unwrap();
    let ask = |line, col| {
        let mut q = query("definition", line, col);
        q["document"]["version"] = json!(2);
        p.query(&q)
    };
    assert_eq!(ask(1, 12)["items"], json!([]));
}
#[test]
fn inline_scope() {
    let mut p = create_provider("file:///pair", "W", files()).unwrap();
    p.apply(
        "s",
        "file:///pair/app/src/main.rs",
        2,
        r#"fn go(){}
mod inner {fn go(){} fn main(){go();}}"#,
    )
    .unwrap();
    let ask = |line, col| {
        let mut q = query("definition", line, col);
        q["document"]["version"] = json!(2);
        p.query(&q)
    };
    assert_eq!(ask(1, 32)["items"][0]["range"]["start"]["line"], 1);
}
#[test]
fn private_target() {
    let mut p = create_provider("file:///pair", "W", files()).unwrap();
    p.apply(
        "s",
        "file:///pair/app/src/main.rs",
        2,
        r#"fn main(){sdk::model::Render;}"#,
    )
    .unwrap();
    let ask = |line, col| {
        let mut q = query("definition", line, col);
        q["document"]["version"] = json!(2);
        p.query(&q)
    };
    assert_eq!(ask(0, 24)["items"], json!([]));
}
#[test]
fn encoded_paths() {
    let p = create_provider(
        "file:///pair",
        "W",
        vec![
            (
                "Cargo.toml",
                "[package]\nname='demo'\n[lib]\npath='示 例.rs'",
            ),
            ("示 例.rs", "fn f(){}"),
        ],
    )
    .unwrap();
    let mut q = query("definition", 0, 3);
    q["document"]["uri"] = json!("file:///pair/%E7%A4%BA%20%E4%BE%8B.rs");
    assert_eq!(p.query(&q)["items"][0]["uri"], q["document"]["uri"]);
}
#[test]
fn confirmed_save_preserves_other_overlay() {
    let mut p = create_provider("file:///pair", "W", files()).unwrap();
    let q = query("definition", 2, 14);
    let uri = q["document"]["uri"].as_str().unwrap();
    p.apply("draft", uri, 2, files()[5].1).unwrap();
    assert_eq!(p.confirm_save(uri, 1, "fn main(){}"), Ok(2));
    assert_eq!(p.query(&q)["status"], "stale");
    let mut current = q.clone();
    current["revision"] = json!(2);
    assert_eq!(p.query(&current)["items"], json!([]));
    current["sessionId"] = json!("draft");
    current["document"]["version"] = json!(2);
    assert_eq!(p.query(&current)["items"][0]["name"], "Render");
    assert_eq!(p.confirm_save(uri, 1, ""), Err("stale"));
}
#[test]
fn missing_identity() {
    let p = create_provider("file:///pair", "W", files()).unwrap();
    let mut q = query("definition", 2, 14);
    q.as_object_mut().unwrap().remove("sessionId");
    assert_eq!(p.query(&q)["status"], "error");
}
#[test]
fn shadowed_receiver() {
    let mut p = create_provider("file:///pair", "W", files()).unwrap();
    p.apply(
        "s",
        "file:///pair/app/src/main.rs",
        2,
        r#"struct A;
impl A { fn draw(&self){} }
fn f(a:A){ let a=0; a.draw(); }"#,
    )
    .unwrap();
    let ask = |line, col| {
        let mut q = query("definition", line, col);
        q["document"]["version"] = json!(2);
        p.query(&q)
    };
    assert_eq!(ask(2, 23)["items"], json!([]));
}
#[test]
fn inherent_local() {
    let mut p = create_provider("file:///pair", "W", files()).unwrap();
    p.apply(
        "s",
        "file:///pair/app/src/main.rs",
        2,
        r#"struct A;
impl A { fn draw(&self){} }
fn f(){let a=A; a.draw();}"#,
    )
    .unwrap();
    let ask = |line, col| {
        let mut q = query("definition", line, col);
        q["document"]["version"] = json!(2);
        p.query(&q)
    };
    assert_eq!(ask(2, 19)["items"][0]["range"]["start"]["line"], 1);
}
#[test]
fn path_module() {
    let mut input = files();
    input[5].1 = r##"#[path="other.rs"] mod child;
fn main(){child::read();}"##;
    input.push(("app/src/other.rs", "pub fn read(){}"));
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 1, 18));
    assert_eq!(r["items"][0]["uri"], "file:///pair/app/src/other.rs");
}
#[test]
fn parent_glob() {
    let mut input = files();
    input[5].1 = r##"fn pick(){}
mod inner {use super::*; fn go(){pick();}}"##;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 1, 34));
    assert_eq!(r["items"][0]["name"], "pick");
}
#[test]
fn handler_paths() {
    let mut input = files();
    input[5].1 = r##"mod api{pub fn pick(){}}
fn main(){tauri::generate_handler![api::pick];}"##;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 1, 41));
    assert_eq!(r["items"][0]["name"], "pick");
}
#[test]
fn assert_expr() {
    let mut input = files();
    input[5].1 = r##"fn valid()->bool{true}
fn test(){assert!(!valid());}"##;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 1, 20));
    assert_eq!(r["items"][0]["name"], "valid");
}
#[test]
fn matching_guard() {
    let mut input = files();
    input[5].1 = r##"#[cfg(target_os="windows")] fn platform(){}
#[cfg(target_os="windows")] fn go(){platform();}"##;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 1, 38));
    assert_eq!(r["items"][0]["confidence"], "exact");
}
#[test]
fn state_candidate() {
    let mut input = files();
    input[5].1 = r##"struct Store;
impl Store {fn clear(&self){}}
fn run(w:View){w.state::<Store>().clear();}"##;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 2, 36));
    assert_eq!(r["items"][0]["confidence"], "inferred");
    assert_eq!(r["items"][0]["range"]["start"]["line"], 1);
}
#[test]
fn feature_switch_rebinds() {
    let mut input = files();
    input[5].1 = "#[cfg(feature=\"fast\")] fn run(){}\n#[cfg(not(feature=\"fast\"))] fn run(){}\nfn main(){run();}";
    let mut p = create_provider("file:///pair", "W", input).unwrap();
    let mut q = query("definition", 2, 11);
    assert_eq!(p.query(&q)["items"].as_array().unwrap().len(), 2);
    p.set_features("app", &["fast"]);
    assert_eq!(p.query(&q)["status"], "stale");
    q["revision"] = json!(p.revision());
    let r = p.query(&q);
    assert_eq!(r["items"][0]["confidence"], "exact");
    assert_eq!(r["items"][0]["range"]["start"]["line"], 0);
    p.set_features("app", &[]);
    q["revision"] = json!(p.revision());
    assert_eq!(p.query(&q)["items"][0]["range"]["start"]["line"], 1);
}
#[test]
fn module_rename_and_delete() {
    let mut p = create_provider("file:///pair", "W", files()).unwrap();
    let mut q = query("definition", 2, 14);
    p.apply(
        "draft",
        q["document"]["uri"].as_str().unwrap(),
        3,
        "fn main(){}",
    )
    .unwrap();
    let mut input = files();
    input[2].1 = "mod renamed;pub use renamed::Render;";
    input[3].0 = "api/src/renamed.rs";
    p.replace_files(1, input.clone()).unwrap();
    q["revision"] = json!(2);
    assert_eq!(
        p.query(&q)["items"][0]["uri"],
        "file:///pair/api/src/renamed.rs"
    );
    input.remove(3);
    p.replace_files(2, input).unwrap();
    q["revision"] = json!(3);
    assert_eq!(p.query(&q)["status"], "partial");
    assert_eq!(p.query(&q)["items"], json!([]));
    q["sessionId"] = json!("draft");
    q["document"]["version"] = json!(3);
    assert_eq!(p.query(&q)["status"], "partial");
}
#[test]
fn dependency_is_navigation_only() {
    let mut input = files();
    input[4].1 = "[package]\nname='app'\n[dependencies]\nhelper='1'";
    input[5].1 = "fn main(){helper::assist();}";
    let mut p = create_provider("file:///pair", "W", input).unwrap();
    let mut q = query("definition", 0, 19);
    assert_eq!(p.query(&q)["status"], "partial");
    p.attach_dependency(
        "app",
        "helper",
        "file:///allowed",
        vec![
            ("Cargo.toml", "[package]\nname='helper'"),
            ("src/lib.rs", "pub fn assist(){}"),
        ],
    )
    .unwrap();
    q["revision"] = json!(p.revision());
    assert_eq!(p.query(&q)["items"][0]["uri"], "file:///allowed/src/lib.rs");
    q["operation"] = json!("workspaceSymbol");
    q["query"] = json!("assist");
    assert_eq!(p.query(&q)["items"], json!([]));
    assert_eq!(
        p.apply("s", "file:///allowed/src/lib.rs", 2, ""),
        Err("permission")
    );
}
#[test]
fn impl_self() {
    let mut input = files();
    input[5].1 = r##"struct A;
impl A {fn draw(&self){} fn go(&self){self.draw();}}"##;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 1, 44));
    assert_eq!(r["items"][0]["range"]["start"]["character"], 11);
}
#[test]
fn where_candidates() {
    let mut input = files();
    input[5].1 = r##"trait One{fn go(&self);}
trait Two{fn go(&self);}
fn f<T>(x:T) where T:One+Two {x.go();}"##;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 2, 33));
    assert_eq!(r["items"].as_array().unwrap().len(), 2);
    assert_eq!(r["items"][0]["confidence"], "inferred");
}
#[test]
fn field_receiver() {
    let mut input = files();
    input[5].1 = r##"struct User{ id:u64 }
fn name(u:&User){let _=u.id;}"##;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 1, 26));
    assert_eq!(r["items"][0]["kind"], "field");
}
#[test]
fn typed_argument() {
    let mut input = files();
    input[5].1 = "struct User;\nfn show(user:&User){ consume(user); }";
    let p = create_provider("file:///pair", "W", input).unwrap();
    assert_eq!(
        p.query(&query("typeDefinition", 1, 30))["items"][0]["name"],
        "User"
    );
}
#[test]
fn transitive_path_without_workspace() {
    let p = create_provider(
        "file:///pair",
        "W",
        vec![
            (
                "Cargo.toml",
                "[package]\nname='app'\n[dependencies]\nkit={path='kit'}",
            ),
            ("src/main.rs", "fn main(){kit::ping();}"),
            (
                "kit/Cargo.toml",
                "[package]\nname='kit'\n[dependencies]\nutil={path='../util'}",
            ),
            ("kit/src/lib.rs", "pub use util::ping;"),
            ("util/Cargo.toml", "[package]\nname='util'"),
            ("util/src/lib.rs", "pub fn ping(){}"),
        ],
    )
    .unwrap();
    let mut q = query("definition", 0, 16);
    q["document"]["uri"] = json!("file:///pair/src/main.rs");
    assert_eq!(
        p.query(&q)["items"][0]["uri"],
        "file:///pair/util/src/lib.rs"
    );
}
#[test]
fn inherited_dependency() {
    let mut f = files();
    f[0].1 = "[workspace]\nmembers=['app','api']\n[workspace.dependencies]\nsdk={path='api',package='pair-api'}";
    f[4].1 = "[package]\nname='app'\n[dependencies]\nsdk.workspace=true";
    let p = create_provider("file:///pair", "W", f).unwrap();
    assert_eq!(
        p.query(&query("definition", 2, 14))["items"][0]["name"],
        "Render"
    );
}
#[test]
fn private_reexport() {
    let mut input = files();
    input[5].1 = r##"fn main(){sdk::Render;}"##;
    input[2].1 = "mod model;use model::Render;";
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 0, 16));
    assert_eq!(r["items"], json!([]));
}
#[test]
fn ambiguous_impl() {
    let mut input = files();
    input[5].1 = r##"trait T{fn run(&self);}
struct A;
#[cfg(unix)] impl T for A{fn run(&self){}}
fn go(a:A){a.run();}"##;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 3, 14));
    assert_eq!(r["items"][0]["confidence"], "inferred");
}
#[test]
fn invalid_manifest_not_complete() {
    let mut input = files();
    input[4].1 = "[package";
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 2, 14));
    assert_eq!(r["status"], "partial");
    assert_eq!(r["complete"], false);
}
fn state_lookup(body: &str) -> serde_json::Value {
    let src = format!(
        "use tauri::Manager;\nstruct Store; impl Store {{pub fn reset(&self){{}}}}\nfn run(){{tauri::Builder::default().on_page_load(|view,event|{{{body}}});}}"
    );
    let mut input = files();
    input[4].1 = "[package]\nname='app'\n[dependencies]\ntauri='2'";
    input[5].1 = &src;
    let p = create_provider("file:///pair", "W", input).unwrap();
    p.query(&query(
        "definition",
        2,
        src.lines().last().unwrap().find("reset").unwrap() as u32,
    ))
}
#[test]
fn manager_state_derefs_to_store() {
    let r = state_lookup("view.state::<Store>().reset();");
    assert_eq!(r["items"][0]["confidence"], "exact");
    assert_eq!(r["items"][0]["range"]["start"]["line"], 1);
}
#[test]
fn unrelated_state_and_shadowed_binding_stay_candidates() {
    for body in [
        "let view = other();view.state::<Store>().reset();",
        "view.anything::<Store>().reset();",
        "other.state::<Store>().reset();",
        "let f=|view|view.state::<Store>().reset();",
    ] {
        assert_eq!(
            state_lookup(body)["items"][0]["confidence"],
            "inferred",
            "{body}"
        );
    }
}
#[test]
fn macro_calls() {
    let mut input = files();
    input[5].1 = r##"fn get()->u32{1}
fn f(){let _=format!("{}",get());}"##;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 1, 27));
    assert_eq!(r["items"][0]["name"], "get");
}
#[test]
fn json_value() {
    let mut input = files();
    input[5].1 = r##"fn id()->u32{1}
fn f(){let _=serde_json::json!({"n": id()});}"##;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 1, 38));
    assert_eq!(r["items"][0]["name"], "id");
}
#[test]
fn guarded_statement() {
    let mut input = files();
    input[5].1 = r##"#[cfg(target_os="windows")] fn attach(){}
fn f(){#[cfg(target_os="windows")] let x=attach();}"##;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 1, 43));
    assert_eq!(r["items"][0]["confidence"], "exact");
}
#[test]
fn shadowed_tauri() {
    let mut input = files();
    input[5].1 = r##"use fake as tauri;
use tauri::Manager;
struct Store;impl Store{pub fn reset(&self){}}
fn go(){tauri::Builder::default().on_page_load(|v,p|{v.state::<Store>().reset();});}"##;
    input[4].1 = "[package]\nname='sample'\n[dependencies]\ntauri='2'";
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 3, 74));
    assert_eq!(r["items"][0]["confidence"], "inferred");
}

#[test]
fn missing_glob_can_compete_with_local_glob() {
    let mut input = files();
    input[4].1 = "[package]\nname='app'\n[dependencies]\nremote='1'";
    input[5].1 = "mod helper { pub fn go(){} }\nuse helper::*;\nuse remote::*;\nfn main(){go();}";
    let p = create_provider("file:///pair", "W", input).unwrap();
    let page = p.query(&query("definition", 3, 10));
    assert_eq!(page["status"], "partial");
    assert_eq!(page["complete"], false);
    assert_eq!(page["items"][0]["confidence"], "inferred");
}

#[test]
fn conditional_import_is_not_a_closed_binding() {
    let mut input = files();
    input[4].1 = "[package]\nname='app'\n[dependencies]\nremote='1'";
    input[5].1 = "mod helper { pub fn go(){} }\n#[cfg(windows)] use helper::go;\nfn main(){go();}";
    let p = create_provider("file:///pair", "W", input).unwrap();
    let page = p.query(&query("definition", 2, 10));
    assert_eq!(page["status"], "partial");
    assert_eq!(page["items"][0]["confidence"], "inferred");
}

#[test]
fn shadowed_matches_does_not_invent_calls() {
    let mut input = files();
    input[5].1 = "fn go(){}\nmacro_rules! matches { ($($tt:tt)*) => {true} }\nfn main(){assert!(matches!(go(), _));}";
    let p = create_provider("file:///pair", "W", input).unwrap();
    assert_eq!(p.query(&query("definition", 2, 27))["items"], json!([]));
}

#[test]
fn renamed_workspace_feature_reexports_do_not_bind_local_namesake() {
    let mut input = files();
    input[2].1 = r#"mod fast { pub fn render(){} }
mod slow { pub fn render(){} }
#[cfg(feature="fast")] pub use fast::render;
#[cfg(not(feature="fast"))] pub use slow::render;"#;
    input[5].1 = "fn render(){}\nfn main(){sdk::render();}";
    let mut p = create_provider("file:///pair", "W", input).unwrap();
    let mut q = query("definition", 1, 15);
    let initial = p.query(&q);
    assert_eq!(initial["status"], "partial");
    let choices = initial["items"].as_array().unwrap();
    assert_eq!(choices.len(), 2);
    for (line, item) in choices.iter().enumerate() {
        assert_eq!(item["uri"], "file:///pair/api/src/lib.rs");
        assert_eq!(item["range"]["start"], json!({"line":line,"character":18}));
        assert_eq!(item["confidence"], "inferred");
    }
    for (active, line) in [(&["fast"][..], 0), (&[][..], 1)] {
        p.set_features("pair_api", active);
        assert_eq!(p.query(&q)["status"], "stale");
        q["revision"] = json!(p.revision());
        let page = p.query(&q);
        assert_eq!(page["items"].as_array().unwrap().len(), 1);
        assert_eq!(page["items"][0]["uri"], "file:///pair/api/src/lib.rs");
        assert_eq!(page["items"][0]["range"]["start"]["line"], line);
        assert_eq!(page["items"][0]["confidence"], "exact");
        assert_eq!(page["complete"], true);
    }
}

#[test]
fn long_local_alias_chain_keeps_the_terminal_definition() {
    let mut code = String::from("fn real(){}\nuse real as f0;\n");
    for i in 1..=160 {
        code.push_str(&format!("use f{} as f{i};\n", i - 1));
    }
    code.push_str("fn run(){f160();}");
    let mut input = files();
    input[5].1 = &code;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 162, 10));
    assert_eq!(r["items"][0]["name"], "real");
    assert_eq!(r["complete"], true);
}

#[test]
fn recursive_prefix_import_stays_partial() {
    let mut input = files();
    input[5].1 = "use bad::more as bad;\nfn main(){bad::call();}";
    let p = create_provider("file:///pair", "W", input).unwrap();
    let r = p.query(&query("definition", 1, 16));
    assert_eq!(r["complete"], false);
    assert_eq!(r["items"], json!([]));
}

#[test]
fn explicit_macro_shadowing_does_not_invent_argument_references() {
    for code in [
        "fn go(){}\nmacro_rules! assert { ($($t:tt)*)=>{} }\nfn f(){assert!(go());}",
        "fn go(){}\nuse custom::{log as format};\nfn f(){format!(go());}",
        "fn go(){}\nfn f(){use custom::json;json!(go());}",
    ] {
        let mut input = files();
        input[5].1 = code;
        let p = create_provider("file:///pair", "W", input).unwrap();
        let (line, last) = code.rsplit_once('\n').unwrap();
        let r = p.query(&query(
            "definition",
            line.lines().count() as u32,
            last.find("go()").unwrap() as u32,
        ));
        assert_eq!(r["items"], json!([]), "{code}");
        assert_eq!(r["status"], "partial");
        assert_eq!(r["complete"], false);
    }
}

#[test]
fn macro_shadowing_respects_textual_order_and_block_boundaries() {
    let mut input = files();
    input[5].1 = "fn go()->bool{true}\nfn f(){\nassert!(go());\n{macro_rules! assert { ($($t:tt)*)=>{} }\nassert!(go());}\nassert!(go());\n}";
    let p = create_provider("file:///pair", "W", input).unwrap();
    for (line, n) in [(2, 1), (4, 0), (5, 1)] {
        let r = p.query(&query("definition", line, 8));
        assert_eq!(r["items"].as_array().unwrap().len(), n, "line {line}");
    }
}

#[test]
fn json_nested_values_resolve_calls_but_not_keys_or_literals() {
    let source = r#"fn load()->u8{1}
fn main(){
let _=serde_json::json!({"load": [{"x": load()},null,{"items":[load(),]},], "text":"load()"});
let _=serde_json::json!([{"a":{"b":load()}},load()]);
}"#;
    let mut input = files();
    input[5].1 = source;
    let p = create_provider("file:///pair", "W", input).unwrap();
    let mut refs = query("references", 0, 3);
    refs["includeDeclaration"] = json!(false);
    assert_eq!(p.query(&refs)["items"].as_array().unwrap().len(), 4);
    for (line, expected) in [
        (2, [false, true, true, false].as_slice()),
        (3, [true, true].as_slice()),
    ] {
        let positions = source
            .lines()
            .nth(line)
            .unwrap()
            .match_indices("load")
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        assert_eq!(positions.len(), expected.len());
        for (col, yes) in positions.into_iter().zip(expected) {
            let page = p.query(&query("definition", line as u32, col as u32));
            if *yes {
                assert_eq!(
                    page["items"][0]["range"]["start"],
                    json!({"line":0,"character":3}),
                    "{line}:{col}"
                );
                assert_eq!(page["items"][0]["confidence"], "exact");
            } else {
                assert_eq!(page["items"], json!([]));
            }
        }
    }
}

#[test]
fn malformed_and_shadowed_json_never_publish_partial_call_paths() {
    for code in [
        r#"fn load(){} fn f(){let _=serde_json::json!({"a":load(),"bad":});}"#,
        r#"fn load(){} use other as serde_json; fn f(){serde_json::json!([load()]);}"#,
        r#"fn load(){} use other::json; fn f(){json!({"items":[load()]});}"#,
    ] {
        let mut input = files();
        input[5].1 = code;
        let p = create_provider("file:///pair", "W", input).unwrap();
        let page = p.query(&query("definition", 0, code.rfind("load").unwrap() as u32));
        assert_eq!(page["items"], json!([]));
        assert_eq!(page["status"], "partial");
    }
}

#[test]
fn glob_keeps_explicit_binding_and_skips_nested_children() {
    let mut input = files();
    input[5].1 = "mod helper { pub fn go(){} pub mod inner { pub fn deep(){} } }\nuse helper::*;\nfn go(){}\nfn main(){go(); deep();}";
    let p = create_provider("file:///pair", "W", input).unwrap();
    let local = p.query(&query("definition", 3, 10));
    assert_eq!(local["items"].as_array().unwrap().len(), 1);
    assert_eq!(local["items"][0]["range"]["start"]["line"], 2);
    let nested = p.query(&query("definition", 3, 16));
    assert!(nested["items"].as_array().unwrap().is_empty());
}
