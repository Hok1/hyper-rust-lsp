// Bind only immediate statements. A nested expression can introduce new
// patterns, imports or macro scopes, so never inherit a proof into it.
use std::collections::BTreeMap;
use syn::{Expr, FnArg, Item, Pat, Stmt, Type};

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Fields {
    pub uses: Vec<(usize, usize)>,
    pub allowed: Vec<usize>,
    pub crate_fields: Vec<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditional_crate_fields: Vec<usize>,
    pub children: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sibling_exports: Vec<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sibling_calls: Vec<usize>,
    pub external: Vec<ChildUse>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ChildUse {
    pub at: usize,
    pub root: bool,
    pub child: std::ops::Range<usize>,
    pub name: std::ops::Range<usize>,
}

pub(super) fn declared(ty: &Type) -> Option<&syn::Path> {
    let Type::Path(p) = (match ty {
        Type::Reference(r) => r.elem.as_ref(),
        other => other,
    }) else {
        return None;
    };
    p.qself.is_none().then_some(&p.path)
}

// These offsets are only consumed after resolving an explicit self:: or
// crate:: child in the caller's own crate. Never use them for dependency paths.
fn crate_visible(vis: &syn::Visibility) -> bool {
    matches!(vis, syn::Visibility::Public(_))
        || matches!(vis,syn::Visibility::Restricted(r) if r.path.is_ident("crate"))
}

fn conflicts(tree: &syn::UseTree) -> bool {
    use syn::UseTree::*;
    let reserved = |id: &syn::Ident| id == "serde" || id == "Serialize" || id == "Deserialize";
    match tree {
        Glob(_) => true,
        Path(p) => conflicts(&p.tree),
        Name(n) => reserved(&n.ident) || n.ident == "self",
        Rename(r) => reserved(&r.rename),
        Group(g) => g.items.iter().any(conflicts),
    }
}

// Deliberately narrow. Only recognize an unconditional import of the two
// derive helpers. Never execute a macro or interpret wire names as Rust names.
fn serde_scope(file: &syn::File) -> bool {
    let mut found = false;
    for item in &file.items {
        match item {
            Item::Use(u) => {
                if u.attrs.is_empty()
                    && let syn::UseTree::Path(path) = &u.tree
                    && path.ident == "serde"
                    && let syn::UseTree::Group(group) = path.tree.as_ref()
                    && group.items.len() == 2
                    && ["Deserialize", "Serialize"].iter().all(|name| {
                        group
                            .items
                            .iter()
                            .any(|item| matches!(item,syn::UseTree::Name(n) if n.ident==*name))
                    })
                {
                    if found {
                        return false;
                    }
                    found = true;
                } else if conflicts(&u.tree) {
                    return false;
                }
            }
            Item::Mod(m)
                if m.ident == "serde" || m.attrs.iter().any(|a| a.path().is_ident("macro_use")) =>
            {
                return false;
            }
            Item::ExternCrate(_) | Item::Macro(_) => return false,
            _ => {}
        }
    }
    found
}

fn known_record(
    attrs: &[syn::Attribute],
    scope: &std::cell::OnceCell<bool>,
    file: &syn::File,
) -> bool {
    use syn::{Meta, Path, Token, punctuated::Punctuated};
    let mut helper = false;
    let mut rename = false;
    for attr in attrs {
        if attr.path().is_ident("doc") {
            continue;
        }
        if attr.path().is_ident("derive") {
            let Ok(paths) = attr.parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)
            else {
                return false;
            };
            for path in paths {
                if path.is_ident("Serialize") || path.is_ident("Deserialize") {
                    helper = true;
                } else if !["Clone", "Debug", "Default", "PartialEq", "Eq", "Copy"]
                    .iter()
                    .any(|name| path.is_ident(*name))
                {
                    return false;
                }
            }
        } else if attr.path().is_ident("serde") && helper && !rename {
            let Ok(Meta::NameValue(pair)) = attr.parse_args::<Meta>() else {
                return false;
            };
            if !pair.path.is_ident("rename_all")
                || !matches!(pair.value,syn::Expr::Lit(v) if matches!(&v.lit,syn::Lit::Str(s) if s.value()=="camelCase"))
            {
                return false;
            }
            rename = true;
        } else {
            return false;
        }
    }
    !helper || *scope.get_or_init(|| serde_scope(file))
}

// Collect syntax evidence before cfg selection. Do not follow aliases,
// macros, nested items or calls whose enclosing body contains attributes.
struct SiblingCalls<'a> {
    offsets: &'a mut Vec<usize>,
    attributed: bool,
}
impl<'ast> syn::visit::Visit<'ast> for SiblingCalls<'_> {
    fn visit_item(&mut self, _: &'ast Item) {}
    fn visit_attribute(&mut self, _: &'ast syn::Attribute) {
        self.attributed = true;
    }
    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let Expr::Path(p) = call.func.as_ref()
            && p.qself.is_none()
            && p.path.leading_colon.is_none()
            && p.path.segments.len() == 3
            && p.path.segments[0].ident == "crate"
            && p.path.segments.iter().all(|s| s.arguments.is_empty())
        {
            self.offsets
                .push(p.path.segments[2].ident.span().byte_range().start);
        }
        syn::visit::visit_expr_call(self, call);
    }
}

