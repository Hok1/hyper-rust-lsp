use super::RustProvider;
use hyper_lsp_core::{
    Cancellation, Document, Handle, Operation, Position, Range, Request, Status, byte_offset,
    editor::*, position,
};

fn gap(reason: &str) -> Outcome<Batch> {
    Ok(Batch {
        partial_reason: Some(reason.into()),
        ..Default::default()
    })
}
impl EditorProvider for RustProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            provider: "rust".into(),
            language: "rust".into(),
            major: 1,
            config: serde_json::to_string(&self.target).expect("serializable target"),
            index_version: 24,
            operations: if self.shared.is_some() {
                vec![
                    Kind::Completion,
                    Kind::Hover,
                    Kind::SignatureHelp,
                    Kind::Diagnostics,
                    Kind::CodeActions,
                    Kind::Format,
                ]
            } else {
                vec![]
            },
            max_page: 200,
        }
    }
    fn query(&self, h: &Handle, q: &Query, c: &Cancellation) -> Outcome<Batch> {
        if c.cancelled() {
            return Err(Status::Cancelled);
        }
        if !self.owns(h) || q.workspace_id != h.workspace || q.revision != h.revision() {
            return Err(Status::Stale);
        }
        if let Action::Diagnostics(scope @ (Scope::Project | Scope::Affected(_))) = &q.action {
            return self.diagnostics(h, q, c, scope);
        }
        let doc = q.document.as_ref().ok_or(Status::Unsupported)?;
        let snap = h.read(&q.session_id, &doc.uri).map_err(|_| Status::Stale)?;
        if doc.version != snap.version || snap.revision != q.revision {
            return Err(Status::Stale);
        }
        if let Action::Format {
            selection,
            style,
            newline,
        } = &q.action
        {
            if style != "default" || !matches!(newline.as_str(), "\n" | "\r\n") {
                return Err(Status::Unsupported);
            }
            let packet = self
                .shared
                .as_ref()
                .ok_or(Status::Unsupported)?
                .spacing(&q.session_id, &doc.uri, c)
                .map_err(super::hosted::facts::status)?;
            if packet.syntax.is_some() {
                return gap("invalid Rust syntax; no formatting edits");
            }
            let offsets = packet
                .spacing_offsets()
                .map_err(super::hosted::facts::status)?;
            return format_spacing(&snap.text, *selection, offsets, c);
        }
        if matches!(
            q.action,
            Action::Diagnostics(Scope::File) | Action::CodeActions { .. }
        ) {
            let facts = self
                .shared
                .as_ref()
                .ok_or(Status::Unsupported)?
                .diagnostics(&q.session_id, &doc.uri, c)
                .map_err(super::hosted::facts::status)?;
            let skip = q
                .cursor
                .as_deref()
                .unwrap_or("0")
                .parse()
                .map_err(|_| Status::Stale)?;
            return diagnostic_batch(q, doc, &snap.text, facts, skip, q.limit);
        }
        let (pos, parameter) = match q.action {
            Action::Completion { position, .. } | Action::Hover(position) => (position, None),
            Action::SignatureHelp(cursor) => {
                let i = byte_offset(&snap.text, cursor).map_err(|_| Status::Error)?;
                let packet = self
                    .shared
                    .as_ref()
                    .ok_or(Status::Unsupported)?
                    .load(&q.session_id, &doc.uri, &snap.text, c)
                    .map_err(super::hosted::facts::status)?;
                let Some((offset, n, method, open)) = packet.call(i) else {
                    return gap("no proven Rust call at cursor");
                };
                (
                    position(&snap.text, offset).map_err(|_| Status::Error)?,
                    Some((n, method, open)),
                )
            }
            _ => return Err(Status::Unsupported),
        };
        let request = Request {
            contract: "H1".into(),
            operation: Operation::Definition,
            workspace_id: q.workspace_id.clone(),
            session_id: q.session_id.clone(),
            revision: q.revision,
            request_id: q.request_id.clone(),
            document: Some(doc.clone()),
            position: Some(pos),
            query: None,
            limit: None,
            cursor: None,
            include_declaration: None,
        };
        if matches!(q.action, Action::Completion { .. }) {
            let relative = doc.uri.strip_prefix(&self.root).ok_or(Status::Error)?;
            let file = percent_encoding::percent_decode_str(relative)
                .decode_utf8()
                .map_err(|_| Status::Error)?;
            return self
                .with_snapshot(
                    h,
                    &request,
                    c,
                    Some((
                        &file,
                        byte_offset(&snap.text, pos).map_err(|_| Status::Error)?,
                    )),
                    |engine| complete(&engine.index, &file, &snap.text, q, pos, c),
                )
                .map_err(super::hosted::facts::status)?;
        }
        let page = self
            .run(h, &request, c)
            .map_err(super::hosted::facts::status)?;
        let Some(hit) = page.direct(&request) else {
            return match page.status {
                Status::Ok => Ok(Batch::default()),
                Status::Partial => gap("unresolved or ambiguous Rust binding"),
                s => Err(s),
            };
        };
        let target = h.read(&q.session_id, &hit.uri).map_err(|_| Status::Stale)?;
        if target.revision != q.revision {
            return Err(Status::Stale);
        }
        let packet = self
            .shared
            .as_ref()
            .ok_or(Status::Unsupported)?
            .load(&q.session_id, &hit.uri, &target.text, c)
            .map_err(super::hosted::facts::status)?;
        let declaration = word(&snap.text, pos)?;
        let name_end = byte_offset(&snap.text, declaration.end).map_err(|_| Status::Error)?;
        let suffix = snap.text[name_end..].trim_start();
        let comment = suffix.starts_with("/*") || suffix.starts_with("//");
        let explicit = if comment || suffix.starts_with("::") {
            let name = byte_offset(&snap.text, declaration.start).map_err(|_| Status::Error)?;
            let open = if let Some((_, _, open)) = parameter {
                Some(open)
            } else if doc.uri == hit.uri {
                packet.opening(name)
            } else {
                self.shared
                    .as_ref()
                    .ok_or(Status::Unsupported)?
                    .load(&q.session_id, &doc.uri, &snap.text, c)
                    .map_err(super::hosted::facts::status)?
                    .opening(name)
            };
            open.and_then(|end| snap.text.get(name_end..end))
        } else {
            None
        };
        let Some(row) = packet.declarations().find(|r| r.selection == hit.range) else {
            return gap("declaration not available");
        };
        let Some(mut signature) = row.signature else {
            return gap("signature not available");
        };
        let mut partial_reason = None;
        if let Some(arguments) = explicit {
            // Parse just the two spans on the isolated syn worker. Explicit
            // arguments describe source spelling, never inferred types.
            let mut note = None;
            super::hosted::parse_task(|| {
                if c.cancelled() {
                    return Err(Status::Cancelled);
                }
                // The recorded opening parenthesis bounds this call. Let syn
                // distinguish comment-only trivia from actual type arguments.
                note = if comment && syn::parse_str::<syn::parse::Nothing>(arguments).is_ok() {
                    Some(String::new())
                } else {
                    explicit_bindings(&signature, arguments)
                };
                Ok(())
            })?;
            if let Some(note) = note {
                signature.push_str(&note)
            } else {
                partial_reason =
                    Some("Rust type arguments are not fully explicit or supported".into());
            }
        }
        if let Some((n, method, _)) = parameter {
            let Some(params) = row.parameter_types else {
                return gap("not a callable declaration");
            };
            // Dot syntax supplies the receiver, UFCS passes it explicitly.
            let receiver = usize::from(method);
            let active_parameter = n.checked_add(receiver).filter(|i| *i < params.len());
            return Ok(Batch {
                partial_reason,
                items: vec![Entry::SignatureHelp {
                    signatures: vec![signature],
                    active_signature: 0,
                    active_parameter,
                }],
                ..Default::default()
            });
        }
        Ok(Batch {
            partial_reason,
            items: vec![Entry::Hover {
                declaration,
                signature,
                summary: format!("{} {}", row.kind, row.name),
                source: Location {
                    document: Document {
                        uri: hit.uri.clone(),
                        version: target.version,
                    },
                    range: hit.range,
                },
            }],
            ..Default::default()
        })
    }
}
fn explicit_bindings(signature: &str, arguments: &str) -> Option<String> {
    use syn::{spanned::Spanned, visit::Visit};
    struct Unknown(bool);
    impl<'ast> Visit<'ast> for Unknown {
        fn visit_type_infer(&mut self, _: &syn::TypeInfer) {
            self.0 = true
        }
        fn visit_macro(&mut self, _: &syn::Macro) {
            self.0 = true
        }
        fn visit_type_impl_trait(&mut self, _: &syn::TypeImplTrait) {
            self.0 = true
        }
        fn visit_expr_infer(&mut self, _: &syn::ExprInfer) {
            self.0 = true
        }
    }
    let function = syn::parse_str::<syn::ItemFn>(&format!("{signature} {{}}")).ok()?;
    let parsed = syn::parse_str::<syn::AngleBracketedGenericArguments>(arguments).ok()?;
    let params = &function.sig.generics.params;
    if parsed.colon2_token.is_none() || params.is_empty() || params.len() != parsed.args.len() {
        return None;
    }
    let mut bindings = Vec::new();
    for (param, arg) in params.iter().zip(&parsed.args) {
        let (syn::GenericParam::Type(param), syn::GenericArgument::Type(ty)) = (param, arg) else {
            return None;
        };
        if !param.attrs.is_empty() {
            return None;
        }
        let mut unknown = Unknown(false);
        unknown.visit_type(ty);
        if unknown.0 {
            return None;
        }
        let source = arguments.get(ty.span().byte_range())?;
        bindings.push(format!("{} = {source}", param.ident));
    }
    Some(format!(" [{}]", bindings.join(", ")))
}
pub(super) fn word(text: &str, pos: Position) -> Outcome<Range> {
    let i = byte_offset(text, pos).map_err(|_| Status::Error)?;
    let separator = |ch: char| ch != '_' && !ch.is_alphanumeric();
    let start = text[..i].trim_end_matches(|ch| !separator(ch)).len();
    let end = i + text[i..].find(separator).unwrap_or(text.len() - i);
    Ok(Range {
        start: position(text, start).map_err(|_| Status::Error)?,
        end: position(text, end).map_err(|_| Status::Error)?,
    })
}

