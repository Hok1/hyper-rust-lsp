use syn::visit::Visit;

#[derive(Default)]
struct Gate(Vec<String>);
impl<'ast> Visit<'ast> for Gate {}

fn violations(code: &str) -> Vec<String> {
    let mut g = Gate::default();
    g.visit_file(&syn::parse_file(code).unwrap());
    g.0
}

#[test]
fn rejects_bypass_injections() {
    for bad in [
        "use std::{fs as disk};",
        "fn q(){ std::fs::read_to_string(path); }",
        "fn q(){ let _=path.read_dir(); }",
        "fn q(){ let _=rusqlite::Connection::open(db); }",
        "fn q(){ std::process::Command::new(cmd); }",
        "fn q(){ let _=include_bytes!(\"source.rs\"); }",
        "fn q(){ let _=crate::scan::sources(root,None); }",
        "fn q(){ let _=h.read_with_facts(id, spec, uri, c); std::fs::read(p); }",
    ] {
        assert!(!violations(bad).is_empty(), "{bad}");
    }
    assert!(violations("fn q(){h.read(id, uri); h.read_with_facts(id,spec,uri,c);}").is_empty());
}
