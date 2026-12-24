//! Opt-in Core-owned file facts. The registration belongs to one authorized root.
use super::hosted::facts::Packet;
use super::*;
use crate::{Features, Index};
use hyper_lsp_core::shared::{Analysis, Runtime, Session};
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct SharedRust {
    runtime: Runtime,
    root: String,
    spec: Analysis,
    library: String,
    parses: Arc<AtomicUsize>,
    target: Option<Arc<TrustedLibraryTarget>>,
}
pub(super) struct Connection {
    session: Arc<Session>,
    pub(super) owns_session: bool,
    pub(super) counter: Arc<AtomicUsize>,
    root: String,
    spec: Analysis,
    library: String,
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
            version: 3,
            config: serde_json::json!([workspace, root, library, target]).to_string(),
        };
        let parses = Arc::new(AtomicUsize::new(0));
        let features = Features {
            target: target.clone(),
            counter: Some(parses.clone()),
            ..Features::default()
        };
        let prefix = root.to_owned();
        let name = library.to_owned();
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
            let bytes = hosted::extract(&workspace, &name, &path, uri, text, c, &features)?;
            if bytes.capacity() > working_bytes / 2 {
                return Err(Error::BudgetExceeded);
            }
            Ok(bytes)
        })?;
        Ok(Self {
            runtime: rt.clone(),
            root: root.into(),
            spec,
            library: library.into(),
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
        self.attach(self.runtime.session(id)?, lease, true)
    }
    /// Borrow the host's existing session when multiple languages share it.
    /// Only the owner may detach that session from Core.
    pub fn bind(&self, session: Arc<Session>, lease: usize) -> Result<(RustProvider, Handle)> {
        self.attach(session, lease, false)
    }
    fn attach(
        &self,
        session: Arc<Session>,
        lease: usize,
        owns_session: bool,
    ) -> Result<(RustProvider, Handle)> {
        if session.handle().workspace != self.runtime.scope() {
            return Err(Error::Denied);
        }
        let mut p = create_provider(session.clone(), &self.root)?;
        p.target = self.target.clone();
        p.shared = Some(Connection {
            counter: self.parses.clone(),
            owns_session,
            session,
            root: self.root.clone(),
            spec: self.spec.clone(),
            library: self.library.clone(),
        });
        let h = p.attach(self.runtime.scope(), Value::Null, lease)?;
        Ok((p, h))
    }
}
impl Connection {
    pub(super) fn load(&self, uri: &str, text: &str, c: &Cancellation) -> Result<Packet> {
        self.read::<Option<Packet>>(uri, c, |_, hosted| hosted)?
            .ok_or(Error::BudgetExceeded)?
            .restore(text)
    }
    fn read<T: serde::de::DeserializeOwned>(
        &self,
        uri: &str,
        c: &Cancellation,
        projection: impl for<'a> FnOnce(&'a [u8], &'a [u8]) -> &'a [u8],
    ) -> Result<T> {
        let ticket = self.session.view(&self.spec, uri)?;
        let data = self.session.facts(&ticket, c)?;
        let bytes = data.as_slice();
        let (header, payload) = bytes.split_at_checked(4).ok_or(Error::Invalid)?;
        let boundary = u32::from_le_bytes(header.try_into().map_err(|_| Error::Invalid)?) as usize;
        let (nav, hosted) = payload
            .split_at_checked(boundary.checked_sub(4).ok_or(Error::Invalid)?)
            .ok_or(Error::Invalid)?;
        serde_json::from_slice(projection(nav, hosted)).map_err(|_| Error::Invalid)
    }
    // Seed only the reachable conventional library. Index::prepare still checks
    // module, base, source, feature and Tauri identity before accepting a leaf.
    pub(super) fn seed(
        &self,
        files: &Files,
        manifest: Option<&toml::Value>,
        features: &Arc<Features>,
        c: &Cancellation,
    ) -> Result<Index> {
        let mut seed = Index::default();
        let Some(m) = manifest else {
            return Ok(seed);
        };
        let name = m
            .get("lib")
            .and_then(|l| l.get("name"))
            .or_else(|| m.get("package")?.get("name"))
            .and_then(|n| n.as_str());
        if name.map(|n| n.replace('-', "_")).as_ref() != Some(&self.library)
            || features.target.as_ref().is_some_and(|t| {
                m.get("package")
                    .and_then(|v| v.get("name"))
                    .and_then(|v| v.as_str())
                    != Some(t.package.as_str())
            })
            || crate::tauri::supported(m)
            || m.get("lib").and_then(|l| l.get("path")).is_some()
        {
            return Ok(seed);
        }
        let root = url::Url::parse(&self.root).map_err(|_| Error::Invalid)?;
        let mut pending = vec!["src/lib.rs".to_owned()];
        while let Some(path) = pending.pop() {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            if seed.parts.contains_key(&path) {
                continue;
            }
            let Some(text) = files.get(&path) else {
                continue;
            };
            let uri = root.join(&path).map_err(|_| Error::Invalid)?.to_string();
            let Some(mut part) = self.read::<Option<Index>>(&uri, c, |nav, _| nav)? else {
                continue;
            };
            part.features = features.clone();
            part.source = Some(text.clone());
            part.lines = std::iter::once(0)
                .chain(text.match_indices('\n').map(|(i, _)| i + 1))
                .collect();
            if let Some(rel) = &mut part.relations {
                rel.children.retain_mut(|(file, _, base)| {
                    let nested = format!("{base}/mod.rs");
                    match (files.contains_key(file), files.contains_key(&nested)) {
                        (false, true) => *file = nested,
                        (true, false) => {}
                        _ => {
                            part.incomplete = true;
                            return false;
                        }
                    }
                    pending.push(file.clone());
                    true
                });
            }
            seed.parts.insert(path, Arc::new(part));
        }
        Ok(seed)
    }
}
