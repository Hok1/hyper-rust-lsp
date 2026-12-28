use syn::visit::Visit;

#[derive(Default)]
struct Gate(Vec<String>);

impl Gate {
    fn tokens(&mut self, stream: proc_macro2::TokenStream) {
        for token in stream {
            match token {
                proc_macro2::TokenTree::Ident(i) => self.visit_ident(&i),
                proc_macro2::TokenTree::Group(g) => self.tokens(g.stream()),
                _ => {}
            }
        }
    }
}
impl<'ast> Visit<'ast> for Gate {
    fn visit_ident(&mut self, id: &'ast syn::Ident) {
        use syn::ext::IdentExt;
        let word = id.unraw().to_string();
        if matches!(
            word.as_str(),
            "fs" | "process"
                | "scan"
                | "read_dir"
                | "canonicalize"
                | "exists"
                | "is_file"
                | "is_dir"
                | "metadata"
                | "walkdir"
                | "include"
                | "include_str"
                | "include_bytes"
                | "rusqlite"
                | "sqlite"
                | "sqlx"
                | "sled"
                | "open_cached"
        ) {
            self.0
                .push(format!("{} at line {}", word, id.span().start().line));
        }
    }
    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        self.visit_path(&node.path);
        self.tokens(node.tokens.clone());
    }
}
#[test]
fn hosted_semantics_use_host_io() {
    use std::path::PathBuf;
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut todo = vec![root.clone()];
    let mut checked = std::collections::BTreeSet::new();
    while let Some(dir) = todo.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                todo.push(path);
                continue;
            }
            if path.extension().is_none_or(|ext| ext != "rs") {
                continue;
            }
            let rel = path
                .strip_prefix(&root)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            if matches!(
                rel.as_str(),
                "main.rs" | "oneshot.rs" | "stdio.rs" | "scan.rs"
            ) {
                continue;
            }
            let bad = violations(&std::fs::read_to_string(&path).unwrap());
            assert!(bad.is_empty(), "{rel}: {bad:?}");
            checked.insert(rel);
        }
    }
    for required in [
        "core.rs",
        "core/shared.rs",
        "core/hosted.rs",
        "core/editor.rs",
        "lib.rs",
        "adapter.rs",
    ] {
        assert!(checked.contains(required), "{required}");
    }
}

fn violations(code: &str) -> Vec<String> {
    let mut g = Gate::default();
    g.visit_file(&syn::parse_file(code).unwrap());
    g.0
}

#[test]
fn rejects_bypass_injections() {
    for bad in [
        "use std::{fs as disk};",
        "fn q(){ example!(nested(std::fs::read(p))); }",
        "fn q(){ let _=std::r#fs::read(p); }",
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
