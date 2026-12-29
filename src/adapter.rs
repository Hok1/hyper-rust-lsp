#[path = "stdio.rs"]
mod stdio;
use super::*;
#[doc(hidden)]
pub use stdio::serve_stdio;
pub struct Provider {
    dependencies: Map<(String, String), Provider>,
    pub(super) features: Arc<Features>,
    revision: u64,
    epoch: u64,
    budget: usize,
    root: String,
    workspace: String,
    files: Files,
    pub(super) index: Arc<Index>,
    sessions: Map<String, Snapshot>,
}
pub fn create_provider(
    root: &str,
    workspace: &str,
    files: Vec<(&str, &str)>,
) -> Result<Provider, &'static str> {
    with_budget(root, workspace, files, 20_000_000)
}
pub fn with_budget(
    root: &str,
    workspace: &str,
    files: Vec<(&str, &str)>,
    budget: usize,
) -> Result<Provider, &'static str> {
    let mut base = url::Url::parse(root).map_err(|_| "invalid root")?;
    if base.scheme() != "file" || base.query().is_some() || base.fragment().is_some() {
        return Err("invalid root");
    }
    if !base.path().ends_with('/') {
        base.path_segments_mut()
            .map_err(|_| "invalid root")?
            .push("");
    }
    let (files, budget) = snapshot(files, budget)?;
    let features = Arc::default();
    let index = Index::build_with_workers(&files, None, &features, !cfg!(feature = "serial-init"));
    Ok(Provider {
        dependencies: Map::new(),
        features,
        revision: 1,
        epoch: 0,
        budget,
        root: base.into(),
        workspace: workspace.into(),
        files,
        index,
        sessions: Map::new(),
    })
}
fn snapshot(files: Vec<(&str, &str)>, budget: usize) -> Result<(Files, usize), &'static str> {
    let count = files.len();
    let bytes = files.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>();
    let budget = budget.checked_sub(bytes).ok_or("budgetExceeded")?;
    if files.iter().any(|(k, _)| {
        k.contains(['\\', ':', '%', '?', '#']) || k.split('/').any(|s| matches!(s, "" | "." | ".."))
    }) {
        return Err("permission");
    }
    let files: Files = files
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    if files.len() != count {
        return Err("duplicate file");
    }
    Ok((files, budget))
}
struct Snapshot {
    files: Files,
    index: Arc<Index>,
    versions: Map<String, u64>,
}
fn empty(q: &Value, status: &str) -> Value {
    json!({"contract":"H1","workspaceId":q["workspaceId"],"sessionId":q["sessionId"],"requestId":q["requestId"],"revision":q["revision"],"items":[],"nextCursor":null,"complete":false,"status":status})
}
impl Provider {
    pub(super) fn relative(&self, uri: &str) -> Option<String> {
        let raw = uri.strip_prefix(&self.root)?;
        let path = percent_encoding::percent_decode_str(raw)
            .decode_utf8()
            .ok()?
            .into_owned();
        ((self.files.contains_key(&path)
            || self
                .sessions
                .values()
                .any(|s| s.versions.contains_key(&path)))
            && self.uri(&path) == uri)
            .then_some(path)
    }
    fn uri(&self, path: &str) -> String {
        // Relative components were validated at snapshot admission.
        if path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'))
        {
            return format!("{}{path}", self.root);
        }
        url::Url::parse(&self.root)
            .unwrap()
            .join(path)
            .unwrap()
            .into()
    }
    pub fn release(&mut self, session: &str) {
        self.epoch += 1;
        self.sessions.remove(session);
    }
    /// Active features are explicit per library crate. Unknown targets stay ambiguous.
    pub fn set_features(&mut self, krate: &str, active: &[&str]) {
        let names = active.iter().map(|s| s.to_string()).collect();
        if self.features.by_crate.get(krate) == Some(&names) {
            return;
        }
        Arc::make_mut(&mut self.features)
            .by_crate
            .insert(krate.to_owned(), names);
        self.index = Index::build(&self.files, None, &self.features);
        for s in self.sessions.values_mut() {
            s.index = Index::build(&s.files, Some(&self.index), &self.features);
        }
        self.revision += 1;
    }
    /// Replace an authorized set atomically. Removed paths with open drafts
    /// remain visible only to their session until close.
    pub fn replace_files(
        &mut self,
        revision: u64,
        input: Vec<(&str, &str)>,
    ) -> Result<u64, &'static str> {
        if revision != self.revision {
            return Err("stale");
        }
        let total = self.budget
            + self
                .files
                .iter()
                .map(|(k, v)| k.len() + v.len())
                .sum::<usize>();
        let (files, budget) = snapshot(input, total)?;
        if budget < self.used_overlays() {
            return Err("budgetExceeded");
        }
        if files == self.files {
            return Ok(self.revision);
        }
        let same_paths = files.keys().eq(self.files.keys());
        self.index = Index::build(&files, same_paths.then_some(&self.index), &self.features);
        for s in self.sessions.values_mut() {
            let mut view = files.clone();
            for path in s.versions.keys() {
                view.insert(path.clone(), s.files[path].clone());
            }
            s.files = view;
            s.index = Index::build(&s.files, Some(&self.index), &self.features);
        }
        self.files = files;
        self.budget = budget;
        self.revision += 1;
        Ok(self.revision)
    }
    /// Mount only source text already authorized and supplied by the host.
    /// No filesystem, registry, or compiler access is performed.
    pub fn attach_dependency(
        &mut self,
        owner: &str,
        alias: &str,
        root: &str,
        input: Vec<(&str, &str)>,
    ) -> Result<(), &'static str> {
        let key = (owner.to_owned(), alias.to_owned());
        if self.dependencies.contains_key(&key) || alias.is_empty() || alias.contains("::") {
            return Err("invalid dependency");
        }
        let available = self.budget - self.used_overlays();
        let dep = with_budget(root, &self.workspace, input, available)?;
        if dep.root.starts_with(&self.root)
            || self.root.starts_with(&dep.root)
            || !dep
                .index
                .parts
                .values()
                .any(|p| !p.module.contains("::") && !p.module.ends_with("#bin"))
        {
            return Err("invalid dependency");
        }
        self.budget -= available - dep.budget;
        self.dependencies.insert(key, dep);
        self.revision += 1;
        Ok(())
    }
    pub fn detach_dependency(&mut self, owner: &str, alias: &str) {
        if let Some(dep) = self.dependencies.remove(&(owner.into(), alias.into())) {
            self.budget += dep
                .files
                .iter()
                .map(|(k, v)| k.len() + v.len())
                .sum::<usize>();
            self.revision += 1;
        }
    }
    fn external(
        &self,
        index: &Index,
        file: &str,
        text: &str,
        q: &Value,
    ) -> Option<(&Provider, Vec<Symbol>)> {
        let offset = index.offset_at(file, text, &q["position"])?;
        let mut answer = None;
        for path in index.paths_at(file, offset) {
            let Some((owner, tail)) = path.split_once("::") else {
                continue;
            };
            let Some((alias, rest)) = tail.split_once("::") else {
                continue;
            };
            let Some(dep) = self
                .dependencies
                .get(&(owner.trim_end_matches("#bin").into(), alias.into()))
            else {
                continue;
            };
            let root = &dep
                .index
                .parts
                .values()
                .find(|part| !part.module.contains("::") && !part.module.ends_with("#bin"))?
                .module;
            let target = format!("{root}::{rest}");
            if dep.index.relations().private.iter().any(|p| {
                target == p.as_ref()
                    || target
                        .strip_prefix(p.as_ref())
                        .is_some_and(|suffix| suffix.starts_with("::"))
            }) {
                continue;
            }
            let paths = dep.index.resolve(target);
            let defs: Vec<_> = dep
                .index
                .definitions()
                .filter(|s| {
                    paths.contains(&s.path)
                        && (q["operation"] != "typeDefinition" || s.kind.is_type())
                })
                .cloned()
                .collect();
            if !defs.is_empty() {
                if answer.is_some() {
                    return None;
                }
                answer = Some((dep, defs));
            }
        }
        answer
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// The host must supply the disk-confirmed text, never a speculative editor buffer.
    pub fn confirm_save(
        &mut self,
        uri: &str,
        revision: u64,
        text: &str,
    ) -> Result<u64, &'static str> {
        if self.revision != revision {
            return Err("stale");
        }
        let file = self.relative(uri).ok_or("permission")?;
        let available = self.budget + self.files.get(&file).ok_or("permission")?.len();
        let budget = available.checked_sub(text.len()).ok_or("budgetExceeded")?;
        if self.used_overlays() > budget {
            return Err("budgetExceeded");
        }
        Ok(self.commit_saved(file, text.into(), budget))
    }
    fn commit_saved(&mut self, file: String, content: Arc<str>, budget: usize) -> u64 {
        self.files.insert(file.clone(), content.clone());
        self.index = Index::build(&self.files, Some(&self.index), &self.features);
        for s in self.sessions.values_mut() {
            if !s.versions.contains_key(&file) {
                s.files.insert(file.clone(), content.clone());
                s.index = Index::build(&s.files, Some(&s.index), &self.features);
            }
        }
        self.budget = budget;
        self.revision += 1;
        self.revision
    }
    fn used_overlays(&self) -> usize {
        self.sessions
            .values()
            .flat_map(|s| s.versions.keys().map(|k| s.files[k].len()))
            .sum()
    }
    pub fn apply(
        &mut self,
        session: &str,
        uri: &str,
        version: u64,
        text: &str,
    ) -> Result<(), &'static str> {
        let binding = self.relative(uri);
        let file = binding.as_deref().ok_or("permission")?;
        if !self.files.contains_key(file)
            && !self
                .sessions
                .get(session)
                .is_some_and(|s| s.versions.contains_key(file))
        {
            return Err("permission");
        }
        let replaced = self
            .sessions
            .get(session)
            .filter(|s| s.versions.contains_key(file))
            .map_or(0, |s| s.files[file].len());
        let used = self.used_overlays() - replaced;
        if used + text.len() > self.budget {
            return Err("budgetExceeded");
        }
        let snap = self
            .sessions
            .entry(session.into())
            .or_insert_with(|| Snapshot {
                files: self.files.clone(),
                index: self.index.clone(),
                versions: Map::new(),
            });
        if snap.versions.get(file).is_some_and(|old| version <= *old) {
            return Err("stale");
        }
        self.epoch += 1;
        snap.versions.insert(file.into(), version);
        if snap.files[file].as_ref() != text {
            snap.files.insert(file.into(), text.into());
            snap.index = if snap.files == self.files {
                self.index.clone()
            } else {
                Index::build(&snap.files, Some(&snap.index), &self.features)
            };
        }
        Ok(())
    }
    pub fn query(&self, q: &Value) -> Value {
        self.query_with(q, &std::sync::atomic::AtomicBool::new(false))
    }
    pub fn query_with(&self, q: &Value, cancel: &std::sync::atomic::AtomicBool) -> Value {
        self.evaluate(
            q,
            || cancel.load(std::sync::atomic::Ordering::Acquire),
            false,
        )
    }
    // The Core adapter has checked the exact version and supplied the session view.
    pub(crate) fn query_snapshot(&self, q: &Value, stopped: impl Fn() -> bool) -> Value {
        self.evaluate(q, stopped, true)
    }
    fn evaluate(&self, q: &Value, stopped: impl Fn() -> bool, validated: bool) -> Value {
        if stopped() {
            return empty(q, "cancelled");
        }
        if q["sessionId"].as_str().is_none_or(str::is_empty)
            || q["requestId"].is_null()
            || !q["revision"].is_u64()
            || !q["operation"].is_string()
            || (q["operation"] == "references" && !q["includeDeclaration"].is_boolean())
            || (q["operation"] == "workspaceSymbol" && !q["query"].is_string())
            || (matches!(
                q["operation"].as_str(),
                Some("definition" | "implementation" | "typeDefinition" | "hover" | "references")
            ) && (!q["position"]["line"].is_u64() || !q["position"]["character"].is_u64()))
        {
            return empty(q, "error");
        }
        if !matches!(
            q["operation"].as_str(),
            Some(
                "typeDefinition"
                    | "hover"
                    | "workspaceSymbol"
                    | "documentSymbol"
                    | "definition"
                    | "implementation"
                    | "references"
            )
        ) {
            return empty(q, "unsupported");
        }
        let global = q["operation"] == "workspaceSymbol" && q["document"].is_null();
        let binding = q["document"]["uri"].as_str().and_then(|s| self.relative(s));
        let file = binding.as_deref().unwrap_or("");
        if q["contract"] != "H1"
            || q["workspaceId"] != self.workspace
            || (!global
                && !self.files.contains_key(file)
                && !q["sessionId"]
                    .as_str()
                    .and_then(|s| self.sessions.get(s))
                    .is_some_and(|s| s.versions.contains_key(file)))
        {
            return empty(q, "error");
        }
        let snap = q["sessionId"].as_str().and_then(|s| self.sessions.get(s));
        let version = snap
            .and_then(|s| s.versions.get(file))
            .copied()
            .unwrap_or(1);
        if q["revision"] != self.revision
            || (!validated && !global && q["document"]["version"] != version)
        {
            return empty(q, "stale");
        }
        let (files, index) = snap.map_or((&self.files, &self.index), |s| (&s.files, &s.index));
        let limit = q["limit"].as_u64().unwrap_or(50).clamp(1, 200) as usize;
        let prefix = || {
            let mut key = q.clone();
            let fields = key.as_object_mut().unwrap();
            fields.remove("cursor");
            fields.remove("requestId");
            use std::hash::{DefaultHasher, Hash, Hasher};
            let mut h = DefaultHasher::new();
            (self.epoch, key).hash(&mut h);
            format!("{:x}.", h.finish())
        };
        let offset = if q["cursor"].is_null() {
            0
        } else {
            let Some(n) = q["cursor"]
                .as_str()
                .and_then(|s| s.strip_prefix(&prefix()))
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|n| *n > 0 && n.is_multiple_of(limit))
            else {
                return empty(q, "stale");
            };
            n
        };
        let paged = matches!(
            q["operation"].as_str(),
            Some("workspaceSymbol" | "documentSymbol" | "references" | "implementation")
        );
        let mut window = MatchWindow {
            skip: offset,
            count: limit + 1,
            conditional_impl: false,
        };
        let mut defs = index.lookup(files, file, q, &mut window);
        let mut origin = self;
        let mut sources = files;
        let mut locations = index;
        if defs.is_empty()
            && !self.dependencies.is_empty()
            && matches!(
                q["operation"].as_str(),
                Some("definition" | "typeDefinition")
            )
            && let Some((dep, found)) = self.external(index, file, &files[file], q)
        {
            origin = dep;
            sources = &dep.files;
            locations = &dep.index;
            defs = found;
        }
        // A references query can omit the declaration entirely. Check the
        // resolved input field rather than only the returned occurrence rows.
        let conditional_field = q["operation"] == "references"
            && index
                .offset_at(file, &files[file], &q["position"])
                .is_some_and(|offset| {
                    index.paths_at(file, offset).iter().any(|path| {
                        path.rsplit_once("::#field::").is_some_and(|(owner, _)| {
                            let conditional = &index.relations().conditional;
                            conditional.contains(path) || conditional.contains(owner)
                        })
                    })
                });
        let ambiguous = conditional_field
            || matches!(
                q["operation"].as_str(),
                Some("typeDefinition" | "definition" | "hover")
            ) && (index.candidate(&defs, file, &files[file], &q["position"])
                || defs.len() > 1
                || defs.iter().any(|d| {
                    if std::ptr::eq(self, origin) {
                        index.uncertain(d, file, &files[file], &q["position"])
                    } else {
                        locations.relations().conditional.contains(&d.path)
                    }
                }));
        let conditional_impl = |d: &Symbol| {
            q["operation"] == "implementation"
                && index.parts[d.file.as_ref()]
                    .relations()
                    .conditional_impls
                    .contains(&d.start)
        };
        // Paged queries already skipped the cursor prefix while borrowing
        // declarations. Other operations need the full set for ambiguity checks.
        let skip = if paged { 0 } else { offset };
        if offset > 0 && skip >= defs.len() {
            return empty(q, "stale");
        }
        let next = (defs.len() - skip > limit).then(|| format!("{}{}", prefix(), offset + limit));
        let items: Vec<_> = defs
            .iter()
            .skip(skip)
            .take(limit)
            .map(|d| {
                let confidence=if ambiguous||conditional_impl(d){"inferred"}else{"exact"};
                let text = &sources[d.file.as_ref()];
                let mut item = json!({
                "uri": origin.uri(&d.file),
                "name": d.path.rsplit("::").next(),
                "kind":d.kind.label(), "providerId":"rust", "confidence":confidence,
                "range":{"start":locations.position(&d.file,text,d.start),"end":locations.position(&d.file,text,d.end)}
                });
                if q["operation"] == "hover" {
                    item["detail"] = json!(format!("{} {}", d.kind.label(), d.path))
                }
                item
            })
            .collect();
        let mut result = json!({"contract":"H1","workspaceId":self.workspace,"sessionId":q["sessionId"],"requestId":q["requestId"],"revision":q["revision"],"items":items,"nextCursor":next,"complete":true,"status":"ok"});
        let needs_proof = index.missing_dependencies || index.pending_modules;
        let covered = needs_proof
            && q["operation"] == "definition"
            && !ambiguous
            && std::ptr::eq(self, origin)
            && matches!(defs.as_slice(), [d]
                if index.local_binding(file, &files[file], &q["position"], d)
                && (!index.pending_modules
                    || index.independent_function(file, &files[file], &q["position"], d)
                    || index.independent_field(file, &files[file], &q["position"], d)));
        if index.incomplete || (needs_proof && !covered) {
            result["status"] = json!("partial");
            result["complete"] = json!(false);
            result["reason"] = json!("missing dependency or invalid source")
        }
        if ambiguous || window.conditional_impl {
            result["status"] = json!("partial");
            result["complete"] = json!(false);
            result["reason"] = json!("ambiguous or conditional")
        }
        if stopped() {
            return empty(q, "cancelled");
        }
        result
    }
}