// Use the parsed reference at the caret, never a short-name search across files.
fn complete(
    index: &crate::Index,
    file: &str,
    text: &str,
    q: &Query,
    pos: Position,
    c: &Cancellation,
) -> Outcome<Batch> {
    let range = word(text, pos)?;
    let start = byte_offset(text, range.start).map_err(|_| Status::Error)?;
    let caret = byte_offset(text, pos).map_err(|_| Status::Error)?;
    let end = byte_offset(text, range.end).map_err(|_| Status::Error)?;
    let prefix = &text[start..caret];
    let Some(part) = index.parts.get(file) else {
        return gap("module not reachable");
    };
    if start == caret
        && text[..caret].ends_with('.')
        && text[caret..].starts_with('.')
        && !matches!(
            q.action,
            Action::Completion {
                trigger: Some('.'),
                ..
            }
        )
    {
        return gap("range without dot trigger");
    }
    if let Some(dot) = part
        .dot
        .as_ref()
        .filter(|d| d.caret == caret && caret == start && start == end)
    {
        let skip = q
            .cursor
            .as_deref()
            .unwrap_or("0")
            .parse::<usize>()
            .map_err(|_| Status::Stale)?;
        let mut out = Batch {
            partial_reason: Some(
                "Recovered local fields only; original Rust syntax remains incomplete".into(),
            ),
            ..Default::default()
        };
        for (i, name) in dot.names.iter().enumerate().skip(skip) {
            if c.cancelled() {
                return Err(Status::Cancelled);
            }
            if out.items.len() == q.limit {
                out.next_cursor = Some(i.to_string());
                break;
            }
            let path = format!("{}::{}::#field::{name}", part.module, dot.owner);
            out.items.push(Entry::Completion {
                id: format!("{file}:{path}:{caret}"),
                label: name.clone(),
                qualified_name: path.clone(),
                kind: "field".into(),
                type_name: None,
                sort_key: path,
                replace: Edit {
                    range,
                    expected: String::new(),
                    insert: name.clone(),
                },
                imports: vec![],
            });
        }
        return Ok(out);
    }
    let receiver = if let Some((_, owner)) = part.fields.uses.iter().find(|(at, _)| *at == start) {
        part.defs
            .iter()
            .find(|d| d.start == *owner && d.kind == crate::Kind::Struct)
            .map(|d| (d, &part.fields.allowed))
    } else if let Some(usage) = part.fields.external.iter().find(|u| u.at == start) {
        let parent = if usage.root {
            let root = part.module.split("::").next().ok_or(Status::Error)?;
            let mut roots = index.parts.values().filter(|p| p.module == root);
            let Some(parent) = roots.next() else {
                return gap("crate root unavailable");
            };
            if roots.next().is_some() {
                return gap("ambiguous crate root");
            }
            parent
        } else {
            part
        };
        let child = text.get(usage.child.clone()).ok_or(Status::Error)?;
        let name = text.get(usage.name.clone()).ok_or(Status::Error)?;
        if !parent.fields.children.iter().any(|m| m == child) {
            return gap("child module not proven");
        }
        let module = format!("{}::{child}", parent.module);
        let path = format!("{module}::{name}");
        let mut targets = index.parts.values().filter(|p| p.module == module);
        let Some(target) = targets.next() else {
            return gap("module not available");
        };
        if targets.next().is_some()
            || index.incomplete
            || index.relations().conditional.contains(&module)
        {
            return gap("module not proven");
        }
        let mut types = target
            .defs
            .iter()
            .filter(|d| d.kind.is_type() && d.path == path);
        let Some(d) = types.next() else {
            return gap("no visible receiver declaration");
        };
        if types.next().is_some()
            || d.kind != crate::Kind::Struct
            || target.fields.crate_fields.binary_search(&d.start).is_err()
        {
            return gap("unproven receiver type");
        }
        Some((d, &target.fields.crate_fields))
    } else {
        None
    };
    if let Some((d, allowed)) = receiver {
        let scope = format!("{}::#field::", d.path);
        let skip = q
            .cursor
            .as_deref()
            .unwrap_or("0")
            .parse::<usize>()
            .map_err(|_| Status::Stale)?;
        let mut out = Batch {
            partial_reason: Some("Only proven visible fields of a directly typed receiver".into()),
            ..Default::default()
        };
        let mut count = 0;
        for (owner, i) in &index.by_path {
            if c.cancelled() {
                return Err(Status::Cancelled);
            }
            let field = &owner.defs[*i];
            if field.kind != crate::Kind::Field
                || field.file != d.file
                || allowed.binary_search(&field.start).is_err()
            {
                continue;
            }
            let Some(name) = field
                .path
                .strip_prefix(&scope)
                .filter(|s| s.starts_with(prefix))
            else {
                continue;
            };
            if count >= skip {
                if out.items.len() == q.limit {
                    out.next_cursor = Some(count.to_string());
                    break;
                }
                out.items
                    .push(completion(field, name, range, &text[start..end]));
            }
            count += 1;
        }
        return Ok(out);
    }
    let mut refs = part.refs.at(start);
    let Some((row, path)) = refs.next() else {
        return gap("no parsed Rust path");
    };
    if refs.next().is_some() || row.kind != crate::Kind::Reference || text[..start].ends_with('.') {
        return gap("receiver or path is uncertain");
    }
    let Some((scope, ident)) = path.rsplit_once("::") else {
        return gap("unknown scope");
    };
    if ident != &text[start..end] {
        return gap("path segment not resolved");
    }
    let scopes = index.resolve(scope.to_owned());
    // Only an unqualified occurrence in a direct child can inherit a
    // private declaration from this file via a proven parent import.
    let parent_scope = !text[..start].trim_end().ends_with("::")
        && scope
            .rsplit_once("::")
            .is_some_and(|(parent, _)| parent == part.module)
        && !index.relations().unresolved_globs.contains(scope);
    let skip = q
        .cursor
        .as_deref()
        .unwrap_or("0")
        .parse::<usize>()
        .map_err(|_| Status::Stale)?;
    let mut count = 0;
    let mut out = Batch {
        partial_reason: Some(
            "Rust path declarations only; local variables and inferred members are not enumerated"
                .into(),
        ),
        ..Default::default()
    };
    for (owner, i) in &index.by_path {
        if c.cancelled() {
            return Err(Status::Cancelled);
        }
        let d = &owner.defs[*i];
        let Some((module, name)) = d.path.rsplit_once("::") else {
            continue;
        };
        if !name.starts_with(prefix)
            || !matches!(
                d.kind,
                crate::Kind::Function
                    | crate::Kind::Struct
                    | crate::Kind::Enum
                    | crate::Kind::Trait
                    | crate::Kind::Type
            )
        {
            continue;
        }
        if !scopes.contains(module) {
            if !parent_scope || module != part.module || d.file.as_ref() != file {
                continue;
            }
            let key = format!("{scope}::{name}");
            let rel = index.relations();
            if rel.uncertain_imports.contains(&key)
                || !matches!(rel.aliases.get(&key).map(Vec::as_slice),Some([only]) if *only==d.path)
            {
                continue;
            }
        }
        let mut check = d.path.as_str();
        let mut blocked = false;
        while let Some((parent, _)) = check.rsplit_once("::") {
            if index.relations().conditional.contains(check)
                || (index.relations().private.contains(check)
                    && part.module != parent
                    && !part.module.starts_with(&format!("{parent}::")))
            {
                blocked = true;
                break;
            }
            check = parent;
        }
        if blocked {
            continue;
        }
        if count < skip {
            count += 1;
            continue;
        }
        if out.items.len() == q.limit {
            out.next_cursor = Some(count.to_string());
            break;
        }
        out.items
            .push(completion(d, name, range, &text[start..end]));
        count += 1;
    }
    Ok(out)
}

