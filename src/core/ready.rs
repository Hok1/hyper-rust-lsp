//! Query plans are ephemeral. Only Core's binding-local coverage witness survives.
use super::*;
use crate::Index;
use hyper_lsp_core::shared::{CandidateQuery, CandidateScope, FactWriter};
pub(super) struct Prepared {
    scope: CandidateScope,
    pending: bool,
}
fn local(path: &str) -> bool {
    // Relative owners are rebound below their declaring module. A qualified
    // impl on crate:: or super:: can instead contribute to another module.
    match path.split_once('|') {
        None => path.starts_with("@::"),
        Some((prefix, tail)) => {
            prefix.starts_with('@') && !tail.split("::").any(|s| matches!(s, "crate" | "super"))
        }
    }
}
// Late binding replaces @module| and relative prefixes, never the last identifier.
fn terminal(path: &str) -> &str {
    let tail = path.split_once('|').map_or(path, |(_, tail)| tail);
    tail.rsplit("::").next().unwrap()
}

const GRAPH: &str = "rust:graph";

pub(super) fn publish(
    file: &str,
    part: Option<&Index>,
    c: &Cancellation,
    out: &mut FactWriter<'_>,
) -> Result<()> {
    // Never elide a module edge, a cfg gap or a definition which can bind
    // outside its own module. Unknown syntax must participate in every plan.
    let _lease = out.scratch(file.len().saturating_mul(2).saturating_add(128))?;
    let mut keys = vec![format!("source:{file}")];
    let _usage;
    if let Some(i) = part
        && !i.incomplete
        && i.relations().children.is_empty()
        && i.defs.iter().all(|d| local(&d.path))
        && !matches!(file.rsplit('/').next(), Some("main.rs" | "lib.rs"))
        && let Some(name) = crate::terminal_name(file)
    {
        keys.push(format!("module:{name}"));
        let rel = i.relations();
        let terms = i
            .refs
            .names
            .iter()
            .map(|p| ("use", terminal(p)))
            .chain(
                rel.implementations
                    .iter()
                    .map(|(p, _)| ("impl", terminal(p))),
            )
            .chain(
                rel.aliases
                    .values()
                    .flatten()
                    .map(|p| ("alias", terminal(p))),
            );
        let mut count = 0usize;
        let bytes = terms.clone().fold(0usize, |sum, (kind, term)| {
            count += 1;
            sum.saturating_add(size_of::<String>() + kind.len() + 1 + term.len())
        });
        if bytes != 0 {
            _usage = out.scratch(bytes)?;
            keys.try_reserve_exact(count)
                .map_err(|_| Error::BudgetExceeded)?;
            for (kind, term) in terms {
                if c.cancelled() {
                    return Err(Error::Cancelled);
                }
                keys.push(format!("{kind}:{term}"));
            }
        }
        if i.pending_modules {
            keys.push("rust:pending".into());
        }
    } else {
        keys.push(GRAPH.into());
    }
    let _names;
    if let Some(index) = part
        && super::symbols::proven(part)
    {
        use super::symbols::MARKER;
        // Publish complete names only. Core seals and deduplicates the file's keys.
        let names = index
            .defs
            .iter()
            .map(|d| d.path.rsplit("::").next().unwrap());
        let bytes = names.clone().fold(0usize, |n, name| {
            n.saturating_add(size_of::<String>() + MARKER.len() + 1)
                .saturating_add(name.len().saturating_mul(3))
        });
        _names = out.scratch(bytes.max(1))?;
        keys.try_reserve_exact(index.defs.len().saturating_add(1))
            .map_err(|_| Error::BudgetExceeded)?;
        keys.push(MARKER.into());
        for name in names {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            keys.push(format!("{MARKER}:{}", name.to_lowercase()));
        }
    }
    out.candidate_keys(&keys)
}

struct Selector<'a> {
    h: &'a Handle,
    scope: &'a CandidateScope,
    r: &'a Request,
    c: &'a Cancellation,
    conn: &'a shared::Connection,
}
impl Selector<'_> {
    fn visit(
        &self,
        keys: Option<&[String]>,
        f: &mut dyn FnMut(&str) -> Result<()>,
    ) -> Result<bool> {
        self.h.host.visit_candidates(
            self.scope,
            CandidateQuery {
                session: &self.r.session_id,
                revision: self.r.revision,
                analysis: &self.conn.spec,
                proven_keys: keys,
            },
            self.c,
            f,
        )
    }
    fn select(&self, keys: &[String], paths: &mut Paths, leases: &mut Vec<Lease>) -> Result<()> {
        let selected = self.visit(Some(keys), &mut |uri| {
            if !paths.contains(uri) {
                leases.push(
                    self.h
                        .host
                        .reserve(uri.len() + std::mem::size_of::<String>())?,
                );
                paths.insert(uri.to_owned());
            }
            Ok(())
        })?;
        if !selected {
            return Err(Error::Stale);
        }
        Ok(())
    }
    fn verify(&self) -> Result<()> {
        self.visit(None, &mut |_| Err(Error::Invalid))?;
        Ok(())
    }
}

