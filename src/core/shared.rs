//! Opt-in Core-owned file facts. The registration belongs to one authorized root.
use super::hosted::facts::Packet;
use super::*;
use crate::{Features, Index};
use hyper_lsp_core::shared::{Analysis, Runtime, Session};
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct SharedRust {
    working_bytes: usize,
    runtime: Runtime,
    root: String,
    spec: Analysis,
    parses: Arc<AtomicUsize>,
    target: Option<Arc<TrustedLibraryTarget>>,
}
pub(crate) struct Connection {
    pub(super) manifest: bool,
    working_bytes: usize,
    features: Features,
    session: Arc<Session>,
    pub(super) owns_session: bool,
    pub(super) counter: Arc<AtomicUsize>,
    root: String,
    spec: Analysis,
}
impl SharedRust {
    /// Register once. library is the normalized Cargo library name, not an alias.
    pub fn install(rt: &Runtime, root: &str, library: &str, working_bytes: usize) -> Result<Self> {
        Self::install_with_targets(rt, root, library, working_bytes, &[])
    }
    /// Only host-verified targets may be supplied. Unknown and multiple targets
    /// keep conditional declarations unresolved.
    pub fn install_with_targets(
        rt: &Runtime,
        root: &str,
        library: &str,
        working_bytes: usize,
        targets: &[TrustedLibraryTarget],
    ) -> Result<Self> {
        let target = match targets {
            [one] if one.supported() && one.library == library => Some(Arc::new(one.clone())),
            _ => None,
        };
        if library.is_empty()
            || !library.chars().all(|ch| ch.is_alphanumeric() || ch == '_')
            || !root.ends_with('/')
        {
            return Err(Error::Invalid);
        }
        let workspace = rt.scope().to_owned();
        let spec = Analysis {
            provider: "rust".into(),
            version: 6,
            config: serde_json::json!([workspace, root, library, target]).to_string(),
        };
        let parses = Arc::new(AtomicUsize::new(0));
        let features = Features {
            target: target.clone(),
            counter: Some(parses.clone()),
            ..Features::default()
        };
        let prefix = root.to_owned();
        rt.install(spec.clone(), working_bytes, move |uri, text, c| {
            let file = uri
                .strip_prefix(&prefix)
                .filter(|p| p.ends_with(".rs"))
                .ok_or(Error::Denied)?;
            if text.len().saturating_mul(128).saturating_add(4096) > working_bytes {
                return Err(Error::BudgetExceeded);
            }
            let path = percent_encoding::percent_decode_str(file)
                .decode_utf8()
                .map_err(|_| Error::Invalid)?;
            let bytes = hosted::extract(&workspace, &path, uri, text, c, &features)?;
            if bytes.capacity() > working_bytes / 2 {
                return Err(Error::BudgetExceeded);
            }
            Ok(bytes)
        })?;
        Ok(Self {
            working_bytes,
            runtime: rt.clone(),
            root: root.into(),
            spec,
            parses,
            target,
        })
    }
    pub fn parses(&self) -> usize {
        self.parses.load(Ordering::Relaxed)
    }
    pub fn analysis(&self) -> &Analysis {
        &self.spec
    }
    pub fn connect(&self, id: &str, lease: usize) -> Result<(RustProvider, Handle)> {
        self.attach(self.runtime.session(id)?, lease, true, None)
    }
    /// Borrow the host's existing session when multiple languages share it.
    /// Only the owner may detach that session from Core.
    pub fn bind(&self, session: Arc<Session>, lease: usize) -> Result<(RustProvider, Handle)> {
        self.attach(session, lease, false, None)
    }
    /// Bind a borrowed session to the host's authorized, revision-pinned manifest.
    /// Discard both provider and handle after a revision change.
    pub fn bind_with_files(
        &self,
        session: Arc<Session>,
        files: Arc<dyn hyper_lsp_core::shared::WorkspaceFiles>,
        lease: usize,
    ) -> Result<(RustProvider, Handle)> {
        self.attach(session, lease, false, Some(files))
    }
    fn attach(
        &self,
        session: Arc<Session>,
        lease: usize,
        owns_session: bool,
        files: Option<Arc<dyn hyper_lsp_core::shared::WorkspaceFiles>>,
    ) -> Result<(RustProvider, Handle)> {
        if session.handle().workspace != self.runtime.scope() {
            return Err(Error::Denied);
        }
        let manifest = files.is_some();
        let host = files.map_or_else(
            || session.handle(),
            |files| session.handle_with_files(files),
        );
        let mut p = create_provider(host.host, &self.root)?;
        p.target = self.target.clone();
        p.shared = Some(Connection {
            counter: self.parses.clone(),
            owns_session,
            manifest,
            working_bytes: self.working_bytes,
            features: Features {
                counter: Some(self.parses.clone()),
                target: self.target.clone(),
                ..Default::default()
            },
            session,
            root: self.root.clone(),
            spec: self.spec.clone(),
        });
        let h = p.attach(self.runtime.scope(), Value::Null, lease)?;
        Ok((p, h))
    }
}
impl Connection {
    fn temporary_lease(&self, text: &str) -> Result<Lease> {
        if text.len().saturating_mul(128).saturating_add(4096) > self.working_bytes {
            return Err(Error::BudgetExceeded);
        }
        self.session.reserve(self.working_bytes)
    }
    pub(super) fn load(&self, uri: &str, text: &str, c: &Cancellation) -> Result<Packet> {
        self.read::<Option<Packet>>(uri, text, c, |_, hosted| hosted)?
            .ok_or(Error::BudgetExceeded)?
            .restore(text)
    }
    fn read<T: serde::de::DeserializeOwned>(
        &self,
        uri: &str,
        text: &str,
        c: &Cancellation,
        projection: impl for<'a> FnOnce(&'a [u8], &'a [u8]) -> &'a [u8],
    ) -> Result<T> {
        let (resident, temporary, _lease);
        let bytes = match self.session.view(&self.spec, uri) {
            Ok(ticket) => {
                resident = self.session.facts(&ticket, c)?;
                resident.as_slice()
            }
            Err(Error::Missing) if self.manifest => {
                // Only text read by the bound handle. Never inject Saved or
                // mutate the session during a manifest traversal.
                let path = uri
                    .strip_prefix(&self.root)
                    .filter(|p| p.ends_with(".rs"))
                    .ok_or(Error::Denied)?;
                let file = percent_encoding::percent_decode_str(path)
                    .decode_utf8()
                    .map_err(|_| Error::Invalid)?;
                _lease = self.temporary_lease(text)?;
                temporary = hosted::extract(
                    &self.session.handle().workspace,
                    &file,
                    uri,
                    text,
                    c,
                    &self.features,
                )?;
                if temporary.capacity() > self.working_bytes / 2 {
                    return Err(Error::BudgetExceeded);
                }
                temporary.as_slice()
            }
            Err(e) => return Err(e),
        };
        let (header, payload) = bytes.split_at_checked(4).ok_or(Error::Invalid)?;
        let boundary = u32::from_le_bytes(header.try_into().map_err(|_| Error::Invalid)?) as usize;
        let (nav, hosted) = payload
            .split_at_checked(boundary.checked_sub(4).ok_or(Error::Invalid)?)
            .ok_or(Error::Invalid)?;
        serde_json::from_slice(projection(nav, hosted)).map_err(|_| Error::Invalid)
    }
    pub(super) fn index(
        &self,
        files: &Files,
        features: &Arc<Features>,
        c: &Cancellation,
        read: &crate::SourceReader,
    ) -> Result<Arc<Index>> {
        let reuse = crate::Reuse::Shared(self, c, read);
        // Bound the depth of module traversal on the host thread. A fallback
        // parser always runs on an isolated stack, even for a small crate.
        let index = if files.len() <= 32 {
            Index::parse_workspace(files, reuse, features, false, true)?
        } else {
            std::thread::scope(|scope| {
                std::thread::Builder::new()
                    .stack_size(8 * 1024 * 1024)
                    .spawn_scoped(scope, || {
                        Index::parse_workspace(files, reuse, features, false, false)
                    })
                    .map_err(|_| Error::Unavailable)?
                    .join()
                    .map_err(|_| Error::Unavailable)?
            })?
        };
        Ok(Arc::new(index))
    }