fn completion(d: &crate::Symbol, name: &str, range: Range, expected: &str) -> Entry {
    Entry::Completion {
        id: format!("{}:{}:{}", d.file, d.path, d.start),
        label: name.into(),
        qualified_name: d.path.clone(),
        kind: d.kind.label().into(),
        type_name: None,
        sort_key: d.path.clone(),
        replace: Edit {
            range,
            expected: expected.into(),
            insert: name.into(),
        },
        imports: vec![],
    }
}

// Built-in whitespace rule. Only syn assignment and call separator tokens, never text inside
// strings, comments, macro arguments or tokens outside the selected range.
fn format_spacing(
    text: &str,
    selection: Option<Range>,
    mut offsets: Vec<usize>,
    c: &Cancellation,
) -> Outcome<Batch> {
    let (lo, hi) = if let Some(r) = selection {
        (
            byte_offset(text, r.start).map_err(|_| Status::Error)?,
            byte_offset(text, r.end).map_err(|_| Status::Error)?,
        )
    } else {
        (0, text.len())
    };
    let mut edits = Vec::new();
    offsets.sort_unstable();
    offsets.dedup();
    let mut previous = 0;
    let mut pos = Position {
        line: 0,
        character: 0,
    };
    let mut advance = |offset: usize| {
        for ch in text[previous..offset].chars() {
            if ch == '\n' {
                pos.line += 1;
                pos.character = 0;
            } else {
                pos.character += ch.len_utf16() as u32;
            }
        }
        previous = offset;
        pos
    };
    for i in offsets {
        if c.cancelled() {
            return Err(Status::Cancelled);
        }
        let replacement = match text.as_bytes().get(i) {
            Some(b'=') => " = ",
            Some(b',') => ", ",
            _ => return Err(Status::Error),
        };
        let before = text[..i].trim_end_matches([' ', '\t']);
        let after = text[i + 1..].trim_start_matches([' ', '\t']);
        let start = before.len();
        let end = text.len() - after.len();
        if start < lo
            || end > hi
            || before.ends_with(['\r', '\n'])
            || after.starts_with(['\r', '\n'])
            || after.starts_with(')')
            || text[start..end] == *replacement
        {
            continue;
        }
        let range = Range {
            start: advance(start),
            end: advance(end),
        };
        edits.push(Edit {
            range,
            expected: text[start..end].into(),
            insert: replacement.into(),
        });
    }
    Ok(Batch {
        items: vec![Entry::Format {
            id: "rust.assignment-spacing".into(),
            edits,
        }],
        ..Default::default()
    })
}

