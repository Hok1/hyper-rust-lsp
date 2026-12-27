// Bind only immediate statements. A nested expression can introduce new
// patterns, imports or macro scopes, so never inherit a proof into it.
use std::collections::BTreeMap;
use syn::{Expr, FnArg, Item, Pat, Stmt, Type};

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Fields {
    pub uses: Vec<(usize, usize)>,
    pub allowed: Vec<usize>,
}

fn declared(ty: &Type) -> Option<&syn::Ident> {
    let Type::Path(p) = (match ty {
        Type::Reference(r) => r.elem.as_ref(),
        other => other,
    }) else {
        return None;
    };
    p.path.get_ident()
}

impl Fields {
    pub fn collect(file: &syn::File) -> Self {
        let mut out = Self::default();
        if !file.attrs.is_empty() {
            return out;
        }
        let mut structs = BTreeMap::new();
        for item in &file.items {
            if let Item::Struct(s) = item {
                let start = s.ident.span().byte_range().start;
                structs.entry(&s.ident).and_modify(|v| *v = None).or_insert(
                    s.attrs
                        .iter()
                        .all(|a| a.path().is_ident("derive") || a.path().is_ident("doc"))
                        .then_some(start),
                );
                for field in &s.fields {
                    if let Some(id) = &field.ident
                        && field.attrs.is_empty()
                    {
                        out.allowed.push(id.span().byte_range().start);
                    }
                }
            }
        }
        if structs.is_empty() {
            return out;
        }
        for item in &file.items {
            let Item::Fn(f) = item else { continue };
            if !f.attrs.is_empty()
                || !f.sig.generics.params.is_empty()
                || f.sig.inputs.iter().any(|a| !matches!(a,FnArg::Typed(t) if t.attrs.is_empty() && matches!(t.pat.as_ref(), Pat::Ident(i) if i.subpat.is_none())))
                || f.block
                    .stmts
                    .iter()
                    .any(|s| matches!(s, Stmt::Item(_) | Stmt::Macro(_)))
            {
                continue;
            }
            let mut bindings = BTreeMap::new();
            for arg in &f.sig.inputs {
                let FnArg::Typed(a) = arg else { continue };
                if a.attrs.is_empty()
                    && let Pat::Ident(i) = a.pat.as_ref()
                    && i.subpat.is_none()
                    && let Some(id) = declared(&a.ty)
                {
                    bindings.insert(&i.ident, id);
                }
            }
            for stmt in &f.block.stmts {
                let expr = match stmt {
                    Stmt::Local(l) => l.init.as_ref().map(|i| i.expr.as_ref()),
                    Stmt::Expr(Expr::Macro(_), _) => break,
                    Stmt::Expr(e, _) => Some(e),
                    _ => break,
                };
                if let Some(expr) = expr {
                    let mut visitor = Receiver(|e: &syn::ExprField| {
                        if e.attrs.is_empty()
                            && let syn::Member::Named(id) = &e.member
                            && let Expr::Path(p) = e.base.as_ref()
                            && let Some(var) = p.path.get_ident()
                            && let Some(ty) = bindings.get(var)
                            && let Some(Some(owner)) = structs.get(*ty)
                        {
                            out.uses.push((id.span().byte_range().start, *owner));
                        }
                    });
                    syn::visit::Visit::visit_expr(&mut visitor, expr);
                }
                let Stmt::Local(l) = stmt else { continue };
                let (pat, ty) = match &l.pat {
                    Pat::Type(t) => (t.pat.as_ref(), declared(&t.ty)),
                    pat => (
                        pat,
                        match expr {
                            Some(Expr::Struct(s)) => s.path.get_ident(),
                            _ => None,
                        },
                    ),
                };
                if matches!(pat, Pat::Wild(_)) {
                    continue;
                }
                let Pat::Ident(i) = pat else {
                    bindings.clear();
                    continue;
                };
                if i.subpat.is_some() {
                    bindings.clear();
                    continue;
                }
                bindings.remove(&i.ident);
                if l.attrs.is_empty()
                    && let Some(id) = ty
                {
                    bindings.insert(&i.ident, id);
                }
            }
        }
        out
    }
}

// Only descend through expressions that cannot introduce bindings. In
// particular, a let chain can change the meaning of a subsequent operand.
struct Receiver<F>(F);
impl<'ast, F: FnMut(&syn::ExprField)> syn::visit::Visit<'ast> for Receiver<F> {
    fn visit_expr(&mut self, e: &'ast Expr) {
        match e {
            Expr::Field(field) => (self.0)(field),
            Expr::Call(_)
            | Expr::MethodCall(_)
            | Expr::Paren(_)
            | Expr::Tuple(_)
            | Expr::Reference(_)
            | Expr::Try(_)
            | Expr::Return(_)
            | Expr::Await(_)
            | Expr::Assign(_)
            | Expr::Array(_)
            | Expr::Index(_)
            | Expr::Unary(_)
            | Expr::Struct(_)
            | Expr::Cast(_) => {}
            _ => return,
        }
        syn::visit::visit_expr(self, e);
    }
    fn visit_type(&mut self, _: &'ast Type) {}
    fn visit_attribute(&mut self, _: &'ast syn::Attribute) {}
    fn visit_block(&mut self, _: &'ast syn::Block) {}
}