impl RustProvider {
    /// Explicit readiness calibration, outside the query path. The host must
    /// rebind after a generation change. False retains ordinary full resolution.
    pub fn prepare_candidates(&self, h: &Handle, session: &str, c: &Cancellation) -> Result<bool> {
        if !self.owns(h) {
            return Err(Error::Denied);
        }
        let conn = self.shared.as_ref().ok_or(Error::Invalid)?;
        self.scope.lock().map_err(|_| Error::Unavailable)?.take();
        let Some(scope) = h.host.prepare_candidates(session, &conn.spec, c)? else {
            return Ok(false);
        };
        self.prepare_scope(h, session, c, scope)
    }

    /// Bind a clean Core membership proof to this session's newer draft revision.
    /// Rebuild Rust topology and cfg uncertainty before using the new scope.
    /// False leaves full resolution enabled. Discard stale or denied bindings.
    pub fn rebind_candidates(
        &self,
        h: &Handle,
        session: &str,
        previous: &CandidateScope,
        c: &Cancellation,
    ) -> Result<bool> {
        if !self.owns(h) {
            return Err(Error::Denied);
        }
        self.scope.lock().map_err(|_| Error::Unavailable)?.take();
        let result = h
            .host
            .rebind_candidates(session, previous, c)
            .and_then(|next| match next {
                Some(scope) => self.prepare_scope(h, session, c, scope),
                None => Ok(false),
            });
        match result {
            Err(Error::BudgetExceeded) => Ok(false),
            other => other,
        }
    }

    fn prepare_scope(
        &self,
        h: &Handle,
        session: &str,
        c: &Cancellation,
        scope: CandidateScope,
    ) -> Result<bool> {
        let Some(pending) = self.topology(h, session, c, &scope, |_, pending| Ok(pending))? else {
            return Ok(false);
        };
        *self.scope.lock().map_err(|_| Error::Unavailable)? =
            Some(Arc::new(Prepared { scope, pending }));
        Ok(true)
    }
    pub(super) fn topology<T>(
        &self,
        h: &Handle,
        session: &str,
        c: &Cancellation,
        scope: &CandidateScope,
        accept: impl FnOnce(&Provider, bool) -> Result<T>,
    ) -> Result<Option<T>> {
        let conn = self.shared.as_ref().ok_or(Error::Invalid)?;
        let r = Request {
            contract: "H1".into(),
            request_id: "calibrate".into(),
            workspace_id: h.workspace.clone(),
            revision: h.revision(),
            session_id: session.into(),
            operation: Operation::WorkspaceSymbol,
            query: Some(String::new()),
            document: None,
            position: None,
            cursor: None,
            include_declaration: None,
            limit: None,
        };
        let selector = Selector {
            h,
            r: &r,
            c,
            scope,
            conn,
        };
        let mut graph = Paths::new();
        let mut leases = Vec::new();
        selector.select(&[GRAPH.into()], &mut graph, &mut leases)?;
        // Preserve the aggregate cfg uncertainty of reachable skipped leaves,
        // without keeping a list of them or reading their bodies on each lookup.
        let mut pending = Paths::new();
        selector.select(&["rust:pending".into()], &mut pending, &mut leases)?;
        let mut conditional = Paths::new();
        for uri in pending.difference(&graph) {
            let relative = uri.strip_prefix(&self.root).ok_or(Error::Denied)?;
            conditional.insert(
                percent_encoding::percent_decode_str(relative)
                    .decode_utf8()
                    .map_err(|_| Error::Invalid)?
                    .into_owned(),
            );
        }
        // Check the complete Cargo topology against all authorized names once.
        // A terminal absent from the graph set has a valid, module-local projection.
        // Reject ambiguous layouts, missing children and incompatible Cargo targets.
        let checked = self.with_plan(
            h,
            &r,
            c,
            None,
            Plan {
                selected: None,
                skeleton: Some(&graph),
                pending: false,
            },
            |engine| {
                if engine.index.incomplete {
                    return Ok(None);
                }
                let pending = conditional
                    .iter()
                    .any(|p| engine.index.parts.contains_key(p));
                accept(engine, pending).map(Some)
            },
        );
        let value = match checked {
            Err(Error::Conflict) => return Ok(None),
            other => other??,
        };
        selector.verify()?;
        Ok(value)
    }

