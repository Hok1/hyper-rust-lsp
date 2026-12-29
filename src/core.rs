//! Embedded H1 adapter. File access, document versions and leases belong to Core.
pub use super::config::TrustedLibraryTarget;
use super::{Files, Provider};
use hyper_lsp_core::{
    Cancellation, Delivery, Description, Error, Handle, HostServices, LanguageProvider, Lease,
    Operation, Page, Request, Result, Status,
};
use serde_json::Value;
use std::sync::{Arc, Mutex};

#[cfg(all(windows, feature = "sqlite"))]
mod ready;
pub(crate) mod shared;
#[cfg(all(windows, feature = "symbol-preview"))]
pub mod symbols;
type Paths = std::collections::BTreeSet<String>;
#[derive(Clone, Copy, Default)]
struct Plan<'a> {
    selected: Option<&'a Paths>,
    skeleton: Option<&'a Paths>,
    pending: bool,
}
pub use shared::SharedRust;
pub struct RustProvider {
    #[cfg(all(windows, feature = "sqlite"))]
    scope: Mutex<Option<Arc<ready::Prepared>>>,
    shared: Option<shared::Connection>,
    host: Arc<dyn HostServices>,
    root: String,
    binding: Mutex<Option<Binding>>,
    target: Option<Arc<TrustedLibraryTarget>>,
}
// The binding already owns its input lease. Only concurrently retained
// inputs exceeding it need additional Core reservations, scoped to this query.
pub(super) struct LiveInputs {
    host: Arc<dyn HostServices>,
    state: Mutex<(usize, Vec<Lease>)>,
}
impl LiveInputs {
    pub(super) fn retain(&self, bytes: usize) -> Result<()> {
        let mut state = self.state.lock().map_err(|_| Error::Unavailable)?;
        if bytes > state.0 {
            let extra = self.host.reserve(bytes - state.0)?;
            state.1.push(extra);
            state.0 = 0;
        } else {
            state.0 -= bytes;
        }
        Ok(())
    }
}
struct Binding {
    workspace: String,
    capacity: usize,
    users: usize,
    _lease: Lease,
    engine: Provider,
    continuation: Option<hosted::Continuation>,
}

pub fn create_provider(host: Arc<dyn HostServices>, root: &str) -> Result<RustProvider> {
    create_provider_with_targets(host, root, &[])
}

