// Bind only immediate statements. A nested expression can introduce new
// patterns, imports or macro scopes, so never inherit a proof into it.
use std::collections::BTreeMap;
use syn::{Expr, FnArg, Item, Pat, Stmt, Type};

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Fields {
    pub uses: Vec<(usize, usize)>,
    pub allowed: Vec<usize>,
    pub exported: Vec<usize>,
    pub children: Vec<String>,
    pub external: Vec<ChildUse>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ChildUse {
    pub at: usize,
    pub root: bool,
    pub child: std::ops::Range<usize>,
    pub name: std::ops::Range<usize>,
}

fn declared(ty: &Type) -> Option<&syn::Path> {
    let Type::Path(p) = (match ty {
        Type::Reference(r) => r.elem.as_ref(),
        other => other,
    }) else {
        return None;
    };
    p.qself.is_none().then_some(&p.path)
}

impl Fields {
    pub fn collect(file: &syn::File) -> Self {
        let mut out = Self::default();
        if !file.attrs.is_empty() {
            return out;
        }
        let mut structs = BTreeMap::new();
        let mut modules = BTreeMap::new();
        for item in &file.items {
            if let Item::Mod(m) = item {
                modules
                    .entry(&m.ident)
                    .and_modify(|v| *v = false)
                    .or_insert(m.content.is_none() && m.attrs.is_empty());
            }
            if let Item::Struct(s) = item {
                let start = s.ident.span().byte_range().start;
                structs.entry(&s.ident).and_modify(|v| *v = None).or_insert(
                    s.attrs
                        .iter()
                        .all(|a| a.path().is_ident("derive") || a.path().is_ident("doc"))
                        .then_some(start),
                );
                if matches!(s.vis, syn::Visibility::Public(_))
                    && structs.get(&s.ident) == Some(&Some(start))
                {
                    out.exported.push(start);
                }
                for field in &s.fields {
                    if let Some(id) = &field.ident
                        && field.attrs.is_empty()
                    {
                        let offset = id.span().byte_range().start;
                        out.allowed.push(offset);
                        if matches!(s.vis, syn::Visibility::Public(_))
                            && matches!(field.vis, syn::Visibility::Public(_))
                        {
                            out.exported.push(offset);
                        }
                    }
                }
            }
        }

        out.children = modules
            .into_iter()
            .filter(|(_, ok)| *ok)
            .map(|(id, _)| id.to_string())
            .collect();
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
                        {
                            let at = id.span().byte_range().start;
                            if let Some(local) = ty.get_ident()
                                && let Some(Some(owner)) = structs.get(local)
                            {
                                out.uses.push((at, *owner));
                            } else if ty.leading_colon.is_none()
                                && ty.segments.len() == 3
                                && ty.segments.iter().all(|s| s.arguments.is_empty())
                                && (ty.segments[0].ident == "self"
                                    || ty.segments[0].ident == "crate")
                            {
                                out.external.push(ChildUse {
                                    at,
                                    root: ty.segments[0].ident == "crate",
                                    child: ty.segments[1].ident.span().byte_range(),
                                    name: ty.segments[2].ident.span().byte_range(),
                                });
                            }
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
                            Some(Expr::Struct(s)) if s.qself.is_none() => Some(&s.path),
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

// Keep recovered names out of the H1 definition/reference tables. A
// completion repair is evidence for one caret only, never a valid file.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Dot {
    pub caret: usize,
    pub owner: String,
    pub names: Vec<String>,
}

impl Dot {
    pub fn recover(text: &str, error: usize, features: &crate::Features) -> Option<Self> {
        // At most one speculative parse. Prefer the token just before the
        // syntax error, falling back to a unique unfinished dot at EOF.
        let mut candidates = text.match_indices('.').filter_map(|(i, _)| {
            let rest = text[i + 1..].trim_start();
            (!text[..i].ends_with('.') && rest.starts_with([';', ')', '}', ']', ',']))
                .then_some(i + 1)
        });
        let prefix = text.get(..error)?.trim_end();
        let caret = if prefix.ends_with('.') && !prefix.ends_with("..") {
            prefix.len()
        } else {
            let first = candidates.next()?;
            if candidates.next().is_some() {
                return None;
            }
            first
        };
        if !text[caret..]
            .trim_start()
            .starts_with([';', ')', '}', ']', ','])
        {
            return None;
        }
        let mut repaired = text.to_owned();
        repaired.insert(caret, 'z');
        if let Some(counter) = &features.counter {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let ast = syn::parse_file(&repaired).ok()?;
        let fields = Fields::collect(&ast);
        let (_, owner) = fields.uses.iter().find(|(at, _)| *at == caret)?;
        let model = ast.items.iter().find_map(|item| match item {
            Item::Struct(s) if s.ident.span().byte_range().start == *owner => Some(s),
            _ => None,
        })?;
        let mut names: Vec<_> = model
            .fields
            .iter()
            .filter_map(|f| f.ident.as_ref())
            .filter(|id| {
                fields
                    .allowed
                    .binary_search(&id.span().byte_range().start)
                    .is_ok()
            })
            .map(ToString::to_string)
            .collect();
        names.sort_unstable();
        names.dedup();
        Some(Self {
            caret,
            owner: model.ident.to_string(),
            names,
        })
    }
}
