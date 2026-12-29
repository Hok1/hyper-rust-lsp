//! Opt-in Core-owned file facts. The registration belongs to one authorized root.
use super::hosted::facts::Packet;
use super::*;
use crate::{Features, Index};
use hyper_lsp_core::shared::{Analysis, Runtime, Session};
use std::sync::atomic::{AtomicUsize, Ordering};

// This chooses a projection, not a Cargo target. A custom [lib] path
// pointing to main.rs still uses the live Cargo context in leaf().
pub(super) fn library_projection(file: &str, features: &Features) -> bool {
    features.target.is_some() && file != "src/main.rs"
}

pub struct SharedRust {
    working_bytes: usize,
    runtime: Runtime,
    root: String,
    spec: Analysis,
    parses: Arc<AtomicUsize>,
    target: Option<Arc<TrustedLibraryTarget>>,
}
pub(crate) struct Connection {
    host: Arc<dyn HostServices>,
    working_bytes: usize,
    session: Arc<Session>,
    pub(super) owns_session: bool,
    pub(super) counter: Arc<AtomicUsize>,
    root: String,
    pub(super) spec: Analysis,
}
// syn owns an opaque AST and token stream. Charge the larger of the
// host scratch floor and an estimate for source spans plus lexical units.
// Long identifiers do not cost one AST node per byte. Punctuation and
// word starts inside literals and after the first token remain conservative.
// Only discard ordinary line comments before the first token. At that point
// no raw string, macro or block comment can hide the apparent comment prefix.
fn parser_workspace(text: &str, floor: usize, c: &Cancellation) -> Result<usize> {
    let mut units = 0usize;
    let mut word = false;
    let mut preamble = true;
    let mut comment = false;
    for (i, &byte) in text.as_bytes().iter().enumerate() {
        if i % 4096 == 0 && c.cancelled() {
            return Err(Error::Cancelled);
        }
        if comment {
            comment = byte != b'\n';
            continue;
        }
        if preamble && !byte.is_ascii_whitespace() {
            let rest = &text.as_bytes()[i..];
            if rest.starts_with(b"//")
                && !rest.starts_with(b"//!")
                && (!rest.starts_with(b"///") || rest.starts_with(b"////"))
            {
                comment = true;
                continue;
            }
            preamble = false;
        }
        let next = byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii();
        if !byte.is_ascii_whitespace() && (!next || !word) {
            units += 1;
        }
        word = next;
    }
    let tokens = units.saturating_mul(std::mem::size_of::<syn::Item>());
    Ok(floor.max(
        text.len()
            .saturating_mul(std::mem::size_of::<u32>())
            .saturating_add(tokens),
    ))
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
            version: 24,
            config: if target.is_some() {
                serde_json::json!([
                    workspace,
                    root,
                    library,
                    target,
                    "neutral-main-v1",
                    "scope-v1"
                ])
            } else {
                serde_json::json!([workspace, root, library, target, "scope-v1"])
            }
            .to_string(),
        };
        #[cfg(all(windows, feature = "sqlite"))]
        let spec = Analysis {
            config: format!("{}:symbol-names-1:links-2", spec.config),
            ..spec
        };
        let parses = Arc::new(AtomicUsize::new(0));
        let features = Features {
            target: target.clone(),
            counter: Some(parses.clone()),
            ..Features::default()
        };
        let prefix = root.to_owned();
        if working_bytes == 0 {
            return Err(Error::Invalid);
        }
        rt.install_elastic(spec.clone(), move |uri, text, c, out| {
            let file = uri
                .strip_prefix(&prefix)
                .filter(|p| p.ends_with(".rs"))
                .ok_or(Error::Denied)?;
            let path = percent_encoding::percent_decode_str(file)
                .decode_utf8()
                .map_err(|_| Error::Invalid)?;
            let _scratch = out.scratch(parser_workspace(text, working_bytes, c)?)?;
            hosted::extract(&workspace, &path, uri, text, c, &features, out)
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

        let host = files.map_or_else(
            || session.handle(),
            |files| session.handle_with_files(files),
        );
        let mut p = create_provider(host.host, &self.root)?;
        p.target = self.target.clone();
        p.shared = Some(Connection {
            counter: self.parses.clone(),
            owns_session,
            host: p.host.clone(),
            working_bytes: self.working_bytes,
            session,
            root: self.root.clone(),
            spec: self.spec.clone(),
        });
        let h = p.attach(self.runtime.scope(), Value::Null, lease)?;
        Ok((p, h))
    }
}
impl Connection {
    pub(super) fn spacing(
        &self,
        id: &str,
        uri: &str,
        c: &Cancellation,
    ) -> Result<hosted::facts::Spacing> {
        self.read::<Option<hosted::facts::Spacing>>(id, uri, c, |_, hosted| hosted)?
            .ok_or(Error::BudgetExceeded)
    }
    pub(super) fn analyzed_diagnostics(
        &self,
        id: &str,
        uri: &str,
        c: &Cancellation,
    ) -> Result<(
        hyper_lsp_core::shared::AnalyzedSnapshot,
        hosted::facts::Diagnostics,
    )> {
        let input = self.host.read_with_facts(id, &self.spec, uri, c)?;
        let diagnostics = Self::decode::<Option<hosted::facts::Diagnostics>>(
            input.facts.as_slice(),
            |_, hosted| hosted,
        )?
        .ok_or(Error::BudgetExceeded)?;
        Ok((input, diagnostics))
    }
    pub(super) fn diagnostics(
        &self,
        id: &str,
        uri: &str,
        c: &Cancellation,
    ) -> Result<hosted::facts::Diagnostics> {
        self.read::<Option<hosted::facts::Diagnostics>>(id, uri, c, |_, hosted| hosted)?
            .ok_or(Error::BudgetExceeded)
    }
    pub(super) fn load(&self, id: &str, uri: &str, text: &str, c: &Cancellation) -> Result<Packet> {
        self.read::<Option<Packet>>(id, uri, c, |_, hosted| hosted)?
            .ok_or(Error::BudgetExceeded)?
            .restore(text)
    }
    fn read<T: serde::de::DeserializeOwned>(
        &self,
        id: &str,
        uri: &str,
        c: &Cancellation,
        projection: impl for<'a> FnOnce(&'a [u8], &'a [u8]) -> &'a [u8],
    ) -> Result<T> {
        let facts = if self.host.has_manifest() {
            // Joint reads reauthorize and can reuse the H1 projection
            // in memory. Drop the accompanying source before decoding.
            self.host.read_with_facts(id, &self.spec, uri, c)?.facts
        } else {
            self.session
                .facts(&self.session.view(&self.spec, uri)?, c)?
        };
        Self::decode(facts.as_slice(), projection)
    }
    fn decode<T: serde::de::DeserializeOwned>(
        bytes: &[u8],
        projection: impl for<'a> FnOnce(&'a [u8], &'a [u8]) -> &'a [u8],
    ) -> Result<T> {
        let (header, payload) = bytes.split_at_checked(4).ok_or(Error::Invalid)?;
        let boundary = u32::from_le_bytes(header.try_into().map_err(|_| Error::Invalid)?) as usize;
        let (nav, hosted) = payload
            .split_at_checked(boundary.checked_sub(4).ok_or(Error::Invalid)?)
            .ok_or(Error::Invalid)?;
        serde_json::from_slice(projection(nav, hosted)).map_err(|_| Error::Invalid)
    }
    pub(super) fn index(
        &self,
        id: &str,
        files: &Files,
        features: &Arc<Features>,
        c: &Cancellation,
        read: &crate::SourceReader,
        completion: Option<(&str, usize)>,
    ) -> Result<Arc<Index>> {
        let reuse = crate::Reuse::Shared(self, (id, c), read, completion);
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
        (file, input): (&str, &crate::LeafSource),
        module: &str,
        base: &str,
        (id, c): (&str, &Cancellation),
    ) -> Result<Option<Arc<Index>>> {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        let text = &input.text;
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
        // An incompatible Cargo context must use the original source parser.
        // Charge its scratch space even though we skipped joint extraction.
        if context.configured_target != library_projection(file, &context.features) {
            if self.host.has_manifest() {
                let _lease =
                    self.session
                        .reserve(parser_workspace(text, self.working_bytes, c)?)?;
                return Ok(Some(context.prepare(files, file, module, base, None, text)));
            }
            return Ok(None);
        }
        let projection: Option<Index> = match &input.analyzed {
            Some(bound) => Self::decode(bound.facts.as_slice(), |nav, _| nav)?,
            None => self.read(id, &uri, c, |nav, _| nav)?,
        };
        let Some(mut part) = projection else {
            // A null navigation projection is a recorded syntax failure.
            return Ok(Some(Arc::new(Index {
                incomplete: true,
                filename: file.into(),
                source: Some(text.clone()),
                module: module.into(),
                base: base.into(),
                features: context.features.clone(),
                lines: std::iter::once(0)
                    .chain(text.match_indices('\n').map(|(i, _)| i + 1))
                    .collect(),
                ..Index::default()
            })));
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
        // This decoded leaf lives only for this query. The Core fact and its
        // complete use-site table stay intact for later reference pages.
        if !input.bind_occurrences {
            part.refs = Default::default();
        }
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
                        (false, false) if input.projected => return false,
                        _ => {
                            part.incomplete = true;
                            return false;
                        }
                    };
                } else {
                    *path = crate::join(dir, path);
                    if input.projected && !files.contains_key(path) {
                        part.mounts.push(path.clone());
                        return false;
                    }
                    *dir = path.rsplit_once('/').map_or("", |p| p.0).into();
                }
                true
            });
        }
        Ok(Some(Arc::new(part)))
    }
}
