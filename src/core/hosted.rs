pub(super) mod facts;
mod links;
use super::RustProvider;
pub(super) use facts::extract;
use hyper_lsp_core::{Cancellation, Document, Handle, Position, Range, Status, hosted::*};
pub(super) use links::Continuation;
use std::{
    collections::BTreeSet,
    hash::{DefaultHasher, Hash, Hasher},
};
use syn::{Item, Signature, spanned::Spanned};

type Checked<T> = Result<T, Status>;
fn check(c: &Cancellation) -> Checked<()> {
    if c.cancelled() {
        Err(Status::Cancelled)
    } else {
        Ok(())
    }
}
fn intersects(v: Option<Range>, r: Range) -> bool {
    v.is_none_or(|v| r.start < v.end && r.end > v.start)
}
fn digest(data: impl Hash) -> u64 {
    let mut h = DefaultHasher::new();
    data.hash(&mut h);
    h.finish()
}
fn page<T>(
    q: &HostedQuery,
    key: u64,
    items: impl Iterator<Item = T>,
    gap: bool,
) -> HostedResult<T> {
    let limit = q.scope().limit;
    if !(1..=200).contains(&limit) {
        return Err(Status::Error);
    }
    let prefix = format!("{key:x}.");
    let skip = match q.cursor() {
        None => 0,
        Some(s) => s
            .strip_prefix(&prefix)
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|n| *n > 0 && n.is_multiple_of(limit))
            .ok_or(Status::Stale)?,
    };
    let mut rows: Vec<_> = items.skip(skip).take(limit + 1).collect();
    if skip > 0 && rows.is_empty() {
        return Err(Status::Stale);
    }
    let next_cursor = (rows.len() > limit).then(|| format!("{prefix}{}", skip + limit));
    rows.truncate(limit);
    Ok(Batch {
        items: rows,
        next_cursor,
        partial_reason: gap
            .then(|| "Incomplete Cargo context, conditional or unsupported Rust syntax".into()),
    })
}
impl RustProvider {
    fn budget(&self, h: &Handle, q: &HostedQuery, c: &Cancellation) -> Checked<usize> {
        check(c)?;
        let s = q.scope();
        if !self.owns(h) || h.workspace != s.workspace_id || h.revision() != s.revision {
            return Err(Status::Stale);
        }
        let path = s
            .document
            .uri
            .strip_prefix(&self.root)
            .ok_or(Status::Error)?;
        if !path.ends_with(".rs")
            || path.contains(['\\', '?', '#', ':'])
            || percent_encoding::percent_decode_str(path)
                .decode_utf8()
                .map_err(|_| Status::Error)?
                .split('/')
                .any(|x| matches!(x, "" | "." | "..") || x.contains(['\\', ':', '%']))
        {
            return Err(Status::Error);
        }
        self.binding
            .lock()
            .map_err(|_| Status::Error)?
            .as_ref()
            .filter(|b| b.workspace == h.workspace)
            .map(|b| b.capacity)
            .ok_or(Status::Stale)
    }
}
impl HostedProvider for RustProvider {
    fn relations(&self, h: &Handle, q: &HostedQuery, c: &Cancellation) -> HostedResult<Relation> {
        links::relations(self, h, q, c)
    }
    fn structure(
        &self,
        h: &Handle,
        q: &HostedQuery,
        c: &Cancellation,
    ) -> HostedResult<Declaration> {
        let cap = self.budget(h, q, c)?;
        let s = q.scope();
        let snap = h
            .read(&s.session_id, &s.document.uri)
            .map_err(|_| Status::Error)?;
        if snap.revision != s.revision || snap.version != s.document.version {
            return Err(Status::Stale);
        }
        if snap.text.len() > cap {
            return Err(Status::BudgetExceeded);
        }
        let manifest = h
            .read(&s.session_id, &format!("{}Cargo.toml", self.root))
            .ok();
        let trusted = manifest.as_ref().is_some_and(|m| {
            m.revision == s.revision
                && m.text.len() <= cap - snap.text.len()
                && toml::from_str::<toml::Value>(&m.text)
                    .ok()
                    .and_then(|v| v.get("package")?.get("name")?.as_str().map(str::to_owned))
                    .is_some()
        });
        let key = digest((
            "structure",
            s.generation,
            s.revision,
            &s.document.uri,
            s.document.version,
            &snap.text,
            trusted,
        ));
        let mut model = Model::default();
        if let Some(shared) = &self.shared {
            model.append(
                shared
                    .load(&s.session_id, &s.document.uri, &snap.text, c)
                    .map_err(facts::status)?,
                &s.document,
            );
        } else {
            parse_task(|| model.parse(s, &s.document, &snap.text, "crate", c))?;
        }
        self.budget(h, q, c)?;
        page(
            q,
            key,
            model
                .rows
                .into_iter()
                .filter(|r| intersects(s.visible, r.range)),
            !trusted || model.gap,
        )
    }
}
#[derive(Default)]
struct Model {
    offsets: bool,
    graph: Option<links::Graph>,
    rows: Vec<Declaration>,
    ids: BTreeSet<String>,
    gap: bool,
}
struct File<'a> {
    model: &'a mut Model,
    text: &'a str,
    lines: Vec<usize>,
    workspace: &'a str,
    doc: std::sync::Arc<Document>,
    cancel: &'a Cancellation,
}
impl Model {
    fn parse(
        &mut self,
        s: &Scope,
        doc: &Document,
        text: &str,
        module: &str,
        c: &Cancellation,
    ) -> Checked<()> {
        check(c)?;
        let Ok(ast) = syn::parse_file(text) else {
            self.gap = true;
            return Ok(());
        };
        self.visit(&s.workspace_id, doc, text, module, c, &ast)
    }
    fn visit(
        &mut self,
        workspace: &str,
        doc: &Document,
        text: &str,
        module: &str,
        c: &Cancellation,
        ast: &syn::File,
    ) -> Checked<()> {
        let mut file = File {
            model: self,
            text,
            lines: std::iter::once(0)
                .chain(text.match_indices('\n').map(|(i, _)| i + 1))
                .collect(),
            workspace,
            doc: std::sync::Arc::new(doc.clone()),
            cancel: c,
        };
        file.attrs(&ast.attrs);
        file.items(&ast.items, module, None)
    }
}
pub(super) fn parse_task(f: impl FnOnce() -> Checked<()> + Send) -> Checked<()> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn_scoped(scope, f)
            .map_err(|_| Status::Error)?
            .join()
            .map_err(|_| Status::Error)?
    })
}
impl<'a> File<'a> {
    fn pos(&self, i: usize) -> Position {
        let line = self.lines.partition_point(|n| *n <= i) - 1;
        Position {
            line: line as u32,
            character: self.text[self.lines[line]..i].encode_utf16().count() as u32,
        }
    }
    fn range(&self, span: proc_macro2::Span) -> Range {
        let r = span.byte_range();
        Range {
            start: self.pos(r.start),
            end: self.pos(r.end),
        }
    }
    fn slice(&self, node: &impl Spanned) -> &'a str {
        &self.text[node.span().byte_range()]
    }
    // Extracted presentation strings can contain comments or literal values.
    // Persist only offsets into the exact source authorized again on each read.
    fn capture(&self, part: &str) -> String {
        if !self.model.offsets {
            return part.to_owned();
        }
        let start = part.as_ptr() as usize - self.text.as_ptr() as usize;
        debug_assert_eq!(self.text.get(start..start + part.len()), Some(part));
        format!("{start}:{}", part.len())
    }
    fn signature(&self, vis: &syn::Visibility, sig: &Signature) -> &'a str {
        let r = sig.span().byte_range();
        let start = if matches!(vis, syn::Visibility::Inherited) {
            r.start
        } else {
            vis.span().byte_range().start
        };
        &self.text[start..r.end]
    }
    fn attrs(&mut self, attrs: &[syn::Attribute]) {
        self.model.gap |= attrs.iter().any(|a| {
            ["cfg", "cfg_attr", "path"]
                .iter()
                .any(|k| a.path().is_ident(k))
        });
    }
    // Separate inherent impls can legally have identical headers. Use their
    // associated names, independent of source order, positions and bodies.
    fn inherent_key(&self, item: &Item) -> Checked<Option<u64>> {
        let Item::Impl(block) = item else {
            return Ok(None);
        };
        if block.trait_.is_some() {
            return Ok(None);
        }
        let mut members = Vec::new();
        for member in &block.items {
            check(self.cancel)?;
            let (kind, ident) = match member {
                syn::ImplItem::Fn(f) => ("fn", &f.sig.ident),
                syn::ImplItem::Const(c) => ("const", &c.ident),
                syn::ImplItem::Type(t) => ("type", &t.ident),
                _ => continue,
            };
            members.push(digest((kind, ident.to_string())));
        }
        members.sort_unstable();
        Ok(Some(digest(members)))
    }
    fn add(
        &mut self,
        node: &impl Spanned,
        name: &syn::Ident,
        kind: &str,
        parent: Option<&str>,
        (header, block_key): (&str, Option<u64>),
        sig: Option<&Signature>,
    ) -> Checked<String> {
        check(self.cancel)?;
        let mut normalized = header
            .parse::<proc_macro2::TokenStream>()
            .map(|t| t.to_string())
            .unwrap_or_else(|_| header.to_owned());
        if let Some(key) = block_key {
            normalized.push_str(&format!("\0{key:016x}"));
        }
        let id = format!(
            "rust:{:016x}",
            digest((
                self.workspace,
                &self.doc.uri,
                parent,
                name.to_string(),
                kind,
                normalized
            ))
        );
        if !self.model.ids.insert(id.clone()) {
            self.model.gap = true;
            return Ok(id);
        }
        let parameter_types = sig.map(|f| {
            f.inputs
                .iter()
                .map(|a| match a {
                    syn::FnArg::Receiver(r) if r.colon_token.is_none() => {
                        Some(self.capture(self.slice(r)))
                    }
                    syn::FnArg::Receiver(r) => Some(self.capture(self.slice(r.ty.as_ref()))),
                    syn::FnArg::Typed(t) if matches!(*t.ty, syn::Type::Infer(_)) => None,
                    syn::FnArg::Typed(t) => Some(self.capture(self.slice(t.ty.as_ref()))),
                })
                .collect()
        });
        let return_type = sig.and_then(|f| match &f.output {
            syn::ReturnType::Default => Some("()".into()),
            syn::ReturnType::Type(_, ty) if matches!(**ty, syn::Type::Infer(_)) => None,
            syn::ReturnType::Type(_, ty) => Some(self.capture(self.slice(ty.as_ref()))),
        });
        if let Some(graph) = &mut self.model.graph {
            if let Some(sig) = sig {
                graph.method(self.model.rows.len(), sig);
            }
            graph.docs.push(self.doc.clone());
        }
        self.model.rows.push(Declaration {
            symbol_id: id.clone(),
            parent_id: parent.map(str::to_owned),
            name: name.to_string(),
            kind: kind.into(),
            range: self.range(node.span()),
            selection: self.range(name.span()),
            signature: Some(self.capture(header)),
            parameter_types,
            return_type,
        });
        Ok(id)
    }
    fn fields(&mut self, fields: &syn::Fields, parent: &str) -> Checked<()> {
        for field in fields {
            self.attrs(&field.attrs);
            if let Some(name) = &field.ident {
                self.add(
                    field,
                    name,
                    "field",
                    Some(parent),
                    (self.slice(field), None),
                    None,
                )?;
            }
        }
        Ok(())
    }
    fn items(&mut self, items: &[Item], module: &str, parent: Option<&str>) -> Checked<()> {
        for item in items {
            check(self.cancel)?;
            let (name, kind, attrs, end) = match item {
                Item::Mod(m) => (
                    &m.ident,
                    "module",
                    &m.attrs,
                    m.content.as_ref().map(|(b, _)| b.span.open()),
                ),
                Item::Trait(t) => (&t.ident, "trait", &t.attrs, Some(t.brace_token.span.open())),
                Item::Struct(t) => (
                    &t.ident,
                    "struct",
                    &t.attrs,
                    match &t.fields {
                        syn::Fields::Named(f) => Some(f.brace_token.span.open()),
                        _ => None,
                    },
                ),
                Item::Enum(t) => (&t.ident, "enum", &t.attrs, Some(t.brace_token.span.open())),
                Item::Impl(i) => {
                    let syn::Type::Path(ty) = i.self_ty.as_ref() else {
                        self.model.gap = true;
                        continue;
                    };
                    (
                        &ty.path.segments.last().unwrap().ident,
                        "impl",
                        &i.attrs,
                        Some(i.brace_token.span.open()),
                    )
                }
                Item::Fn(f) => {
                    self.attrs(&f.attrs);
                    self.add(
                        f,
                        &f.sig.ident,
                        "function",
                        parent,
                        (self.signature(&f.vis, &f.sig), None),
                        Some(&f.sig),
                    )?;
                    continue;
                }
                Item::Use(_) => continue,
                _ => {
                    self.model.gap = true;
                    continue;
                }
            };
            self.attrs(attrs);
            let r = item.span().byte_range();
            // syn also stores inner attributes here, after the opening brace.
            // Only outer attributes precede the declaration header.
            let start = attrs
                .iter()
                .rfind(|a| matches!(a.style, syn::AttrStyle::Outer))
                .map_or(r.start, |a| a.span().byte_range().end);
            let header = self.text[start..end.map_or(r.end, |e| e.byte_range().start)].trim();
            let row = self.model.rows.len();
            let id = self.add(
                item,
                name,
                kind,
                parent,
                (header, self.inherent_key(item)?),
                None,
            )?;
            if self.model.rows.len() == row {
                continue;
            }
            if let Some(graph) = &mut self.model.graph {
                graph.record(item, module, name, row);
            }
            match item {
                Item::Mod(m) => {
                    if let Some((_, items)) = &m.content {
                        self.items(items, &format!("{module}::{name}"), Some(&id))?
                    }
                }
                Item::Struct(t) => self.fields(&t.fields, &id)?,
                Item::Enum(t) => {
                    for variant in &t.variants {
                        self.attrs(&variant.attrs);
                        let variant_id = self.add(
                            variant,
                            &variant.ident,
                            "variant",
                            Some(&id),
                            (self.slice(variant), None),
                            None,
                        )?;
                        self.fields(&variant.fields, &variant_id)?;
                    }
                }
                Item::Trait(t) => {
                    for member in &t.items {
                        if let syn::TraitItem::Fn(f) = member {
                            self.attrs(&f.attrs);
                            self.add(
                                f,
                                &f.sig.ident,
                                "method",
                                Some(&id),
                                (self.signature(&syn::Visibility::Inherited, &f.sig), None),
                                Some(&f.sig),
                            )?;
                        } else {
                            self.model.gap = true
                        }
                    }
                }
                Item::Impl(t) => {
                    for member in &t.items {
                        if let syn::ImplItem::Fn(f) = member {
                            self.attrs(&f.attrs);
                            self.add(
                                f,
                                &f.sig.ident,
                                "method",
                                Some(&id),
                                (self.signature(&f.vis, &f.sig), None),
                                Some(&f.sig),
                            )?;
                        } else {
                            self.model.gap = true
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}
