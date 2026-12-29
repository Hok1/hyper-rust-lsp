use super::*;
use crate::{Files, Index, bounded};
use hyper_lsp_core::{Error, Result as CoreResult};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, atomic::Ordering};
use syn::visit::Visit;

#[derive(Serialize, Deserialize)]
pub(in crate::core) struct Packet {
    pub(super) children: Option<Vec<String>>,
    rows: Vec<Row>,
    returns: Vec<ReturnMismatch>,
    calls: Vec<Call>,
    assignments: Vec<usize>,
    pub(in crate::core) syntax: Option<(usize, usize, Option<usize>)>,
    graph: links::Graph,
    gap: bool,
}
#[derive(Serialize, Deserialize)]
struct Row(#[serde(with = "DeclarationWire")] Declaration);
#[derive(Serialize, Deserialize)]
#[serde(remote = "Declaration")]
struct DeclarationWire {
    symbol_id: String,
    parent_id: Option<String>,
    name: String,
    kind: String,
    range: Range,
    selection: Range,
    signature: Option<String>,
    parameter_types: Option<Vec<Option<String>>>,
    return_type: Option<String>,
}
pub(in crate::core) fn status(e: Error) -> Status {
    match e {
        Error::Cancelled => Status::Cancelled,
        Error::BudgetExceeded => Status::BudgetExceeded,
        Error::Stale => Status::Stale,
        _ => Status::Error,
    }
}
impl Packet {
    pub(in crate::core) fn restore(mut self, text: &str) -> CoreResult<Self> {
        fn expand(raw: &mut String, text: &str) -> CoreResult<()> {
            if raw == "()" {
                return Ok(());
            }
            let (start, len) = raw.split_once(':').ok_or(Error::Invalid)?;
            let start = start.parse::<usize>().map_err(|_| Error::Invalid)?;
            let len = len.parse::<usize>().map_err(|_| Error::Invalid)?;
            *raw = text
                .get(start..start.checked_add(len).ok_or(Error::Invalid)?)
                .ok_or(Error::Invalid)?
                .to_owned();
            Ok(())
        }
        for Row(d) in &mut self.rows {
            for part in d
                .signature
                .iter_mut()
                .chain(d.return_type.iter_mut())
                .chain(d.parameter_types.iter_mut().flatten().flatten())
            {
                expand(part, text)?;
            }
        }
        Ok(self)
    }
}
impl Model {
    pub(super) fn append(&mut self, packet: Packet, doc: &Document) {
        if let Some(g) = &mut self.graph {
            g.merge(packet.graph, doc, self.rows.len(), packet.rows.len());
        }
        self.gap |= packet.gap;
        self.rows.extend(packet.rows.into_iter().map(|r| r.0));
    }
}

#[derive(Serialize, Deserialize)]
pub(in crate::core) struct ReturnMismatch {
    pub(in crate::core) span: std::ops::Range<usize>,
    pub(in crate::core) expected: usize,
    pub(in crate::core) actual: Option<usize>,
}

#[derive(Deserialize)]
pub(in crate::core) struct Diagnostics {
    pub(in crate::core) syntax: Option<(usize, usize, Option<usize>)>,
    pub(in crate::core) returns: Vec<ReturnMismatch>,
}

// Only unconditional free functions and direct returns. Never descend into
// macros, closures, async blocks or nested items with independent targets.
fn check_returns(ast: &syn::File, c: &Cancellation) -> Checked<Vec<ReturnMismatch>> {
    use syn::{Expr, ReturnType, Stmt, Type};
    let mut problems = Vec::new();
    if !ast.attrs.iter().all(crate::literal_doc) {
        return Ok(problems);
    }
    for item in &ast.items {
        check(c)?;
        let syn::Item::Fn(f) = item else { continue };
        if !f.attrs.iter().all(crate::literal_doc) {
            continue;
        }
        let expected = match &f.sig.output {
            ReturnType::Default => 0,
            ReturnType::Type(_, ty) => match ty.as_ref() {
                Type::Tuple(t) => t.elems.len(),
                _ => continue,
            },
        };
        for (i, stmt) in f.block.stmts.iter().enumerate() {
            let Stmt::Expr(expr, semi) = stmt else {
                continue;
            };
            let value = match expr {
                Expr::Return(r) if r.attrs.is_empty() => r.expr.as_deref(),
                _ if semi.is_none() && i + 1 == f.block.stmts.len() => Some(expr),
                _ => continue,
            };
            let actual = match value {
                None => Some(0),
                Some(Expr::Lit(l)) if l.attrs.is_empty() => None,
                Some(Expr::Tuple(t))
                    if t.attrs.is_empty()
                        && t.elems
                            .iter()
                            .all(|e| matches!(e,Expr::Lit(l) if l.attrs.is_empty())) =>
                {
                    Some(t.elems.len())
                }
                _ => continue,
            };
            if actual != Some(expected) {
                problems.push(ReturnMismatch {
                    span: value.unwrap_or(expr).span().byte_range(),
                    expected,
                    actual,
                });
            }
        }
    }
    Ok(problems)
}

// v19 stores the start of the Hosted projection before both JSON values.
// Count without allocating a payload, then stream into the one leased buffer.
struct Measure<'a> {
    len: usize,
    cancel: &'a Cancellation,
}
impl std::io::Write for Measure<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.cancel.cancelled() {
            return Err(std::io::ErrorKind::Other.into());
        }
        self.len = self
            .len
            .checked_add(data.len())
            .ok_or(std::io::ErrorKind::InvalidData)?;
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
pub(in crate::core) fn extract(
    workspace: &str,
    file: &str,
    uri: &str,
    text: &str,
    c: &Cancellation,
    features: &crate::Features,
    out: &mut hyper_lsp_core::shared::FactWriter<'_>,
) -> CoreResult<()> {
    parse_task(|| {
        check(c)?;
        if let Some(counter) = &features.counter {
            counter.fetch_add(1, Ordering::Relaxed);
        }
        let parsed = syn::parse_file(text);
        let syntax = parsed.as_ref().err().map(|e| {
            let span = e.span().byte_range();
            let repair = if e.to_string().contains("expected `;`") {
                verified_semicolon(text, span.start, features)
            } else {
                None
            };
            (span.start, span.end, repair)
        });
        let ast = parsed.ok();
        let mut model = Model {
            offsets: true,
            graph: Some(links::Graph::default()),
            ..Default::default()
        };
        let mut hosted_overflow = false;
        let mut calls = Calls::default();
        let mut returns = Vec::new();
        let mut leaf = None;
        let mut children = None;
        if let Some(ast) = ast {
            returns = check_returns(&ast, c)?;
            calls.visit_file(&ast);
            let stem = file.strip_suffix(".rs").unwrap();
            let base = match stem {
                "src/main" | "src/lib" => "src",
                s => s.strip_suffix("/mod").unwrap_or(s),
            };
            let suffix = base.strip_prefix("src").unwrap_or(base).replace('/', "::");
            let doc = Document {
                uri: uri.into(),
                version: 0,
            };
            match model.visit(workspace, &doc, text, &format!("crate{suffix}"), c, &ast) {
                Ok(()) => {}
                Err(Status::BudgetExceeded) => hosted_overflow = true,
                Err(e) => return Err(e),
            }
            let mut guard = bounded::Unsupported::default();
            guard.visit_file(&ast);
            let mut dirs = Vec::new();
            if !guard.conditional
                && bounded::modules(base, &ast.items, &mut dirs, text.len()).is_ok()
            {
                children = Some(dirs);
            }
            // Compute structural Tauri evidence once. The live manifest must
            // still authorize it or every managed call becomes a candidate.
            let mut index = Index {
                module: "@".into(),
                tauri: true,
                configured_target: crate::core::shared::library_projection(file, features),
                features: Arc::new(features.clone()),
                filename: file.into(),
                ..Index::default()
            };
            index.analyze(&Files::new(), file, "@", "", ast);
            index.refs.finish();
            leaf = Some(index);
        } else {
            model.gap = true;
            check(c)?;
            if let Some((error, _, _)) = syntax
                && let Some(dot) = crate::fields::Dot::recover(
                    text,
                    error,
                    features,
                    features.active("@", crate::core::shared::library_projection(file, features)),
                )
            {
                leaf = Some(Index {
                    filename: file.into(),
                    module: "@".into(),
                    configured_target: crate::core::shared::library_projection(file, features),
                    incomplete: true,
                    dot: Some(Box::new(dot)),
                    ..Index::default()
                });
            }
        }
        check(c)?;
        let packet = Packet {
            returns,
            calls: calls.0,
            assignments: calls.1,
            syntax,
            children,
            rows: model.rows.into_iter().map(Row).collect(),
            graph: model.graph.unwrap(),
            gap: model.gap,
        };
        // One Core lease, two independently decodable projections. Neither
        // navigation nor Hosted needs to allocate the other projection.
        let hosted = (!hosted_overflow).then_some(&packet);
        #[cfg(all(windows, feature = "sqlite"))]
        if out.wants_candidate_keys() {
            crate::core::ready::publish(file, leaf.as_ref(), out).map_err(status)?;
        }
        let mut count = Measure { len: 4, cancel: c };
        let failure = |_| {
            if c.cancelled() {
                Status::Cancelled
            } else {
                Status::Error
            }
        };
        serde_json::to_writer(&mut count, &leaf).map_err(failure)?;
        let boundary = u32::try_from(count.len).map_err(|_| Status::BudgetExceeded)?;
        serde_json::to_writer(&mut count, &hosted).map_err(failure)?;
        #[cfg(all(windows, feature = "symbol-preview"))]
        if out.wants_candidate_keys() && crate::core::symbols::proven(leaf.as_ref()) {
            use crate::core::symbols::{MARKER, encode};
            let error = |_| {
                if c.cancelled() {
                    Status::Cancelled
                } else {
                    Status::Error
                }
            };
            let mut size = Measure { len: 0, cancel: c };
            encode(&mut size, text, leaf.as_ref(), c).map_err(error)?;
            let _lease = out.scratch(size.len).map_err(status)?;
            let mut buf = Vec::new();
            buf.try_reserve_exact(size.len)
                .map_err(|_| Status::BudgetExceeded)?;
            encode(&mut buf, text, leaf.as_ref(), c).map_err(error)?;
            out.candidate_section(MARKER, &buf).map_err(status)?;
        }
        out.reserve_output(count.len).map_err(status)?;
        out.append(&boundary.to_le_bytes()).map_err(status)?;
        serde_json::to_writer(&mut *out, &leaf).map_err(failure)?;
        serde_json::to_writer(&mut *out, &hosted).map_err(failure)?;
        Ok(())
    })
    .map_err(|s| match s {
        Status::Cancelled => Error::Cancelled,
        Status::BudgetExceeded => Error::BudgetExceeded,
        _ => Error::Unavailable,
    })?;
    Ok(())
}
impl Packet {
    pub(in crate::core) fn declarations(self) -> impl Iterator<Item = Declaration> {
        self.rows.into_iter().map(|row| row.0)
    }
}