    pub(crate) fn leaf(
        &self,
        context: &Index,
        files: &Files,
        (file, text): (&str, &Arc<str>),
        module: &str,
        base: &str,
        c: &Cancellation,
    ) -> Result<Option<Arc<Index>>> {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        let uri = if file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_.-".contains(&b))
        {
            format!("{}{file}", self.root)
        } else {
            url::Url::parse(&self.root)
                .and_then(|root| root.join(file))
                .map_err(|_| Error::Invalid)?
                .into()
        };
        // Manifest-only files have no Core facts ticket. Bind the H1 leaf
        // directly, without building an unused Hosted graph or encoding JSON.
        if self.manifest {
            match self.session.view(&self.spec, &uri) {
                Err(Error::Missing) => {
                    let _lease = self.temporary_lease(text)?;
                    return Ok(Some(context.prepare(files, file, module, base, None, text)));
                }
                Err(e) => return Err(e),
                Ok(_) => {}
            }
        }
        // A root library's target selection cannot be applied to another
        // package or its binary. Retain the original parser in that case.
        if context.configured_target != context.features.target.is_some() {
            return Ok(None);
        }
        let Some(mut part) = self.read::<Option<Index>>(&uri, text, c, |nav, _| nav)? else {
            return Ok(None);
        };
        if part.filename.as_ref() != file
            || part.module != "@"
            || part.configured_target != context.configured_target
        {
            return Err(Error::Invalid);
        }
        part.features = context.features.clone();
        part.source = Some(text.clone());
        part.lines = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        part.module = module.into();
        part.base = base.into();
        part.tauri = context.tauri;
        if !part.tauri {
            for row in &mut part.refs.rows {
                if row.kind == crate::Kind::Managed {
                    row.kind = crate::Kind::Candidate;
                }
            }
        }
        let bind = |s: &str| {
            let Some(rest) = s.strip_prefix('@') else {
                return s.to_owned();
            };
            match rest.split_once('|') {
                Some(("", path)) => Index::qualify(module, path),
                Some((nested, path)) => Index::qualify(&format!("{module}{nested}"), path),
                None => format!("{module}{rest}"),
            }
        };
        for d in &mut part.defs {
            d.file = part.filename.clone();
            d.path = bind(&d.path)
        }
        for name in &mut part.refs.names {
            *name = bind(name).into_boxed_str()
        }
        if let Some(rel) = &mut part.relations {
            rel.private = rel.private.iter().map(|s| bind(s).into()).collect();
            rel.conditional = rel.conditional.iter().map(|s| bind(s)).collect();
            rel.uncertain_imports = rel.uncertain_imports.iter().map(|s| bind(s)).collect();
            for (_, name) in &mut rel.type_uses {
                *name = bind(name)
            }
            for (name, def) in &mut rel.implementations {
                *name = bind(name);
                def.file = part.filename.clone();
                def.path = bind(&def.path)
            }
            for (owner, path, _, _) in &mut rel.globs {
                *owner = bind(owner);
                *path = bind(path)
            }
            rel.aliases = rel
                .aliases
                .iter()
                .map(|(k, v)| (bind(k), v.iter().map(|x| bind(x)).collect()))
                .collect();
            rel.children.retain_mut(|(path, sub, dir)| {
                let inline = dir.as_str();
                let parent = if !path.is_empty() && inline.is_empty() {
                    file.rsplit_once('/').map_or("", |p| p.0)
                } else {
                    base
                };
                *dir = crate::join(parent, inline);
                *sub = bind(sub);
                if path.is_empty() {
                    let flat = format!("{dir}.rs");
                    let nested = crate::join(dir, "mod.rs");
                    *path = match (files.contains_key(&flat), files.contains_key(&nested)) {
                        (true, false) => flat,
                        (false, true) => nested,
                        _ => {
                            part.incomplete = true;
                            return false;
                        }
                    };
                } else {
                    *path = crate::join(dir, path);
                    *dir = path.rsplit_once('/').map_or("", |p| p.0).into();
                }
                true
            });
        }
        Ok(Some(Arc::new(part)))
    }
}