const LOCAL_CHECKS: &str =
    "Rust syntax and direct unit/tuple returns only; other types and dependencies unchecked";
fn diagnostic_batch(
    q: &Query,
    doc: &Document,
    text: &str,
    facts: super::hosted::facts::Diagnostics,
    skip: usize,
    limit: usize,
) -> Outcome<Batch> {
    let mut batch = Batch::default();
    if matches!(q.action, Action::Diagnostics(_)) {
        batch.partial_reason = Some(LOCAL_CHECKS.into());
    }
    if matches!(q.action, Action::Diagnostics(_)) && !facts.returns.is_empty() {
        if skip >= facts.returns.len() {
            return Err(Status::Stale);
        }
        let shape = |n: usize| {
            if n == 0 {
                "()".to_string()
            } else {
                format!("a tuple of length {n}")
            }
        };
        for problem in facts.returns.iter().skip(skip).take(limit) {
            let at = |i| position(text, i).map_err(|_| Status::Error);
            let range = Range {
                start: at(problem.span.start)?,
                end: at(problem.span.end)?,
            };
            let actual = problem
                .actual
                .map(shape)
                .unwrap_or_else(|| "a literal".to_string());
            batch.items.push(Entry::Diagnostic {
                id: format!(
                    "rust.return-shape:{}:{}:{}:{}",
                    q.revision, doc.uri, doc.version, problem.span.start
                ),
                location: Location {
                    document: doc.clone(),
                    range,
                },
                severity: Severity::Error,
                rule: "rust.return-shape".into(),
                message: format!("Expected {} but returned {actual}", shape(problem.expected)),
                related: vec![],
                fix_ids: vec![],
            });
        }
        let next = skip + batch.items.len();
        if next < facts.returns.len() {
            batch.next_cursor = Some(next.to_string())
        }
        return Ok(batch);
    }
    if skip != 0 {
        return Err(Status::Stale);
    }
    if let Some((start, end, repair)) = facts.syntax {
        let at = |i| position(text, i).map_err(|_| Status::Error);
        let range = Range {
            start: at(start)?,
            end: at(end)?,
        };
        let id = format!(
            "rust.syntax:{}:{}:{}:{}",
            q.revision, doc.uri, doc.version, start
        );
        let fix = format!("{id}:semicolon");
        if let Action::CodeActions {
            diagnostic_id,
            range: selected,
        } = &q.action
        {
            if diagnostic_id == &id
                && *selected == range
                && let Some(i) = repair
            {
                let pos = at(i)?;
                batch.items.push(Entry::CodeAction {
                    id: fix,
                    title: "Insert missing semicolon".into(),
                    edits: vec![Edit {
                        range: Range {
                            start: pos,
                            end: pos,
                        },
                        expected: String::new(),
                        insert: ";".into(),
                    }],
                });
            }
        } else {
            batch.items.push(Entry::Diagnostic {
                id,
                location: Location {
                    document: doc.clone(),
                    range,
                },
                severity: Severity::Error,
                rule: "rust.syntax".into(),
                message: if repair.is_some() {
                    "Missing semicolon before let"
                } else {
                    "Rust syntax could not be parsed"
                }
                .into(),
                related: vec![],
                fix_ids: repair.map(|_| fix).into_iter().collect(),
            });
        }
    }

    Ok(batch)
}