    pub(super) fn projected<T>(
        &self,
        h: &Handle,
        r: &Request,
        c: &Cancellation,
        completion: Option<(&str, usize)>,
        prepared: &Prepared,
        query: impl FnOnce(&Provider) -> T,
    ) -> Result<T> {
        if !self.owns(h) || h.workspace != r.workspace_id {
            return Err(Error::Denied);
        }
        let conn = self.shared.as_ref().ok_or(Error::Invalid)?;
        let selector = Selector {
            h,
            r,
            c,
            scope: &prepared.scope,
            conn,
        };
        let doc = r.document.as_ref().ok_or(Error::Invalid)?;
        let relative = doc.uri.strip_prefix(&self.root).ok_or(Error::Denied)?;
        let file = percent_encoding::percent_decode_str(relative)
            .decode_utf8()
            .map_err(|_| Error::Invalid)?;
        let mut keys = Paths::from([GRAPH.into(), format!("source:{file}")]);
        let mut paths = Paths::new();
        let mut leases = Vec::new();
        selector.select(
            &keys.iter().cloned().collect::<Vec<_>>(),
            &mut paths,
            &mut leases,
        )?;
        let mut answer = Some(query);
        loop {
            let mut added = Vec::new();
            let value = self.with_plan(
                h,
                r,
                c,
                completion,
                Plan {
                    selected: Some(&paths),
                    skeleton: None,
                    pending: prepared.pending,
                },
                |engine| -> Result<Option<T>> {
                    let mut need = |path: &str| {
                        for segment in path.split("::").skip(1) {
                            let key = format!("module:{segment}");
                            if keys.insert(key.clone()) {
                                added.push(key);
                            }
                        }
                    };
                    let index = &engine.index;
                    // Globs expand before lookup. Load each supplying module before trusting
                    // aliases, including when an initially empty glob concealed another route.
                    for part in index.parts.values() {
                        for (_, prefix, _, _) in &part.relations().globs {
                            need(prefix);
                        }
                    }
                    if let Some(part) = index.parts.get(file.as_ref())
                        && let Some(text) = part.source.as_deref()
                    {
                        if completion.is_some() {
                            let pos = r.position.ok_or(Error::Invalid)?;
                            let range =
                                super::editor::word(text, pos).map_err(|_| Error::Invalid)?;
                            let start = hyper_lsp_core::byte_offset(text, range.start)?;
                            for (_, p) in part.refs.at(start) {
                                if let Some((prefix, _)) = p.rsplit_once("::") {
                                    index.resolve_observing(prefix.to_owned(), &mut need);
                                }
                            }
                            for usage in part.fields.external.iter().filter(|u| u.at == start) {
                                if let Some(child) = text.get(usage.child.clone()) {
                                    need(&format!("::{child}"));
                                }
                            }
                            if part.incomplete {
                                for child in &part.fields.children {
                                    need(&format!("::{child}"));
                                }
                            }
                        } else if let Some(pos) = r.position
                            && let Some(at) = index.offset_at(&file, text, &serde_json::json!(pos))
                        {
                            for (_, path) in part.refs.at(at) {
                                index.resolve_observing(path.to_string(), &mut need);
                            }
                            for d in part.defs.iter().filter(|d| (d.start..d.end).contains(&at)) {
                                index.resolve_observing(d.path.clone(), &mut need);
                            }
                        }
                    }
                    if matches!(
                        r.operation,
                        Operation::References | Operation::Implementation
                    ) && let Some(text) = index
                        .parts
                        .get(file.as_ref())
                        .and_then(|p| p.source.as_deref())
                        && let Some(pos) = r.position
                        && let Some(at) = index.offset_at(&file, text, &serde_json::json!(pos))
                    {
                        let targets = index.paths_at(&file, at);
                        let mut names: std::collections::BTreeSet<_> =
                            targets.iter().map(|p| terminal(p)).collect();
                        // A prefix alias preserves the last identifier. A whole-path
                        // rename can change it. Follow reverse edges to a fixed point,
                        // repeating the proof when additional files supply aliases.
                        loop {
                            if c.cancelled() {
                                return Err(Error::Cancelled);
                            }
                            let before = names.len();
                            for (key, values) in &index.relations().aliases {
                                if values.iter().any(|v| names.contains(terminal(v))) {
                                    names.insert(terminal(key));
                                }
                            }
                            if names.len() == before {
                                break;
                            }
                        }
                        // A use can come through a sibling's re-export. Load all
                        // prefix suppliers before checking the candidate's identity.
                        let references = r.operation == Operation::References;
                        for part in index.parts.values() {
                            let mut resolve = |path: &str| {
                                if names.contains(terminal(path)) {
                                    index.resolve_observing(path.to_owned(), &mut need);
                                }
                            };
                            if references {
                                for path in &part.refs.names {
                                    resolve(path);
                                }
                            } else {
                                for (path, _) in &part.relations().implementations {
                                    resolve(path);
                                }
                            }
                        }
                        for term in names {
                            for kind in ["alias", if references { "use" } else { "impl" }] {
                                let key = format!("{kind}:{term}");
                                if keys.insert(key.clone()) {
                                    added.push(key);
                                }
                            }
                        }
                    }
                    // Explicit #[path] children need not share their Rust module name.
                    for part in index.parts.values() {
                        for path in &part.mounts {
                            let key = format!("source:{path}");
                            if keys.insert(key.clone()) {
                                added.push(key);
                            }
                        }
                    }
                    if !added.is_empty() {
                        let mut extra = Paths::new();
                        selector.select(&added, &mut extra, &mut leases)?;
                        extra.retain(|p| !paths.contains(p));
                        if !extra.is_empty() {
                            added = extra.into_iter().collect();
                            return Ok(None);
                        }
                    }
                    Ok(Some(answer.take().ok_or(Error::Invalid)?(engine)))
                },
            )??;
            if let Some(v) = value {
                selector.verify()?;
                return Ok(v);
            }
            paths.extend(added);
        }
    }
}