impl Provider {
    pub fn is_complete(&self) -> bool {
        !self.index.incomplete && !self.index.pending_modules && !self.index.missing_dependencies
    }
    pub fn symbol_count(&self) -> usize {
        self.index.definitions().count()
    }
}
impl Provider {
    pub fn close(&mut self, session: &str, uri: &str) {
        let binding = self.relative(uri);
        if let Some(s) = self.sessions.get_mut(session)
            && let Some(file) = binding.as_deref()
            && s.versions.remove(file).is_some()
        {
            self.epoch += 1;
            if s.versions.is_empty() {
                self.sessions.remove(session);
                return;
            }
            if let Some(base) = self.files.get(file) {
                s.files.insert(file.into(), base.clone());
            } else {
                s.files.remove(file);
            }
            s.index = Index::build(&s.files, Some(&s.index), &self.features);
        }
    }
}
impl Provider {
    pub(crate) fn bind_shared(&mut self, files: Files, revision: u64, index: Arc<Index>) {
        self.index = index;
        self.files = files;
        self.revision = revision;
        self.epoch = revision;
    }
    pub(crate) fn clear_shared(&mut self) {
        self.files.clear();
        self.index = Arc::default();
    }
    pub(crate) fn bind_snapshot(&mut self, files: Files, revision: u64) {
        let unchanged = self.files.len() == files.len()
            && self
                .files
                .iter()
                .zip(&files)
                .all(|((a, x), (b, y))| a == b && (Arc::ptr_eq(x, y) || x == y));
        if !unchanged {
            let same_keys = self.files.keys().eq(files.keys());
            self.index = Index::build(&files, same_keys.then_some(&self.index), &self.features);
            self.files = files;
            self.epoch += 1;
        }
        self.revision = revision;
    }
}