#[derive(Serialize, Deserialize)]
struct Call {
    method: bool,
    name: Option<usize>,
    open: usize,
    close: usize,
    commas: Vec<usize>,
}
#[derive(Default)]
struct Calls(Vec<Call>, Vec<usize>);
impl Calls {
    fn record(
        &mut self,
        method: bool,
        name: Option<&syn::Ident>,
        paren: &syn::token::Paren,
        args: &syn::punctuated::Punctuated<syn::Expr, syn::Token![,]>,
    ) {
        self.0.push(Call {
            method,
            name: name.map(|id| id.span().byte_range().start),
            open: paren.span.open().byte_range().end,
            close: paren.span.close().byte_range().start,
            commas: args
                .pairs()
                .filter_map(|p| p.punct().map(|t| t.span.byte_range().end))
                .collect(),
        });
    }
}
impl<'a> Visit<'a> for Calls {
    fn visit_local(&mut self, local: &'a syn::Local) {
        if let Some(init) = &local.init {
            self.1.push(init.eq_token.span.byte_range().start);
        }
        syn::visit::visit_local(self, local)
    }
    fn visit_expr_assign(&mut self, expr: &'a syn::ExprAssign) {
        self.1.push(expr.eq_token.span.byte_range().start);
        syn::visit::visit_expr_assign(self, expr)
    }
    fn visit_expr_call(&mut self, e: &'a syn::ExprCall) {
        let name = match e.func.as_ref() {
            syn::Expr::Path(p) => p.path.segments.last().map(|s| &s.ident),
            _ => None,
        };
        self.record(false, name, &e.paren_token, &e.args);
        syn::visit::visit_expr_call(self, e);
    }
    fn visit_expr_method_call(&mut self, e: &'a syn::ExprMethodCall) {
        self.record(true, Some(&e.method), &e.paren_token, &e.args);
        syn::visit::visit_expr_method_call(self, e);
    }
}
// Decode only syntax and token positions when formatting.
#[derive(Deserialize)]
pub(in crate::core) struct Spacing {
    pub(in crate::core) syntax: Option<(usize, usize, Option<usize>)>,
    calls: Vec<Call>,
    assignments: Vec<usize>,
}
impl Spacing {
    pub(in crate::core) fn spacing_offsets(self) -> CoreResult<Vec<usize>> {
        let mut offsets = self.assignments;
        for call in self.calls {
            for end in call.commas {
                offsets.push(end.checked_sub(1).ok_or(Error::Invalid)?);
            }
        }
        Ok(offsets)
    }
}
impl Packet {
    pub(in crate::core) fn opening(&self, name: usize) -> Option<usize> {
        self.calls
            .iter()
            .find(|call| call.name == Some(name))?
            .open
            .checked_sub(1)
    }
    pub(in crate::core) fn call(&self, offset: usize) -> Option<(usize, usize, bool, usize)> {
        let call = self
            .calls
            .iter()
            .rev()
            .find(|x| x.open <= offset && offset <= x.close)?;
        Some((
            call.name?,
            call.commas.partition_point(|end| *end <= offset),
            call.method,
            call.open.checked_sub(1)?,
        ))
    }
}

// Limit automatic suggestions to two adjacent let statements. Require a
// successful parse of the complete proposed document before offering an edit.
fn verified_semicolon(text: &str, at: usize, features: &crate::Features) -> Option<usize> {
    if !text.get(at..)?.starts_with("let ") {
        return None;
    }
    let before = text.get(..at)?;
    let end = before.trim_end().len();
    if !before[end..].contains('\n') {
        return None;
    }
    let line = before[..end].lines().next_back()?.trim_start();
    if !line.starts_with("let ") || line.contains("//") || !line.contains('=') {
        return None;
    }
    let mut fixed = text.to_string();
    fixed.insert(end, ';');
    if let Some(counter) = &features.counter {
        counter.fetch_add(1, Ordering::Relaxed);
    }
    syn::parse_file(&fixed).ok().map(|_| end)
}
