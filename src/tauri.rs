//! Narrow model of Tauri 2 Builder callbacks and Manager::state.
//! The State<T> guard dereferences to T. No macro expansion or external reads.
use super::{BTreeSet, path_name};
use syn::{Expr, ExprMethodCall, Item, Pat, UseTree, visit::Visit};

pub fn supported(m: &toml::Value) -> bool {
    let Some(dep) = m.get("dependencies").and_then(|d| d.get("tauri")) else {
        return false;
    };
    if ["path", "git", "package", "registry"]
        .iter()
        .any(|k| dep.get(*k).is_some())
        || m.get("patch").is_some()
    {
        return false;
    }
    let v = dep
        .as_str()
        .or_else(|| dep.get("version")?.as_str())
        .unwrap_or("");
    v == "2"
        || v.strip_prefix("2.")
            .is_some_and(|s| s.split('.').all(|n| n.parse::<u64>().is_ok()))
}
fn manager(tree: &UseTree) -> bool {
    match tree {
        UseTree::Name(n) => n.ident == "Manager",
        UseTree::Group(g) => g.items.iter().any(manager),
        _ => false,
    }
}
pub fn imported(items: &[Item]) -> bool {
    if items.iter().any(shadows_crate) {
        return false;
    }
    items.iter().any(|item| {
        let Item::Use(u) = item else { return false };
        u.attrs.is_empty()
            && matches!(&u.tree,UseTree::Path(p) if p.ident=="tauri" && manager(&p.tree))
    })
}
fn shadows_crate(item: &Item) -> bool {
    fn binds(tree: &UseTree) -> bool {
        match tree {
            UseTree::Path(p) => binds(&p.tree),
            UseTree::Group(g) => g.items.iter().any(binds),
            UseTree::Name(n) => n.ident == "tauri",
            UseTree::Rename(r) => r.rename == "tauri",
            UseTree::Glob(_) => true,
        }
    }
    match item {
        Item::Mod(m) => m.ident == "tauri",
        Item::Use(u) => binds(&u.tree),
        Item::ExternCrate(e) => e.rename.as_ref().is_some_and(|(_, id)| id == "tauri"),
        _ => false,
    }
}
fn builder(mut expr: &Expr) -> bool {
    while let Expr::MethodCall(call) = expr {
        if !matches!(
            call.method.to_string().as_str(),
            "manage" | "setup" | "on_page_load" | "on_window_event" | "plugin" | "invoke_handler"
        ) {
            return false;
        }
        expr = &call.receiver;
    }
    matches!(expr,Expr::Call(c) if c.args.is_empty()&& matches!(c.func.as_ref(),Expr::Path(p) if path_name(&p.path)=="tauri::Builder::default"))
}

#[derive(Default)]
pub struct Proofs {
    receiver: Option<String>,
    pub methods: BTreeSet<usize>,
}
impl<'ast> Visit<'ast> for Proofs {
    fn visit_expr_method_call(&mut self, e: &'ast ExprMethodCall) {
        if matches!(
            e.method.to_string().as_str(),
            "on_page_load" | "on_window_event"
        ) && builder(&e.receiver)
            && let Some(Expr::Closure(callback)) = e.args.first()
            && callback.inputs.len() == 2
            && let Some(Pat::Ident(binding)) = callback.inputs.first()
        {
            self.visit_expr(&e.receiver);
            let outer = self.receiver.replace(binding.ident.to_string());
            self.visit_expr(&callback.body);
            self.receiver = outer;
            return;
        }
        if let Some(receiver) = &self.receiver
            && let Expr::MethodCall(get) = e.receiver.as_ref()
            && get.method == "state"
            && get.args.is_empty()
            && let Expr::Path(p) = get.receiver.as_ref()
            && p.path.is_ident(receiver)
            && !matches!(
                e.method.to_string().as_str(),
                "inner" | "clone" | "deref" | "fmt" | "eq" | "ne"
            )
        {
            self.methods.insert(e.method.span().byte_range().start);
        }
        syn::visit::visit_expr_method_call(self, e)
    }
    fn visit_expr_closure(&mut self, _: &'ast syn::ExprClosure) {}
    fn visit_item(&mut self, _: &'ast Item) {}
    fn visit_block(&mut self, b: &'ast syn::Block) {
        if b.stmts
            .iter()
            .any(|s| matches!(s,syn::Stmt::Item(i) if shadows_crate(i)))
        {
            return;
        }
        let outer = self.receiver.clone();
        syn::visit::visit_block(self, b);
        self.receiver = outer;
    }
    fn visit_pat_ident(&mut self, p: &'ast syn::PatIdent) {
        if self.receiver.as_ref().is_some_and(|r| p.ident == r) {
            self.receiver = None
        }
        syn::visit::visit_pat_ident(self, p);
    }
}