/// Construct a fresh scoped provider for each configuration. The host must
/// verify provenance, revoke old requests and use a new workspace identity.
pub fn create_provider_with_targets(
    host: Arc<dyn HostServices>,
    root: &str,
    targets: &[TrustedLibraryTarget],
) -> Result<RustProvider> {
    let target = match targets {
        [one] if one.supported() => Some(Arc::new(one.clone())),
        _ => None,
    };
    let url = url::Url::parse(root).map_err(|_| Error::Invalid)?;
    if url.scheme() != "file"
        || !root.ends_with('/')
        || url.as_str() != root
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::Invalid);
    }
    Ok(RustProvider {
        #[cfg(all(windows, feature = "sqlite"))]
        scope: Mutex::new(None),
        shared: None,
        host,
        root: root.into(),
        binding: Mutex::new(None),
        target,
    })
}
impl RustProvider {
    fn owns(&self, h: &Handle) -> bool {
        Arc::ptr_eq(&self.host, &h.host)
    }
    fn run(&self, h: &Handle, r: &Request, c: &Cancellation) -> Result<Page> {
        let q = serde_json::to_value(r).map_err(|_| Error::Invalid)?;
        let response = self.with_snapshot(h, r, c, None, |engine| {
            engine.query_snapshot(&q, || c.cancelled())
        })?;
        serde_json::from_value(response).map_err(|_| Error::Invalid)
    }
    /// Count the same scoped definitions as workspaceSymbol without paging.
    pub fn index_summary(
        &self,
        h: &Handle,
        session: &str,
        c: &Cancellation,
    ) -> Result<(usize, bool)> {
        let request = Request {
            contract: "H1".into(),
            workspace_id: h.workspace.clone(),
            session_id: session.into(),
            revision: h.revision(),
            request_id: "index".into(),
            operation: Operation::WorkspaceSymbol,
            query: Some(String::new()),
            document: None,
            position: None,
            limit: None,
            cursor: None,
            include_declaration: None,
        };
        self.with_snapshot(h, &request, c, None, |engine| {
            (engine.symbol_count(), engine.is_complete())
        })
    }
    fn with_snapshot<T>(
        &self,
        h: &Handle,
        r: &Request,
        c: &Cancellation,
        completion: Option<(&str, usize)>,
        query: impl FnOnce(&Provider) -> T,
    ) -> Result<T> {
        #[cfg(all(windows, feature = "sqlite"))]
        let scope = self.scope.lock().map_err(|_| Error::Unavailable)?.clone();
        #[cfg(all(windows, feature = "sqlite"))]
        if r.operation == Operation::Definition
            && r.document.is_some()
            && let Some(scope) = scope
        {
            return self.projected(h, r, c, completion, &scope, query);
        }
        self.with_plan(h, r, c, completion, Plan::default(), query)
    }
    fn with_plan<T>(
        &self,
        h: &Handle,
        r: &Request,
        c: &Cancellation,
        completion: Option<(&str, usize)>,
        plan: Plan<'_>,
        query: impl FnOnce(&Provider) -> T,
    ) -> Result<T> {
        if !self.owns(h) || h.workspace != r.workspace_id {
            return Err(Error::Denied);
        }
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        if h.revision() != r.revision {
            return Err(Error::Stale);
        }
        let mut state = self.binding.lock().map_err(|_| Error::Unavailable)?;
        let b = state
            .as_mut()
            .filter(|b| b.workspace == h.workspace)
            .ok_or(Error::Denied)?;
        let mut files = Files::new();
        let mut left = b.capacity;
        let live = Arc::new(LiveInputs {
            host: h.host.clone(),
            state: Mutex::new((b.capacity, Vec::new())),
        });
        let mut document_seen = r.document.is_none();
        let manifest = h.has_manifest();
        let mut requested = None;
        let mut deferred = std::collections::BTreeMap::new();
        let placeholder: Arc<str> = Arc::from("");
        let mut accept = |uri: &str| -> Result<()> {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            if !uri.ends_with(".rs") && !uri.ends_with("/Cargo.toml") {
                return Ok(());
            }
            let relative = uri.strip_prefix(&self.root).ok_or(Error::Denied)?;
            let path = percent_encoding::percent_decode_str(relative)
                .decode_utf8()
                .map_err(|_| Error::Invalid)?;
            if path.contains(['\\', ':', '%', '?', '#'])
                || path.split('/').any(|s| matches!(s, "" | "." | ".."))
            {
                return Err(Error::Denied);
            }
            if self.shared.is_some() && uri.ends_with(".rs") {
                live.retain(path.len())?;
                let name = path.into_owned();
                if let Some(d) = r.document.as_ref().filter(|d| d.uri == uri) {
                    requested = Some((name.clone(), d));
                    document_seen = true;
                }
                if files.insert(name.clone(), placeholder.clone()).is_some() {
                    return Err(Error::Invalid);
                }
                deferred.insert(name, uri.to_owned());
                return Ok(());
            }
            let snapshot = h.read(&r.session_id, uri)?;
            if snapshot.revision != r.revision {
                return Err(Error::Stale);
            }
            if let Some(d) = &r.document
                && d.uri == uri
            {
                if d.version != snapshot.version {
                    return Err(Error::Stale);
                }
                document_seen = true;
            }
            if self.shared.is_some() {
                live.retain(path.len() + snapshot.text.len())?;
            } else {
                left = left
                    .checked_sub(path.len() + snapshot.text.len())
                    .ok_or(Error::BudgetExceeded)?;
            }
            if files.insert(path.into_owned(), snapshot.text).is_some() {
                return Err(Error::Invalid);
            }
            Ok(())
        };
        if let Some(set) = plan.selected {
            for uri in set {
                accept(uri)?;
            }
        } else if manifest {
            h.visit_files(&r.session_id, r.revision, c, &mut accept)?;
        } else {
            for uri in h.list() {
                accept(&uri)?;
            }
        }
        if !document_seen {
            return Err(Error::Missing);
        }
        if let Some(connection) = &self.shared {
            let features = &b.engine.features;
            let read = |file: &str, configured: bool, module: &str| {
                let uri = deferred.get(file).ok_or(Error::Missing)?;
                if let Some(set) = plan.skeleton
                    && !set.contains(uri)
                {
                    // Nonstandard #[path] mounts are selected explicitly by the parent.
                    if !module.contains("::")
                        || configured != shared::library_projection(file, features)
                    {
                        return Err(Error::Conflict);
                    }
                    return Ok(None);
                }
                // Only request a projection the live Cargo context can consume.
                let analyzed =
                    if manifest && configured == shared::library_projection(file, features) {
                        Some(h.read_with_facts(&r.session_id, &connection.spec, uri, c)?)
                    } else {
                        None
                    };
                let plain;
                let snap = if let Some(pair) = &analyzed {
                    &pair.snapshot
                } else {
                    plain = h.read(&r.session_id, uri)?;
                    &plain
                };
                if requested
                    .as_ref()
                    .is_some_and(|(name, d)| name == file && d.version != snap.version)
                {
                    return Err(Error::Stale);
                }
                if snap.revision != r.revision {
                    return Err(Error::Stale);
                }
                let caller = requested.as_ref().is_some_and(|(name, _)| name == file);
                // Joint reads hold the source lease until this leaf is bound.
                // Plain reads need an explicit temporary reservation.
                let temporary = if caller {
                    live.retain(snap.text.len())?;
                    None
                } else if analyzed.is_none() {
                    Some(h.host.reserve(snap.text.len())?)
                } else {
                    None
                };
                Ok(Some(crate::LeafSource {
                    projected: plan.selected.is_some(),
                    calibration: plan.skeleton.is_some(),
                    release: (!caller).then(|| live.clone()),
                    _temporary: temporary,
                    // Definitions (including editor lookups) only resolve uses at
                    // the requested position. All files still supply declarations,
                    // aliases, visibility, cfg and other relations.
                    bind_occurrences: r.operation != Operation::Definition
                        || requested.as_ref().is_none_or(|(name, _)| name == file),
                    text: snap.text.clone(),
                    analyzed,
                }))
            };
            let mut index = connection.index(
                &r.session_id,
                &files,
                &b.engine.features,
                c,
                &read,
                completion,
            )?;
            if plan.pending {
                Arc::get_mut(&mut index)
                    .ok_or(Error::Conflict)?
                    .pending_modules = true;
            }
            // The requested file may be authorized but outside the crate.
            // Validate it without extracting facts for an unreachable source.
            if let Some((name, d)) = &requested
                && !index.parts.contains_key(name)
            {
                let snap = h.read(&r.session_id, &d.uri)?;
                if snap.version != d.version || snap.revision != r.revision {
                    return Err(Error::Stale);
                }
                live.retain(snap.text.len())?;
                files.insert(name.clone(), snap.text);
            } else if let Some((name, _)) = &requested
                && let Some(text) = &index.parts[name].source
            {
                files.insert(name.clone(), text.clone());
            }
            if h.revision() != r.revision {
                return Err(Error::Stale);
            }
            b.engine.bind_shared(files, r.revision, index);
        } else {
            b.engine.bind_snapshot(files, r.revision);
        }
        let response = query(&b.engine);
        if self.shared.is_some() {
            b.engine.clear_shared();
        }
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        if h.revision() != r.revision {
            return Err(Error::Stale);
        }
        Ok(response)
    }
}
impl LanguageProvider for RustProvider {
    fn describe(&self) -> Description {
        use Operation::*;
        Description {
            provider_id: "rust".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            languages: vec!["rust".into()],
            operations: vec![
                Definition,
                Implementation,
                References,
                Hover,
                TypeDefinition,
                WorkspaceSymbol,
                DocumentSymbol,
            ],
            config_version: 1,
            index_version: 1,
        }
    }
    fn attach(&self, workspace: &str, config: Value, lease_bytes: usize) -> Result<Handle> {
        if workspace.is_empty()
            || !(config.is_null() || config.as_object().is_some_and(|o| o.is_empty()))
        {
            return Err(Error::Invalid);
        }
        if lease_bytes == 0 {
            return Err(Error::BudgetExceeded);
        }
        let mut state = self.binding.lock().map_err(|_| Error::Unavailable)?;
        if let Some(b) = state.as_mut() {
            if b.workspace != workspace || b.capacity != lease_bytes {
                return Err(Error::Conflict);
            }
            b.users += 1;
        } else {
            let lease = self.host.reserve(lease_bytes)?;
            let mut engine = super::with_budget(&self.root, workspace, vec![], lease_bytes)
                .map_err(|_| Error::Invalid)?;
            let features = Arc::make_mut(&mut engine.features);
            features.target = self.target.clone();
            features.counter = self.shared.as_ref().map(|s| s.counter.clone());
            *state = Some(Binding {
                workspace: workspace.into(),
                capacity: lease_bytes,
                users: 1,
                _lease: lease,
                engine,
                continuation: None,
            });
        }
        Ok(Handle {
            workspace: workspace.into(),
            host: self.host.clone(),
        })
    }
    fn apply(
        &self,
        h: &Handle,
        changes: &[hyper_lsp_core::Change],
    ) -> Result<hyper_lsp_core::Applied> {
        let state = self.binding.lock().map_err(|_| Error::Unavailable)?;
        if !self.owns(h) || !state.as_ref().is_some_and(|b| b.workspace == h.workspace) {
            return Err(Error::Denied);
        }
        h.apply(changes)
    }
    fn query(&self, h: &Handle, r: &Request, c: &Cancellation, receiver: &mut dyn FnMut(Page)) {
        if !self.owns(h) {
            receiver(r.page(Status::Error, vec![]));
            return;
        }
        let guard = Delivery::begin(h, r, c);
        let page = self.run(h, r, c).unwrap_or_else(|e| {
            r.page(
                match e {
                    Error::Cancelled => Status::Cancelled,
                    Error::Stale => Status::Stale,
                    Error::BudgetExceeded => Status::BudgetExceeded,
                    _ => Status::Error,
                },
                vec![],
            )
        });
        receiver(guard.finish(page))
    }
    fn release(&self, h: &Handle, session: Option<&str>, _: &str) {
        if !self.owns(h) {
            return;
        }
        let mut state = self.binding.lock().unwrap();
        if let Some(b) = state.as_mut().filter(|b| b.workspace == h.workspace) {
            if session.is_none() {
                b.users -= 1;
                if b.users > 0 {
                    return;
                }
                *state = None;
                #[cfg(all(windows, feature = "sqlite"))]
                {
                    self.scope.lock().unwrap_or_else(|e| e.into_inner()).take();
                }
            } else {
                b.continuation = None;
                b.engine.bind_snapshot(Files::new(), h.revision());
            }
            if self.shared.as_ref().is_none_or(|s| s.owns_session) {
                h.release(session);
            }
        }
    }
}
mod editor;
mod hosted;

#[cfg(all(windows, feature = "symbol-preview"))]
impl RustProvider {
    // Test-only: keep one normal Rust binding while streaming the ordinary H1 oracle.
    pub fn symbol_oracle(
        &self,
        h: &Handle,
        c: &Cancellation,
        mut output: impl FnMut(usize, Page),
        terms: &[(&str, usize)],
    ) -> Vec<String> {
        let r:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"symbols","sessionId":"a","revision":h.revision(),"operation":"workspaceSymbol","query":""})).unwrap();
        self.with_snapshot(h, &r, c, None, |engine| {
            for (i, (term, limit)) in terms.iter().enumerate() {
                let mut q = serde_json::to_value(&r).unwrap();
                q["query"] = (*term).into();
                q["limit"] = (*limit).into();
                loop {
                    let page: Page =
                        serde_json::from_value(engine.query_snapshot(&q, || false)).unwrap();
                    assert!(matches!(page.status, Status::Ok | Status::Partial));
                    let cursor = page.next_cursor.clone();
                    output(i, page);
                    if let Some(next) = cursor {
                        q["cursor"] = next.into()
                    } else {
                        break;
                    }
                }
            }
            engine.index.parts.keys().cloned().collect()
        })
        .unwrap()
    }
}