impl RustProvider {
    fn diagnostics(
        &self,
        h: &Handle,
        q: &Query,
        c: &Cancellation,
        scope: &Scope,
    ) -> Outcome<Batch> {
        use super::hosted::facts::status;
        use hyper_lsp_core::Error;
        let shared = self.shared.as_ref().ok_or(Status::Unsupported)?;
        let (file, row) = q
            .cursor
            .as_deref()
            .unwrap_or("0:0")
            .split_once(':')
            .ok_or(Status::Stale)?;
        let skip = file.parse::<usize>().map_err(|_| Status::Stale)?;
        let offset = row.parse::<usize>().map_err(|_| Status::Stale)?;
        let mut seen = 0;
        let mut out = Batch {
            partial_reason: Some(LOCAL_CHECKS.into()),
            ..Default::default()
        };
        // The editor pins the revision and affected order. Finish manifest
        // traversal even after filling the page so a late denial drops the page.
        let mut visit = |uri: &str, version: Option<i64>| {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            if !uri.ends_with(".rs") {
                return Ok(());
            }
            if !uri.starts_with(&self.root) {
                return Err(Error::Denied);
            }
            if seen < skip {
                seen += 1;
                return Ok(());
            }
            if out.items.len() == q.limit {
                out.next_cursor.get_or_insert_with(|| format!("{seen}:0"));
                return Ok(());
            }
            seen += 1;
            // Borrow through range conversion so the transient source stays
            // charged. Never retry a failed manifest read via resident slots.
            let input;
            let resident;
            let (snap, facts) = if matches!(scope, Scope::Project) {
                input = shared.analyzed_diagnostics(&q.session_id, uri, c)?;
                (&input.0.snapshot, input.1)
            } else {
                // Affected documents carry an expected version. Check it
                // before starting extraction, including on older hosts.
                resident = h.read(&q.session_id, uri)?;
                if resident.revision != q.revision || version != Some(resident.version) {
                    return Err(Error::Stale);
                }
                (&resident, shared.diagnostics(&q.session_id, uri, c)?)
            };
            if snap.revision != q.revision {
                return Err(Error::Stale);
            }
            let doc = Document {
                uri: uri.into(),
                version: snap.version,
            };
            let current = seen - 1;
            let batch = diagnostic_batch(
                q,
                &doc,
                &snap.text,
                facts,
                if current == skip { offset } else { 0 },
                q.limit - out.items.len(),
            )
            .map_err(|_| Error::Invalid)?;
            if let Some(next) = batch.next_cursor {
                out.next_cursor = Some(format!("{current}:{next}"))
            }
            out.items.extend(batch.items);
            Ok(())
        };
        match scope {
            Scope::Affected(docs) => {
                for d in docs {
                    visit(&d.uri, Some(d.version)).map_err(status)?;
                }
            }
            Scope::Project if h.has_manifest() => h
                .visit_files(&q.session_id, q.revision, c, &mut |uri| visit(uri, None))
                .map_err(status)?,
            _ => return Err(Status::Unsupported),
        }
        if c.cancelled() {
            return Err(Status::Cancelled);
        }
        if h.revision() != q.revision || seen < skip {
            return Err(Status::Stale);
        }
        Ok(out)
    }
}