impl Fields {
    pub fn collect(file: &syn::File, active: crate::config::Active<'_>) -> Self {
        let mut out = Self::default();
        // These built-ins cannot replace a declaration or alter its visibility.
        // Keep their treatment separate from field and serde evidence.
        let known = |a: &syn::Attribute| {
            crate::literal_doc(a)
                || active.visible_field(std::slice::from_ref(a))
                || a.path().get_ident().is_some_and(|id| {
                    matches!(
                        id.to_string().as_str(),
                        "inline"
                            | "cold"
                            | "allow"
                            | "warn"
                            | "deny"
                            | "forbid"
                            | "expect"
                            | "deprecated"
                            | "must_use"
                            | "track_caller"
                    )
                })
        };
        if file.attrs.iter().all(known) {
            for item in &file.items {
                if let Item::Fn(f) = item
                    && f.attrs.iter().all(known)
                    && f.sig
                        .inputs
                        .iter()
                        .all(|a| matches!(a, FnArg::Typed(t) if t.attrs.is_empty()))
                {
                    if crate_visible(&f.vis)
                        || matches!(&f.vis,syn::Visibility::Restricted(v) if v.path.is_ident("super"))
                    {
                        out.sibling_exports
                            .push(f.sig.ident.span().byte_range().start);
                    }
                    let start = out.sibling_calls.len();
                    let mut calls = SiblingCalls {
                        offsets: &mut out.sibling_calls,
                        attributed: false,
                    };
                    syn::visit::Visit::visit_block(&mut calls, &f.block);
                    if calls.attributed {
                        out.sibling_calls.truncate(start);
                    }
                }
            }
        }
        if !file.attrs.iter().all(crate::literal_doc) {
            return out;
        }
        let scope = std::cell::OnceCell::new();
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
                let record = crate_visible(&s.vis) && known_record(&s.attrs, &scope, file);
                let public = matches!(s.vis, syn::Visibility::Public(_))
                    && structs.get(&s.ident) == Some(&Some(start));
                if public || record {
                    out.crate_fields.push(start);
                }
                for field in &s.fields {
                    if let Some(id) = &field.ident
                        && active.visible_field(&field.attrs)
                    {
                        let offset = id.span().byte_range().start;
                        out.allowed.push(offset);
                        if (public && matches!(field.vis, syn::Visibility::Public(_)))
                            || (record && crate_visible(&field.vis))
                        {
                            out.crate_fields.push(offset);
                            if !field.attrs.is_empty() {
                                out.conditional_crate_fields.push(offset);
                            }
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
                    let mut visitor = Receiver(|base: &Expr, at: usize| {
                        if let Expr::Path(p) = base
                            && let Some(var) = p.path.get_ident()
                            && let Some(ty) = bindings.get(var)
                        {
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
impl<'ast, F: FnMut(&Expr, usize)> syn::visit::Visit<'ast> for Receiver<F> {
    fn visit_expr(&mut self, e: &'ast Expr) {
        match e {
            Expr::Field(field) => {
                if field.attrs.is_empty()
                    && let syn::Member::Named(id) = &field.member
                {
                    (self.0)(&field.base, id.span().byte_range().start);
                }
            }
            // While replacing a field before a method chain, the two dots
            // form a valid range. Record only the gap before a named call.
            Expr::Range(r) => {
                if r.attrs.is_empty()
                    && let syn::RangeLimits::HalfOpen(dots) = &r.limits
                    && let (Some(left), Some(right)) = (&r.start, &r.end)
                    && begins_with_call(right)
                {
                    (self.0)(left, dots.spans[0].byte_range().end);
                }
                return;
            }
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

fn begins_with_call(mut e: &Expr) -> bool {
    loop {
        e = match e {
            Expr::Try(t) => &t.expr,
            Expr::MethodCall(m) => &m.receiver,
            Expr::Call(c) => {
                return matches!(c.func.as_ref(),Expr::Path(p) if p.path.get_ident().is_some());
            }
            _ => return false,
        }
    }
}

// Keep recovered names out of the H1 definition/reference tables. A
// completion repair is evidence for one caret only, never a valid file.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Dot {
    pub caret: usize,
    pub owner: String,
    pub names: Vec<String>,
    pub external: Option<ChildUse>,
    pub children: Vec<String>,
}

impl Dot {
    pub fn recover(
        text: &str,
        error: usize,
        features: &crate::Features,
        active: crate::config::Active<'_>,
    ) -> Option<Self> {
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
        let fields = Fields::collect(&ast, active);
        if let Some(usage) = fields.external.into_iter().find(|u| u.at == caret) {
            return Some(Self {
                caret,
                owner: String::new(),
                names: vec![],
                external: Some(usage),
                children: fields.children,
            });
        }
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
            external: None,
            children: vec![],
            owner: model.ident.to_string(),
            names,
        })
    }
}
