mod bounded;
mod fields;
mod released;
pub use bounded::bounded_crate;
mod adapter;
mod config;
pub mod core;
mod tauri;
pub use adapter::*;
use config::Features;
use std::collections::{BTreeMap as Map, BTreeSet};

use serde_json::{Value, json};
use std::sync::Arc;
use syn::{Item, UseTree};

// syn represents both inner and outer documentation comments as literal
// doc attributes. Computed values and attribute macros remain opaque.
fn literal_doc(attr: &syn::Attribute) -> bool {
    let syn::Meta::NameValue(name) = &attr.meta else {
        return false;
    };
    let syn::Expr::Lit(value) = &name.value else {
        return false;
    };
    name.path.is_ident("doc") && matches!(value.lit, syn::Lit::Str(_))
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Kind {
    Struct,
    Field,
    Enum,
    Variant,
    Type,
    Macro,
    Constant,
    Method,
    Impl,
    Function,
    Trait,
    Managed,
    Inherent,
    Candidate,
    Reference,
}
impl Kind {
    fn is_type(self) -> bool {
        matches!(self, Self::Trait | Self::Struct | Self::Enum | Self::Type)
    }
    fn label(self) -> &'static str {
        match self {
            Self::Struct => "struct",
            Self::Field => "field",
            Self::Enum => "enum",
            Self::Variant => "variant",
            Self::Type => "type",
            Self::Macro => "macro",
            Self::Constant => "constant",
            Self::Method | Self::Inherent => "method",
            Self::Impl => "impl",
            Self::Function => "function",
            Self::Trait => "trait",
            Self::Candidate => "candidate",
            Self::Reference | Self::Managed => "reference",
        }
    }
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Symbol {
    #[serde(skip)]
    file: Arc<str>,
    path: String,
    kind: Kind,
    start: usize,
    end: usize,
}
// File identity is implicit. Each qualified path is stored only once per file.
#[derive(serde::Serialize, serde::Deserialize)]
struct Occurrence {
    start: u32,
    end: u32,
    path: u32,
    kind: Kind,
}
impl Occurrence {
    fn contains(&self, offset: usize) -> bool {
        (self.start as usize..self.end as usize).contains(&offset)
    }
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Occurrences {
    rows: Vec<Occurrence>,
    names: Vec<Box<str>>,
    // Only populated while parsing. Dropped before publishing the file index.
    #[serde(skip)]
    ids: std::collections::HashMap<String, u32>,
}
impl Occurrences {
    fn add(&mut self, range: std::ops::Range<usize>, path: String, kind: Kind) {
        let next = self.ids.len() as u32;
        let id = *self.ids.entry(path).or_insert(next);
        self.rows.push(Occurrence {
            start: range.start as u32,
            end: range.end as u32,
            path: id,
            kind,
        });
    }
    fn finish(&mut self) {
        let mut paths: Vec<_> = std::mem::take(&mut self.ids).into_iter().collect();
        paths.sort_unstable_by_key(|(_, i)| *i);
        self.names = paths.into_iter().map(|(s, _)| s.into_boxed_str()).collect();
        self.rows.sort_unstable_by_key(|r| r.start);
        self.rows.shrink_to_fit();
    }
    // Rows are identifier spans. Duplicate starts represent multiple bindings.
    fn at(&self, offset: usize) -> impl Iterator<Item = (&Occurrence, &str)> {
        let end = self.rows.partition_point(|r| r.start as usize <= offset);
        self.rows[..end]
            .iter()
            .rev()
            .take_while(move |r| r.contains(offset))
            .map(|r| (r, self.names[r.path as usize].as_ref()))
    }
    fn iter(&self) -> impl Iterator<Item = (&Occurrence, &str)> {
        self.rows
            .iter()
            .map(|r| (r, self.names[r.path as usize].as_ref()))
    }
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Index {
    #[serde(skip)]
    isolate_misses: bool,
    relations: Option<Box<Relations>>,
    incomplete: bool,
    pending_modules: bool,
    #[serde(skip)]
    missing_dependencies: bool,
    #[serde(skip)]
    tauri: bool,
    configured_target: bool,
    fields: fields::Fields,
    dot: Option<Box<fields::Dot>>,
    refs: Occurrences,

    defs: Vec<Symbol>,
    // Sorted handles borrow names from immutable file indexes, preserving source order for ties.
    #[serde(skip)]
    by_path: Vec<(Arc<Index>, usize)>,
    #[serde(skip)]
    features: Arc<Features>,
    #[serde(skip)]
    parts: Map<String, Arc<Index>>,
    #[serde(skip)]
    source: Option<Arc<str>>,
    #[serde(skip)]
    released: Option<Box<released::Released>>,
    #[serde(skip)]
    mounts: Vec<String>,
    filename: Arc<str>,
    module: String,
    #[serde(skip)]
    base: String,
    #[serde(skip)]
    lines: Vec<usize>,
}
// Guarded item and its cfg predicate, as source byte ranges.
type GuardSpans = (std::ops::Range<usize>, std::ops::Range<usize>);
// Most leaf files do not need import, cfg or implementation tables.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Relations {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    opaque_macros: Vec<std::ops::Range<usize>>,
    private: BTreeSet<Arc<str>>,
    type_uses: Vec<(std::ops::Range<usize>, String)>,
    conditional: BTreeSet<String>,
    conditional_impls: BTreeSet<usize>,
    guards: Map<String, Vec<GuardSpans>>,
    implementations: Vec<(String, Symbol)>,
    uncertain_imports: BTreeSet<String>,
    unresolved_globs: BTreeSet<String>,
    globs: Vec<(String, String, bool, bool)>,
    aliases: Map<String, Vec<String>>,
    children: Vec<(String, String, String)>,
}
impl Index {
    fn relations(&self) -> &Relations {
        static EMPTY: std::sync::LazyLock<Relations> = std::sync::LazyLock::new(Relations::default);
        self.relations.as_deref().unwrap_or(&EMPTY)
    }
    fn relations_mut(&mut self) -> &mut Relations {
        self.relations.get_or_insert_with(Default::default)
    }
}
fn join(base: &str, name: &str) -> String {
    let mut parts: Vec<_> = base.split('/').filter(|s| !s.is_empty()).collect();
    for s in name.split('/') {
        match s {
            "." | "" => {}
            ".." => {
                if parts.pop().is_none() {
                    return "!".into();
                }
            }
            _ => parts.push(s),
        }
    }
    parts.join("/")
}
type Files = Map<String, std::sync::Arc<str>>;
#[cfg(all(windows, feature = "sqlite"))]
fn terminal_name(file: &str) -> Option<&str> {
    let name = file.strip_suffix(".rs")?;
    let name = name.strip_suffix("/mod").unwrap_or(name);
    name.rsplit('/').next()
}
struct LeafSource {
    projected: bool,
    calibration: bool,
    release: Option<Arc<core::LiveInputs>>,
    _temporary: Option<hyper_lsp_core::Lease>,
    bind_occurrences: bool,
    text: Arc<str>,
    analyzed: Option<hyper_lsp_core::shared::AnalyzedSnapshot>,
}
type SourceReader<'a> =
    dyn Fn(&str, bool, &str) -> hyper_lsp_core::Result<Option<LeafSource>> + Sync + 'a;
#[derive(Clone, Copy)]
enum Reuse<'a> {
    Local(Option<&'a Index>),
    Shared(
        &'a core::shared::Connection,
        (&'a str, &'a hyper_lsp_core::Cancellation),
        &'a SourceReader<'a>,
        Option<(&'a str, usize)>,
    ),
}

impl Index {
    fn build(files: &Files, previous: Option<&Index>, features: &Arc<Features>) -> Arc<Self> {
        Self::build_with_workers(files, previous, features, false)
    }
    fn build_with_workers(
        files: &Files,
        previous: Option<&Index>,
        features: &Arc<Features>,
        parallel: bool,
    ) -> Arc<Self> {
        // proc_macro2 keeps all source locations in thread-local storage.
        // A scoped parser drops that storage without invalidating host spans.
        Arc::new(std::thread::scope(|scope| {
            std::thread::Builder::new()
                .name("rust-parser".into())
                .stack_size(8 * 1024 * 1024)
                .spawn_scoped(scope, || {
                    Self::parse_workspace(files, Reuse::Local(previous), features, parallel, false)
                        .ok()
                })
                .ok()
                .and_then(|worker| worker.join().ok())
                .flatten()
                .unwrap_or_else(|| Self {
                    incomplete: true,
                    ..Self::default()
                })
        }))
    }
    fn parse_workspace(
        files: &Files,
        previous: Reuse<'_>,
        features: &Arc<Features>,
        parallel: bool,
        isolate_misses: bool,
    ) -> hyper_lsp_core::Result<Self> {
        use std::borrow::Cow;
        let mut idx = Self {
            isolate_misses,
            features: features.clone(),
            ..Default::default()
        };
        let workspace = {
            files
                .get("Cargo.toml")
                .and_then(|s| toml::from_str::<toml::Value>(s).ok())
        };
        let mut packages = Map::new();
        for (file, text) in files
            .iter()
            .filter(|(f, _)| f.as_str() == "Cargo.toml" || f.ends_with("/Cargo.toml"))
        {
            let parsed = if file == "Cargo.toml" {
                workspace.as_ref().map(Cow::Borrowed)
            } else {
                toml::from_str::<toml::Value>(text).ok().map(Cow::Owned)
            };
            let Some(m) = parsed else {
                idx.incomplete = true;
                continue;
            };
            let Some(n) = m
                .get("package")
                .and_then(|p| p.get("name"))
                .and_then(|v| v.as_str())
            else {
                continue;
            };
            let name = m
                .get("lib")
                .and_then(|l| l.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or(n)
                .replace('-', "_");
            packages.insert(
                file.trim_end_matches("Cargo.toml")
                    .trim_end_matches('/')
                    .to_owned(),
                (name, m),
            );
        }
        let members = workspace
            .as_ref()
            .and_then(|m| m.get("workspace")?.get("members")?.as_array());
        let dependency_dir = |dir: &str, alias: &str, entry: &toml::Value| -> Option<String> {
            if entry.get("workspace").and_then(|v| v.as_bool()) == Some(true) {
                let shared = workspace
                    .as_ref()?
                    .get("workspace")?
                    .get("dependencies")?
                    .get(alias)?;
                Some(join("", shared.get("path")?.as_str()?))
            } else {
                Some(join(dir, entry.get("path")?.as_str()?))
            }
        };
        let mut pending: Vec<_> = packages
            .keys()
            .filter(|dir| {
                dir.is_empty()
                    || members.is_some_and(|list| {
                        list.iter().filter_map(|v| v.as_str()).any(|s| {
                            s == *dir || s.strip_suffix('*').is_some_and(|p| dir.starts_with(p))
                        })
                    })
            })
            .cloned()
            .collect();
        let mut seen = BTreeSet::new();
        while let Some(dir) = pending.pop() {
            if !seen.insert(dir.clone()) {
                continue;
            }
            if let Some(deps) = packages[&dir]
                .1
                .get("dependencies")
                .and_then(|v| v.as_table())
            {
                for (alias, dep) in deps {
                    if let Some(target) = dependency_dir(&dir, alias, dep)
                        && packages.contains_key(&target)
                    {
                        pending.push(target)
                    }
                }
            }
        }
        for (dir, (name, m)) in &packages {
            if !seen.contains(dir) {
                continue;
            }
            for entry in ["lib", "main"] {
                let path = if entry == "lib" {
                    m.get("lib")
                        .and_then(|v| v.get("path"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("src/lib.rs")
                } else {
                    "src/main.rs"
                };
                let file = join(dir, path);
                if !files.contains_key(&file) {
                    continue;
                }
                let root = if entry == "main" {
                    format!("{name}#bin")
                } else {
                    name.clone()
                };
                if entry == "main" {
                    idx.relations_mut()
                        .aliases
                        .insert(format!("{root}::{name}"), vec![name.clone()]);
                }
                if let Some(deps) = m.get("dependencies").and_then(|v| v.as_table()) {
                    for (alias, d) in deps {
                        if let Some((target, _)) =
                            dependency_dir(dir, alias, d).and_then(|p| packages.get(&p))
                        {
                            idx.relations_mut().aliases.insert(
                                format!("{root}::{}", alias.replace('-', "_")),
                                vec![target.clone()],
                            );
                        } else {
                            idx.missing_dependencies = true
                        }
                    }
                }
                let base = file.rsplit_once('/').map_or("", |p| p.0);
                idx.tauri = tauri::supported(m)
                    && workspace.as_ref().is_none_or(|v| v.get("patch").is_none());
                idx.configured_target = entry == "lib"
                    && dir.is_empty()
                    && features.target.as_ref().is_some_and(|t| {
                        t.library == *name
                            && m.get("package")
                                .and_then(|p| p.get("name"))
                                .and_then(toml::Value::as_str)
                                == Some(t.package.as_str())
                    });
                idx.attach(files, &file, &root, base, previous, parallel)?;
            }
        }
        idx.incomplete |= idx.parts.is_empty();
        idx.by_path = idx
            .parts
            .values()
            .flat_map(|part| (0..part.defs.len()).map(move |id| (part.clone(), id)))
            .collect();
        idx.by_path
            .sort_by(|(a, i), (b, j)| a.defs[*i].path.cmp(&b.defs[*j].path));
        let Some(rel) = idx.relations.as_deref_mut().filter(|r| !r.globs.is_empty()) else {
            return Ok(idx);
        };
        // Snapshot only alias keys: expanding a glob mutates that map. Borrow
        // declaration paths from by_path and merge the two sorted runs so every
        // glob sees the same unique names, independent of expansion order.
        let aliases: Vec<_> = rel.aliases.keys().cloned().collect();
        let mut names: Vec<&str> = idx
            .by_path
            .iter()
            .map(|(part, id)| part.defs[*id].path.as_str())
            .chain(aliases.iter().map(String::as_str))
            .collect();
        names.sort();
        names.dedup();
        let globs = std::mem::take(&mut rel.globs);
        // Mark competing scopes before expanding any wildcard, independent of use order.
        for (module, prefix, _, _) in &globs {
            let start = names.partition_point(|&s| s < prefix.as_str());
            if !names.get(start).is_some_and(|s| s.starts_with(prefix)) {
                rel.unresolved_globs.insert(module.clone());
            }
        }
        for (module, prefix, public, conditional) in globs {
            let uncertain = conditional || rel.unresolved_globs.contains(&module);
            let start = names.partition_point(|&s| s < prefix.as_str());
            for &target in &names[start..] {
                let Some(name) = target.strip_prefix(&prefix) else {
                    break;
                };
                if name.contains("::") {
                    continue;
                }
                let alias = format!("{module}::{name}");
                if names.binary_search(&alias.as_str()).is_err() {
                    if uncertain {
                        rel.uncertain_imports.insert(alias.clone());
                    }
                    if !public {
                        rel.private.insert(alias.as_str().into());
                    }
                    rel.aliases
                        .entry(alias)
                        .or_default()
                        .push(target.to_owned());
                }
            }
        }
        Ok(idx)
    }
    fn definitions(&self) -> impl Iterator<Item = &Symbol> {
        self.parts.values().flat_map(|part| &part.defs)
    }
    fn attach(
        &mut self,
        files: &Files,
        file: &str,
        module: &str,
        base: &str,
        previous: Reuse<'_>,
        parallel: bool,
    ) -> hyper_lsp_core::Result<()> {
        if self.parts.contains_key(file) {
            self.incomplete = true;
            return Ok(());
        }
        if !files.contains_key(file) {
            self.incomplete = true;
            return Ok(());
        }
        let part = match previous {
            Reuse::Local(index) => self.prepare(files, file, module, base, index, &files[file]),
            Reuse::Shared(source, (id, c), read, completion) => {
                if c.cancelled() {
                    return Err(hyper_lsp_core::Error::Cancelled);
                }
                let Some(input) = read(file, self.configured_target, module)? else {
                    // Calibration only. Keep duplicate/cycle detection without reading terminal text.
                    self.parts.insert(file.into(), Arc::default());
                    return Ok(());
                };
                let mut part = source
                    .leaf(self, files, (file, &input), module, base, (id, c))?
                    .unwrap_or_else(|| self.prepare(files, file, module, base, None, &input.text));
                if input.calibration
                    && let Some(caret) = part.dot.as_ref().map(|d| d.caret)
                    && let Some(leaf) = Arc::get_mut(&mut part)
                {
                    leaf.activate_dot(caret, files);
                }
                if let Some((path, caret)) = completion
                    && path == file
                    && let Some(leaf) = Arc::get_mut(&mut part)
                {
                    leaf.activate_dot(caret, files);
                }
                if let Some(live) = &input.release {
                    let unique = Arc::get_mut(&mut part).ok_or(hyper_lsp_core::Error::Conflict)?;
                    unique.release_source(c, |bytes| live.retain(bytes))?;
                }
                part
            }
        };
        self.incomplete |= part.incomplete;
        self.pending_modules |= part.pending_modules;
        self.relations_mut()
            .private
            .extend(part.relations().private.iter().cloned());
        self.relations_mut()
            .conditional
            .extend(part.relations().conditional.iter().cloned());
        self.relations_mut()
            .uncertain_imports
            .extend(part.relations().uncertain_imports.iter().cloned());
        self.relations_mut()
            .globs
            .extend(part.relations().globs.iter().cloned());
        for (name, values) in &part.relations().aliases {
            self.relations_mut()
                .aliases
                .entry(name.clone())
                .or_default()
                .extend(values.iter().cloned());
        }
        self.parts.insert(file.into(), part.clone());
        let children = &part.relations().children;
        // Standalone cold start only. Prepare independent siblings, then publish in
        // declaration order through the normal duplicate and cycle checks.
        if parallel
            && (4..=128).contains(&children.len())
            && children
                .iter()
                .all(|(p, _, _)| files.get(p).is_some_and(|s| s.len() <= 96 * 1024))
            && std::thread::available_parallelism().is_ok_and(|n| n.get() > 1)
            && children
                .iter()
                .map(|(p, _, _)| files[p].len())
                .sum::<usize>()
                >= 128 * 1024
        {
            let prepared = std::thread::scope(|scope| {
                // Keep the largest syntax trees on one thread to limit peak memory.
                let mut ordered: Vec<_> = children.iter().collect();
                ordered.sort_unstable_by_key(|(path, _, _)| files[path].len());
                let total = ordered
                    .iter()
                    .map(|(path, _, _)| files[path].len())
                    .sum::<usize>();
                let mut bytes = 0;
                let cut = ordered
                    .iter()
                    .position(|(path, _, _)| {
                        bytes += files[path].len();
                        bytes > total / 2
                    })
                    .unwrap_or(0);
                if cut == 0 {
                    return None;
                }
                let large = ordered.split_off(cut);
                let index = &*self;
                let group = move |lane: &[&(String, String, String)]| {
                    lane.iter()
                        .map(|(path, sub, dir)| {
                            (
                                path.to_string(),
                                index.prepare(files, path, sub, dir, None, &files[path]),
                            )
                        })
                        .collect::<Map<_, _>>()
                };
                let worker = std::thread::Builder::new()
                    .name("rust-sibling".into())
                    .stack_size(8 * 1024 * 1024)
                    .spawn_scoped(scope, move || group(&ordered))
                    .ok()?;
                let mut parts = group(&large);
                parts.extend(worker.join().ok()?);
                Some(Index {
                    parts,
                    ..Default::default()
                })
            });
            if let Some(cache) = prepared {
                for (path, sub, dir) in children {
                    self.attach(files, path, sub, dir, Reuse::Local(Some(&cache)), false)?
                }
                return Ok(());
            }
        }
        for (path, sub, dir) in children {
            self.attach(files, path, sub, dir, previous, false)?
        }
        Ok(())
    }
    // Only the transient editor projection can traverse recovered module
    // declarations. No fabricated H1 rows or cached graph changes.
    fn activate_dot(&mut self, caret: usize, files: &Files) {
        if !self
            .dot
            .as_ref()
            .is_some_and(|d| d.caret == caret && d.external.is_some())
        {
            return;
        }
        let Some(mut dot) = self.dot.take() else {
            return;
        };
        let Some(usage) = dot.external.take() else {
            return;
        };
        self.fields.external.push(usage);
        self.fields.children = dot.children;
        for name in &self.fields.children {
            let dir = join(&self.base, name);
            let choices = [format!("{dir}.rs"), join(&dir, "mod.rs")];
            let mut found = choices.into_iter().filter(|p| files.contains_key(p));
            let (Some(path), None) = (found.next(), found.next()) else {
                return;
            };
            let sub = format!("{}::{name}", self.module);
            self.relations
                .get_or_insert_with(Default::default)
                .children
                .push((path, sub, dir));
        }
        self.incomplete = false;
    }
    fn prepare(
        &self,
        files: &Files,
        file: &str,
        module: &str,
        base: &str,
        previous: Option<&Index>,
        text: &Arc<str>,
    ) -> Arc<Index> {
        previous
            .and_then(|idx| idx.parts.get(file))
            .filter(|old| {
                Arc::ptr_eq(&old.features, &self.features)
                    && old.tauri == self.tauri
                    && old.configured_target == self.configured_target
                    && old.module == module
                    && old.base == base
                    && old.source.as_ref() == Some(text)
            })
            .cloned()
            .unwrap_or_else(|| {
                let mut part = Index {
                    tauri: self.tauri,
                    configured_target: self.configured_target,
                    features: self.features.clone(),
                    module: module.into(),
                    base: base.into(),
                    source: Some(text.clone()),
                    filename: file.into(),
                    lines: std::iter::once(0)
                        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
                        .collect(),
                    ..Default::default()
                };
                // A warm shared query can bind the workspace on the caller.
                // Never create or invalidate proc_macro2 spans on that thread.
                if self.isolate_misses {
                    let ok = std::thread::scope(|scope| {
                        std::thread::Builder::new()
                            .stack_size(8 * 1024 * 1024)
                            .spawn_scoped(scope, || part.parse(files, file, module, base))
                            .ok()
                            .and_then(|worker| worker.join().ok())
                            .is_some()
                    });
                    if !ok {
                        return Arc::new(Index {
                            incomplete: true,
                            ..Default::default()
                        });
                    }
                } else {
                    part.parse(files, file, module, base);
                    proc_macro2::extra::invalidate_current_thread_spans();
                }
                if let Some(tables) = &mut part.relations {
                    tables.children.shrink_to_fit()
                }
                part.refs.finish();
                part.defs.shrink_to_fit();
                Arc::new(part)
            })
    }
    fn parse(&mut self, files: &Files, file: &str, module: &str, base: &str) {
        let text = self.source.as_deref().expect("source set before parsing");
        if let Some(counter) = &self.features.counter {
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        match syn::parse_file(text) {
            Ok(ast) => self.analyze(files, file, module, base, ast),
            Err(e) => {
                self.dot = fields::Dot::recover(
                    text,
                    e.span().byte_range().start,
                    &self.features,
                    self.features.active(module, self.configured_target),
                )
                .map(Box::new);
                self.incomplete = true;
            }
        }
    }
    fn analyze(&mut self, files: &Files, file: &str, module: &str, base: &str, mut ast: syn::File) {
        let active = self.features.active(module, self.configured_target);
        self.fields = fields::Fields::collect(&ast, active);
        if active.target.is_some() || active.features.is_some() {
            config::select(&mut ast.items, active);
        }
        syn::visit::Visit::visit_file(
            &mut References {
                idx: self,
                module,
                shadowed: MacroScope::default().imports(&ast.items),
            },
            &ast,
        );
        self.items(files, file, module, base, &ast.items);
    }
    fn items(&mut self, files: &Files, file: &str, module: &str, base: &str, items: &[Item]) {
        let manager = self.tauri && tauri::imported(items);
        for item in items {
            let visibility = match item {
                Item::Mod(m) => Some((&m.ident, &m.vis)),
                Item::Trait(t) => Some((&t.ident, &t.vis)),
                Item::Fn(f) => Some((&f.sig.ident, &f.vis)),
                Item::Struct(s) => Some((&s.ident, &s.vis)),
                Item::Enum(e) => Some((&e.ident, &e.vis)),
                Item::Type(t) => Some((&t.ident, &t.vis)),
                _ => None,
            };
            if let Some((id, vis)) = visibility
                && !matches!(vis, syn::Visibility::Public(_))
            {
                self.relations_mut()
                    .private
                    .insert(format!("{module}::{id}").into());
            }
            match item {
                Item::Struct(s) => {
                    self.add(module, &s.ident, Kind::Struct);
                    let unresolved = |attrs: &[syn::Attribute]| {
                        attrs
                            .iter()
                            .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
                    };
                    if unresolved(&s.attrs) {
                        self.relations_mut()
                            .conditional
                            .insert(format!("{module}::{}", s.ident));
                    }
                    for f in &s.fields {
                        if let Some(id) = &f.ident {
                            let owner = format!("{module}::{}::#field", s.ident);
                            if unresolved(&f.attrs) {
                                self.relations_mut()
                                    .conditional
                                    .insert(format!("{owner}::{id}"));
                            }
                            self.add(&owner, id, Kind::Field)
                        }
                    }
                }
                Item::Enum(e) => {
                    self.add(module, &e.ident, Kind::Enum);
                    for v in &e.variants {
                        self.add(&format!("{module}::{}", e.ident), &v.ident, Kind::Variant)
                    }
                }
                Item::Type(t) => self.add(module, &t.ident, Kind::Type),
                Item::Macro(m) => {
                    if let Some(id) = &m.ident {
                        self.add(&format!("{module}::macro"), id, Kind::Macro)
                    }
                }
                Item::Const(c) => self.add(module, &c.ident, Kind::Constant),
                Item::Impl(i) => {
                    if let syn::Type::Path(ty) = i.self_ty.as_ref() {
                        let owner = self.path(module, &path_name(&ty.path));
                        for item in &i.items {
                            match item {
                                syn::ImplItem::Fn(f) => {
                                    let mut calls = Calls {
                                        proofs: Default::default(),
                                        index: self,
                                        module,
                                        types: Map::new(),
                                    };
                                    if f.sig.receiver().is_some() {
                                        calls
                                            .types
                                            .insert("self".into(), vec![path_name(&ty.path)]);
                                    }
                                    syn::visit::Visit::visit_block(&mut calls, &f.block);
                                    let kind = if i.trait_.is_none()
                                        && f.sig.receiver().is_some()
                                        && matches!(f.vis, syn::Visibility::Public(_))
                                    {
                                        Kind::Inherent
                                    } else {
                                        Kind::Method
                                    };
                                    self.add(&owner, &f.sig.ident, kind);
                                    if i.attrs
                                        .iter()
                                        .chain(&f.attrs)
                                        .any(|a| a.path().is_ident("cfg"))
                                    {
                                        self.relations_mut()
                                            .conditional
                                            .insert(format!("{owner}::{}", f.sig.ident));
                                        self.relations_mut()
                                            .conditional_impls
                                            .insert(f.sig.ident.span().byte_range().start);
                                    }
                                    if let Some((_, t, _)) = &i.trait_ {
                                        let method = self.defs.last().unwrap().clone();
                                        let key = self.path(
                                            module,
                                            &format!("{}::{}", path_name(t), f.sig.ident),
                                        );
                                        self.relations_mut().implementations.push((key, method));
                                    }
                                }
                                syn::ImplItem::Type(t) => self.add(&owner, &t.ident, Kind::Type),
                                syn::ImplItem::Const(c) => {
                                    self.add(&owner, &c.ident, Kind::Constant)
                                }
                                _ => {}
                            }
                        }
                    }
                    if let (Some((_, t, _)), syn::Type::Path(ty)) = (&i.trait_, i.self_ty.as_ref())
                    {
                        let id = &ty.path.segments.last().unwrap().ident;
                        let r = id.span().byte_range();
                        if i.attrs.iter().any(|a| a.path().is_ident("cfg")) {
                            self.relations_mut().conditional_impls.insert(r.start);
                        }
                        let key = self.path(module, &path_name(t));
                        let filename = self.filename.clone();
                        self.relations_mut().implementations.push((
                            key,
                            Symbol {
                                file: filename,
                                path: format!("{module}::{id}"),
                                kind: Kind::Impl,
                                start: r.start,
                                end: r.end,
                            },
                        ));
                    }
                }
                Item::Fn(f) => {
                    let mut proofs = tauri::Proofs::default();
                    if manager {
                        syn::visit::Visit::visit_block(&mut proofs, &f.block);
                    }
                    let mut visitor = Calls {
                        proofs,
                        index: self,
                        module,
                        types: Map::new(),
                    };
                    syn::visit::Visit::visit_item_fn(&mut visitor, f);
                    self.add(module, &f.sig.ident, Kind::Function);
                    if f.attrs.iter().any(|a| a.path().is_ident("cfg_attr")) {
                        self.relations_mut()
                            .conditional
                            .insert(format!("{module}::{}", f.sig.ident));
                    }
                    if f.attrs.iter().any(|a| a.path().is_ident("cfg")) {
                        self.relations_mut()
                            .conditional
                            .insert(format!("{module}::{}", f.sig.ident));
                        let mut guards = f.attrs.iter().filter(|a| a.path().is_ident("cfg"));
                        if let Some(a) = guards.next()
                            && guards.next().is_none()
                            && let syn::Meta::List(m) = &a.meta
                        {
                            let range = f.sig.ident.span().byte_range().start
                                ..f.block.brace_token.span.close().byte_range().end;
                            self.relations_mut()
                                .guards
                                .entry(file.into())
                                .or_default()
                                .push((
                                    range,
                                    m.delimiter.span().open().byte_range().end
                                        ..m.delimiter.span().close().byte_range().start,
                                ));
                        }
                    }
                }
                Item::Trait(t) => {
                    self.add(module, &t.ident, Kind::Trait);
                    for item in &t.items {
                        if let syn::TraitItem::Fn(f) = item {
                            self.add(
                                &format!("{module}::{}", t.ident),
                                &f.sig.ident,
                                Kind::Method,
                            )
                        }
                    }
                }
                Item::Use(u) => self.import(
                    module,
                    String::new(),
                    &u.tree,
                    matches!(u.vis, syn::Visibility::Public(_)),
                    u.attrs
                        .iter()
                        .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr")),
                ),
                Item::Mod(m) => {
                    let sub = format!("{module}::{}", m.ident);
                    if m.attrs
                        .iter()
                        .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
                    {
                        self.relations_mut().conditional.insert(sub.clone());
                        self.pending_modules = true;
                    }
                    let dir = join(base, &m.ident.to_string());
                    if let Some((_, list)) = &m.content {
                        self.items(files, file, &sub, &dir, list)
                    } else if let Some(attr) = m.attrs.iter().find(|a| a.path().is_ident("path")) {
                        let parent = file.rsplit_once('/').map_or("", |p| p.0);
                        let parent = if self.module == module { parent } else { base };
                        if let syn::Meta::NameValue(n) = &attr.meta
                            && let syn::Expr::Lit(l) = &n.value
                            && let syn::Lit::Str(s) = &l.lit
                            && !s.value().starts_with('/')
                        {
                            if self.module == "@" {
                                if s.value().is_empty()
                                    || s.value().contains(['\\', ':', '?', '#', '%'])
                                {
                                    self.incomplete = true;
                                } else {
                                    self.relations_mut().children.push((
                                        s.value(),
                                        sub,
                                        base.into(),
                                    ));
                                }
                                continue;
                            }
                            let path = join(parent, &s.value());
                            if files.contains_key(&path) {
                                self.relations_mut().children.push((
                                    path.clone(),
                                    sub,
                                    path.rsplit_once('/').map_or("", |p| p.0).into(),
                                ));
                                continue;
                            }
                        }
                        self.incomplete = true;
                    } else {
                        if self.module == "@" {
                            self.relations_mut()
                                .children
                                .push((String::new(), sub, dir));
                            continue;
                        }
                        let choices = [format!("{dir}.rs"), join(&dir, "mod.rs")];
                        let mut found = choices.iter().filter(|p| files.contains_key(*p));
                        if let (Some(path), None) = (found.next(), found.next()) {
                            self.relations_mut().children.push((path.clone(), sub, dir))
                        } else {
                            self.incomplete = true
                        }
                    }
                }
                _ => {}
            }
        }
    }
    fn add(&mut self, module: &str, id: &syn::Ident, kind: Kind) {
        let r = id.span().byte_range();
        self.defs.push(Symbol {
            file: self.filename.clone(),
            path: format!("{module}::{id}"),
            kind,
            start: r.start,
            end: r.end,
        });
    }
    fn import(
        &mut self,
        module: &str,
        prefix: String,
        t: &UseTree,
        public: bool,
        conditional: bool,
    ) {
        let (name, alias) = match t {
            UseTree::Path(p) => {
                return self.import(
                    module,
                    format!("{prefix}{}::", p.ident),
                    &p.tree,
                    public,
                    conditional,
                );
            }
            UseTree::Group(g) => {
                for child in &g.items {
                    self.import(module, prefix.clone(), child, public, conditional)
                }
                return;
            }
            UseTree::Name(n) => (&n.ident, &n.ident),
            UseTree::Rename(r) => (&r.ident, &r.rename),
            UseTree::Glob(_) => {
                let target = self.path(module, &prefix);
                self.relations_mut()
                    .globs
                    .push((module.into(), target, public, conditional));
                return;
            }
        };
        if conditional {
            self.relations_mut()
                .uncertain_imports
                .insert(format!("{module}::{alias}"));
        }
        if !public {
            self.relations_mut()
                .private
                .insert(format!("{module}::{alias}").into());
        }
        let path = self.path(module, &format!("{prefix}{name}"));
        self.relations_mut()
            .aliases
            .entry(format!("{module}::{alias}"))
            .or_default()
            .push(path);
    }
    fn path(&self, module: &str, name: &str) -> String {
        // Neither @ nor | can occur in a Rust identifier. Keep relative paths
        // unresolved in file facts until Cargo has supplied the real parent.
        if self.module == "@" {
            return format!("{module}|{name}");
        }
        Self::qualify(module, name)
    }
    fn qualify(module: &str, name: &str) -> String {
        let mut base = module;
        let mut rest = name;
        while let Some((head, tail)) = rest.split_once("::") {
            match head {
                "crate" => base = module.split("::").next().unwrap(),
                "self" => {}
                "super" => base = base.rsplit_once("::").map_or("", |p| p.0),
                _ => break,
            }
            rest = tail;
        }
        format!("{base}::{rest}")
    }
    fn resolve(&self, path: String) -> BTreeSet<String> {
        self.resolve_checked(path).0
    }
    // Guard expanding cycles by alias identity on the current DFS branch.
    // Comparing the resulting strings alone misses A -> A::B -> A::B::B.
    fn resolve_checked(&self, path: String) -> (BTreeSet<String>, bool) {
        self.resolve_observing(path, |_| {})
    }
    fn resolve_observing(
        &self,
        path: String,
        mut observe: impl FnMut(&str),
    ) -> (BTreeSet<String>, bool) {
        enum Step<'a> {
            Path(String),
            Leave(&'a str),
        }
        let mut active = BTreeSet::new();
        let mut cycle = false;
        let mut seen = BTreeSet::new();
        let mut todo = vec![Step::Path(path)];
        while let Some(step) = todo.pop() {
            let p = match step {
                Step::Leave(key) => {
                    active.remove(key);
                    continue;
                }
                Step::Path(path) => path,
            };
            observe(&p);
            let mut prefix = p.as_str();
            loop {
                if let Some((key, a)) = self.relations().aliases.get_key_value(prefix) {
                    if active.contains(key.as_str()) {
                        cycle = true;
                        break;
                    }
                    if !seen.insert(p.clone()) {
                        break;
                    }
                    active.insert(key.as_str());
                    todo.push(Step::Leave(key));
                    for v in a {
                        let next = format!("{v}{}", &p[prefix.len()..]);
                        observe(&next);
                        // Apply privacy at a crate boundary, before following public re-exports.
                        if !v.contains("::") {
                            let mut candidate = next.as_str();
                            let mut blocked = false;
                            while let Some((parent, _)) = candidate.rsplit_once("::") {
                                if self.relations().private.contains(candidate) {
                                    blocked = true;
                                    break;
                                }
                                candidate = parent;
                            }
                            if blocked {
                                continue;
                            }
                        }
                        todo.push(Step::Path(next))
                    }
                    break;
                }
                let Some((parent, _)) = prefix.rsplit_once("::") else {
                    seen.insert(p);
                    break;
                };
                prefix = parent;
            }
        }
        (seen, cycle)
    }
}
fn path_name(p: &syn::Path) -> String {
    p.segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::")
}
impl Index {
    fn position(&self, file: &str, text: &str, i: usize) -> Value {
        let lines = &self.parts[file].lines;
        let line = lines.partition_point(|&start| start <= i) - 1;
        let character = match &self.parts[file].released {
            Some(data) => data.units(lines[line], i),
            None => text[lines[line]..i].encode_utf16().count(),
        };
        json!({"line":line,"character":character})
    }
}
struct MatchWindow {
    skip: usize,
    count: usize,
    conditional_impl: bool,
}

impl Index {
    fn lookup(
        &self,
        files: &Files,
        file: &str,
        q: &Value,
        window: &mut MatchWindow,
    ) -> Vec<Symbol> {
        if q["operation"] == "workspaceSymbol" {
            let term = q["query"].as_str().unwrap_or("").to_lowercase();
            return self
                .definitions()
                .filter(|d| {
                    term.is_empty()
                        || d.path
                            .rsplit("::")
                            .next()
                            .unwrap()
                            .to_lowercase()
                            .contains(&term)
                })
                .skip(window.skip)
                .take(window.count)
                .cloned()
                .collect();
        }
        if q["operation"] == "documentSymbol" {
            return self
                .parts
                .get(file)
                .map(|p| {
                    p.defs
                        .iter()
                        .skip(window.skip)
                        .take(window.count)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
        }
        let Some(text) = files.get(file) else {
            return vec![];
        };
        let Some(offset) = self.offset_at(file, text, &q["position"]) else {
            return vec![];
        };
        if q["operation"] == "typeDefinition"
            && let Some(part) = self.parts.get(file)
        {
            let owners: BTreeSet<_> = part
                .relations()
                .type_uses
                .iter()
                .filter(|(r, _)| r.contains(&offset))
                .flat_map(|(_, path)| self.resolve(path.clone()))
                .collect();
            if !owners.is_empty() {
                return self.matches(file, offset, owners, q, window);
            }
        }
        self.matches(file, offset, self.paths_at(file, offset), q, window)
    }
    fn paths_at(&self, file: &str, offset: usize) -> BTreeSet<String> {
        let mut paths = BTreeSet::new();
        let Some(part) = self.parts.get(file) else {
            return paths;
        };
        for (_, path) in part.refs.at(offset) {
            paths.extend(self.resolve(path.to_owned()));
        }
        for s in part
            .defs
            .iter()
            .filter(|d| (d.start..d.end).contains(&offset))
        {
            paths.extend(self.resolve(s.path.clone()));
        }
        paths
    }
    fn hidden_from_sibling(&self, caller: &Index, d: &Symbol) -> bool {
        let Some((root, _)) = self.module.rsplit_once("::") else {
            return false;
        };
        !root.contains("::")
            && self.module != caller.module
            && caller
                .module
                .rsplit_once("::")
                .is_some_and(|(parent, _)| parent == root)
            && d.path
                .rsplit_once("::")
                .is_some_and(|(owner, _)| owner == self.module)
            && self.fields.sibling_exports.binary_search(&d.start).is_err()
    }

    // Both source files must be the unique, unconditional direct children
    // of the same Cargo root. The original module list precedes cfg pruning.
    fn unique_siblings(&self, caller: &Index, target: &Index) -> bool {
        let Some((root, source_name)) = caller.module.split_once("::") else {
            return false;
        };
        let Some((other, child)) = target.module.split_once("::") else {
            return false;
        };
        if root != other || source_name == child {
            return false;
        }
        let unique = |module: &str| {
            let mut matches = self.parts.values().filter(|p| p.module == module);
            let first = matches.next()?;
            matches.next().is_none().then_some(first)
        };
        let Some(parent) = unique(root) else {
            return false;
        };
        unique(&caller.module).is_some()
            && unique(&target.module).is_some()
            && [source_name, child]
                .iter()
                .all(|n| parent.fields.children.iter().any(|v| v == n))
    }

    // Only after local_binding proved a unique resolution. Require a direct
    // local call, a proven sibling call, or one unconditional parent import.
    fn independent_function(&self, file: &str, text: &str, pos: &Value, d: &Symbol) -> bool {
        let part = &self.parts[file];
        if !part.configured_target
            || d.kind != Kind::Function
            || self.relations().conditional.contains(&d.path)
        {
            return false;
        }
        let Some((owner, name)) = d.path.rsplit_once("::") else {
            return false;
        };
        let Some(offset) = self.offset_at(file, text, pos) else {
            return false;
        };
        let Some((row, path)) = part.refs.at(offset).next() else {
            return false;
        };
        if row.kind != Kind::Reference
            || text.get(row.start as usize..row.end as usize) != Some(name)
        {
            return false;
        }
        if d.file.as_ref() != file {
            let target = &self.parts[d.file.as_ref()];
            return target.configured_target
                && owner == target.module
                && path == d.path
                && part.fields.sibling_calls.contains(&(row.start as usize))
                && target
                    .fields
                    .sibling_exports
                    .binary_search(&d.start)
                    .is_ok()
                && !self.relations().aliases.contains_key(&d.path)
                && !target
                    .relations()
                    .globs
                    .iter()
                    .any(|(scope, ..)| scope == owner)
                && self.unique_siblings(part, target);
        }
        if part.pending_modules || owner != part.module {
            return false;
        }
        if path == d.path {
            return true;
        }
        let Some((scope, ident)) = path.rsplit_once("::") else {
            return false;
        };
        if ident != name
            || scope.rsplit_once("::").map(|p| p.0) != Some(owner)
            || part.relations().aliases.contains_key(path)
        {
            return false;
        }
        let mut imports = part.relations().globs.iter().filter(|(m, ..)| m == scope);
        matches!(imports.next(), Some((_, prefix, _, false)) if prefix.strip_suffix("::")==Some(owner))
            && imports.next().is_none()
    }
    // A resolved field on a named local record does not depend on declarations
    // in unrelated pending modules. Prove every external module edge from
    // original (pre-cfg) facts, not just the final file and spelling.
    fn independent_local_field(&self, file: &str, text: &str, pos: &Value, d: &Symbol) -> bool {
        let part = &self.parts[file];
        if !part.configured_target
            || part.fields.allowed.binary_search(&d.start).is_err()
            || self.relations().conditional.contains(&d.path)
        {
            return false;
        }
        let Some(offset) = self.offset_at(file, text, pos) else {
            return false;
        };
        let Some((row, path)) = part.refs.at(offset).next() else {
            return false;
        };
        let Some((owner, member)) = d.path.rsplit_once("::#field::") else {
            return false;
        };
        if path != d.path
            || text.get(d.start..d.end) != Some(member)
            || text.get(row.start as usize..row.end as usize) != Some(member)
            || self.relations().aliases.contains_key(owner)
        {
            return false;
        }
        let mut records = part
            .defs
            .iter()
            .filter(|s| s.kind.is_type() && s.path == owner);
        let Some(record) = records.next() else {
            return false;
        };
        if record.kind != Kind::Struct
            || records.next().is_some()
            || !part
                .fields
                .uses
                .contains(&(row.start as usize, record.start))
        {
            return false;
        }
        let mut module = part.module.as_str();
        let mut child: Option<&str> = None;
        loop {
            let mut matches = self.parts.values().filter(|p| p.module == module);
            let Some(current) = matches.next() else {
                return false;
            };
            if matches.next().is_some() || !current.configured_target {
                return false;
            }
            if let Some(name) = child
                && !current.fields.children.iter().any(|c| c == name)
            {
                return false;
            }
            let Some((parent, name)) = module.rsplit_once("::") else {
                return true;
            };
            child = Some(name);
            module = parent;
        }
    }
    // A pending module elsewhere cannot change an explicit crate::child::Type
    // when both participating files are unconditional, unique root children.
    // Require original, non-recovered field evidence at both ends.
    fn independent_field(&self, file: &str, text: &str, pos: &Value, d: &Symbol) -> bool {
        if d.kind != Kind::Field {
            return false;
        }
        if d.file.as_ref() == file {
            return self.independent_local_field(file, text, pos, d);
        }
        let caller = &self.parts[file];
        let target = &self.parts[d.file.as_ref()];
        // These offsets were collected before cfg selection. Conditional
        // records, fields and child declarations cannot supply this evidence.
        if target.fields.crate_fields.binary_search(&d.start).is_err()
            || target
                .fields
                .conditional_crate_fields
                .binary_search(&d.start)
                .is_ok()
        {
            return false;
        }
        let Some((root, source_name)) = caller.module.split_once("::") else {
            return false;
        };
        let Some(offset) = self.offset_at(file, text, pos) else {
            return false;
        };
        let Some((row, _)) = caller.refs.at(offset).next() else {
            return false;
        };
        let Some(usage) = caller
            .fields
            .external
            .iter()
            .find(|u| u.root && u.at == row.start as usize)
        else {
            return false;
        };
        let (Some(child), Some(name)) =
            (text.get(usage.child.clone()), text.get(usage.name.clone()))
        else {
            return false;
        };
        if target.module != format!("{root}::{child}") || child == source_name {
            return false;
        }
        if !self.unique_siblings(caller, target) {
            return false;
        }
        let owner = format!("{}::{name}", target.module);
        let mut types = target
            .defs
            .iter()
            .filter(|s| s.kind.is_type() && s.path == owner);
        let Some(record) = types.next() else {
            return false;
        };
        types.next().is_none()
            && record.kind == Kind::Struct
            && target
                .fields
                .crate_fields
                .binary_search(&record.start)
                .is_ok()
            && d.path
                .strip_prefix(&format!("{owner}::#field::"))
                .is_some_and(|member| {
                    target.snippet(d.start..d.end) == Some(member)
                        && text.get(row.start as usize..row.end as usize) == Some(member)
                })
    }

    // Only a closed, unbranched local binding can be independent of missing crates.
    // Never apply this proof to enumerations, failed lookups or damaged source.
    fn local_binding(&self, file: &str, text: &str, pos: &Value, target: &Symbol) -> bool {
        let Some(part) = self.parts.get(file) else {
            return false;
        };
        let Some(offset) = self.offset_at(file, text, pos) else {
            return false;
        };
        let root = part.module.split("::").next().unwrap();
        let local = |name: &str| name == root || root.strip_suffix("#bin") == Some(name);
        if !local(target.path.split("::").next().unwrap()) {
            return false;
        }
        let mut refs = part.refs.at(offset);
        let Some((_, path)) = refs.next() else {
            return false;
        };
        if refs.next().is_some() {
            return false;
        }
        let mut path = std::borrow::Cow::Borrowed(path);
        let mut visited = BTreeSet::new();
        loop {
            let mut prefix = path.as_ref();
            loop {
                if self.relations().unresolved_globs.contains(prefix) {
                    return false;
                }
                if let Some((key, aliases)) = self.relations().aliases.get_key_value(prefix) {
                    if !visited.insert(key) {
                        return false;
                    }
                    if prefix
                        .rsplit_once("::")
                        .is_some_and(|(scope, _)| self.relations().unresolved_globs.contains(scope))
                    {
                        return false;
                    }
                    let [next] = aliases.as_slice() else {
                        return false;
                    };
                    if !local(next.split("::").next().unwrap()) {
                        return false;
                    }
                    path = std::borrow::Cow::Owned(format!("{next}{}", &path[prefix.len()..]));
                    break;
                }
                let Some((parent, _)) = prefix.rsplit_once("::") else {
                    return path == target.path;
                };
                prefix = parent;
            }
        }
    }
    fn guard(&self, file: &str, offset: usize) -> Option<&str> {
        self.parts
            .get(file)?
            .relations()
            .guards
            .get(file)?
            .iter()
            .find(|(r, _)| r.contains(&offset))
            .and_then(|(_, g)| self.parts.get(file)?.snippet(g.clone()))
    }
    fn candidate(&self, defs: &[Symbol], file: &str, text: &str, p: &Value) -> bool {
        self.offset_at(file, text, p).is_some_and(|i| {
            let imports = &self.relations().uncertain_imports;
            if !imports.is_empty()
                && self.paths_at(file, i).iter().any(|p| {
                    let mut prefix = p.as_str();
                    while let Some((parent, _)) = prefix.rsplit_once("::") {
                        if imports.contains(prefix) {
                            return true;
                        }
                        prefix = parent;
                    }
                    false
                })
            {
                return true;
            }
            self.parts.get(file).is_some_and(|part| {
                part.relations()
                    .opaque_macros
                    .iter()
                    .any(|range| range.contains(&i))
                    || part.refs.at(i).any(|(s, path)| {
                        // Reject an inaccessible sibling even if the root has
                        // attributes that prevent a positive reachability proof.
                        let inaccessible = matches!(defs, [d]
                            if d.kind == Kind::Function && d.path == path
                            && self.parts.get(d.file.as_ref()).is_some_and(|target|
                                target.hidden_from_sibling(part, d)));
                        inaccessible
                            || self.resolve_checked(path.to_owned()).1
                            || s.kind == Kind::Candidate
                            || (s.kind == Kind::Managed
                                && !matches!(defs,[d] if d.kind==Kind::Inherent))
                    })
            })
        })
    }
    fn uncertain(&self, d: &Symbol, file: &str, text: &str, p: &Value) -> bool {
        let mut parent = d.path.as_str();
        while let Some((prefix, _)) = parent.rsplit_once("::") {
            if self.relations().conditional.contains(prefix) {
                return true;
            }
            parent = prefix;
        }
        self.relations().conditional.contains(&d.path)
            && self.guard(&d.file, d.start).is_none_or(|g| {
                self.offset_at(file, text, p)
                    .and_then(|i| self.guard(file, i))
                    != Some(g)
            })
    }
    fn offset_at(&self, file: &str, text: &str, p: &Value) -> Option<usize> {
        let line = p["line"].as_u64()?;
        let col = p["character"].as_u64()?;
        let start = *self.parts.get(file)?.lines.get(line as usize)?;
        let mut units = 0;
        text[start..]
            .split('\n')
            .next()
            .unwrap()
            .char_indices()
            .find_map(|(i, c)| {
                let matched = units == col;
                units += c.len_utf16() as u64;
                matched.then_some(start + i)
            })
    }
    fn matches(
        &self,
        file: &str,
        offset: usize,
        paths: BTreeSet<String>,
        q: &Value,
        window: &mut MatchWindow,
    ) -> Vec<Symbol> {
        if q["operation"] == "references" {
            let targets: BTreeSet<_> = self
                .definitions()
                .filter(|d| paths.contains(&d.path))
                .map(|d| d.path.clone())
                .collect();
            if targets.is_empty() {
                return vec![];
            }
            // A prefix substitution preserves the final identifier except for a
            // whole-path alias. Resolve only those two kinds of potential matches.
            let names: BTreeSet<_> = targets
                .iter()
                .map(|p| p.rsplit("::").next().unwrap())
                .collect();
            let mut results = Vec::new();
            let mut skip = window.skip;
            // Parts are ordered by filename, occurrences by start. Merge only
            // matching declarations in this file, preferring a use on ties.
            for part in self.parts.values() {
                let mut declarations = Vec::new();
                if q["includeDeclaration"] == true {
                    declarations.extend(part.defs.iter().filter(|d| targets.contains(&d.path)));
                    declarations.sort_by_key(|d| d.start);
                }
                let mut declarations = declarations.into_iter().peekable();
                let mut last = None;
                let mut uses = part
                    .refs
                    .iter()
                    .filter(|(r, path)| {
                        if r.kind == Kind::Candidate
                            || !(names.contains(path.rsplit("::").next().unwrap())
                                || self.relations().aliases.contains_key(*path))
                        {
                            return false;
                        }
                        if let Some((key, matched)) = last
                            && key == *path
                        {
                            return matched;
                        }
                        let matched = !self.resolve((*path).to_owned()).is_disjoint(&targets);
                        last = Some((*path, matched));
                        matched
                    })
                    .peekable();
                let mut previous = None;
                loop {
                    let (start, end, path, kind) = match (uses.peek(), declarations.peek()) {
                        (None, None) => break,
                        (Some((r, _)), Some(d)) if d.start < r.start as usize => {
                            let d = declarations.next().unwrap();
                            (d.start, d.end, d.path.as_str(), d.kind)
                        }
                        (Some(_), _) => {
                            let (r, path) = uses.next().unwrap();
                            (r.start as usize, r.end as usize, path, Kind::Reference)
                        }
                        (None, Some(_)) => {
                            let d = declarations.next().unwrap();
                            (d.start, d.end, d.path.as_str(), d.kind)
                        }
                    };
                    if previous.replace(start) == Some(start) {
                        continue;
                    }
                    if skip != 0 {
                        skip -= 1;
                        continue;
                    }
                    results.push(Symbol {
                        file: part.filename.clone(),
                        path: path.into(),
                        kind,
                        start,
                        end,
                    });
                    if results.len() == window.count {
                        return results;
                    }
                }
            }
            return results;
        }
        if q["operation"] == "implementation" {
            let mut results = Vec::new();
            let mut skip = window.skip;
            let mut last = None;
            // A conditional implementation beyond this page still makes
            // the whole answer partial. Keep scanning without cloning it.
            for part in self.parts.values() {
                let relations = part.relations();
                for (key, d) in &relations.implementations {
                    let matched = match last {
                        Some((prior, hit)) if prior == key => hit,
                        _ => {
                            let hit = !self.resolve(key.clone()).is_disjoint(&paths);
                            last = Some((key, hit));
                            hit
                        }
                    };
                    if !matched {
                        continue;
                    }
                    window.conditional_impl |= relations.conditional_impls.contains(&d.start);
                    if skip != 0 {
                        skip -= 1;
                    } else if results.len() < window.count {
                        results.push(d.clone());
                    }
                }
            }
            return results;
        }
        if q["operation"] == "definition" {
            let mut found = Vec::new();
            for path in &paths {
                let start = self
                    .by_path
                    .partition_point(|(part, id)| part.defs[*id].path < *path);
                found.extend(
                    self.by_path[start..]
                        .iter()
                        .map(|(part, id)| &part.defs[*id])
                        .take_while(|d| d.path == *path)
                        .cloned(),
                );
            }
            if paths.len() > 1 {
                found.sort_by(|a, b| (&a.file, a.start).cmp(&(&b.file, b.start)));
            }
            return found;
        }
        self.definitions()
            .filter(|d| {
                paths.contains(&d.path) && (q["operation"] != "typeDefinition" || d.kind.is_type())
            })
            .cloned()
            .map(|mut d| {
                if q["operation"] == "hover"
                    && let Some((s, _)) = self.parts[file]
                        .refs
                        .iter()
                        .find(|(s, _)| s.contains(offset))
                {
                    d.file = self.parts[file].filename.clone();
                    d.start = s.start as usize;
                    d.end = s.end as usize;
                }
                d
            })
            .collect()
    }
}
struct Calls<'a> {
    proofs: tauri::Proofs,
    index: &'a mut Index,
    module: &'a str,
    types: Map<String, Vec<String>>,
}
// A closure captures outer bindings except the names bound by its patterns.
// Do not let an inferred or destructured parameter inherit a receiver type.
struct Shadow<'a>(&'a mut Map<String, Vec<String>>);
impl<'ast> syn::visit::Visit<'ast> for Shadow<'_> {
    fn visit_pat(&mut self, pat: &'ast syn::Pat) {
        match pat {
            syn::Pat::Ident(binding) => {
                self.0.remove(&binding.ident.to_string());
            }
            syn::Pat::Macro(_) | syn::Pat::Verbatim(_) => self.0.clear(),
            _ => {}
        }
        syn::visit::visit_pat(self, pat);
    }
}
impl<'ast> syn::visit::Visit<'ast> for Calls<'_> {
    fn visit_expr_closure(&mut self, expr: &'ast syn::ExprClosure) {
        if expr.inputs.is_empty() {
            syn::visit::visit_expr_closure(self, expr);
            return;
        }
        let outer = self.types.clone();
        for pat in &expr.inputs {
            syn::visit::Visit::visit_pat(&mut Shadow(&mut self.types), pat);
        }
        // Only an explicit crate-rooted path avoids local type parameters
        // and imports. Resolve it against the actual module graph as usual.
        for pat in &expr.inputs {
            if expr.attrs.is_empty()
                && let syn::Pat::Type(t) = pat
                && t.attrs.is_empty()
                && let syn::Pat::Ident(binding) = t.pat.as_ref()
                && binding.attrs.is_empty()
                && binding.subpat.is_none()
                && let Some(path) = fields::declared(&t.ty)
                && path.leading_colon.is_none()
                && path.segments.len() > 1
                && path.segments[0].ident == "crate"
                && path.segments.iter().all(|s| s.arguments.is_empty())
            {
                self.types
                    .insert(binding.ident.to_string(), vec![path_name(path)]);
            }
        }
        syn::visit::visit_expr_closure(self, expr);
        self.types = outer;
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        for arg in &f.sig.inputs {
            if let syn::FnArg::Typed(a) = arg
                && let syn::Pat::Ident(p) = a.pat.as_ref()
            {
                let ty = match a.ty.as_ref() {
                    syn::Type::Reference(r) => r.elem.as_ref(),
                    other => other,
                };
                if let syn::Type::Path(t) = ty {
                    let name = path_name(&t.path);
                    let bounds =
                        if let Some(g) = f.sig.generics.type_params().find(|g| g.ident == name) {
                            let predicates = f
                                .sig
                                .generics
                                .where_clause
                                .iter()
                                .flat_map(|w| &w.predicates)
                                .filter_map(|pred| {
                                    if let syn::WherePredicate::Type(t) = pred
                                        && let syn::Type::Path(path) = &t.bounded_ty
                                        && path.path.is_ident(&g.ident)
                                    {
                                        Some(&t.bounds)
                                    } else {
                                        None
                                    }
                                });
                            g.bounds
                                .iter()
                                .chain(predicates.flatten())
                                .filter_map(|b| {
                                    if let syn::TypeParamBound::Trait(tr) = b {
                                        Some(path_name(&tr.path))
                                    } else {
                                        None
                                    }
                                })
                                .collect()
                        } else {
                            vec![name]
                        };
                    self.types.insert(p.ident.to_string(), bounds);
                }
            }
        }
        self.visit_block(&f.block);
    }
    fn visit_block(&mut self, b: &'ast syn::Block) {
        if !b.stmts.iter().any(|s| matches!(s, syn::Stmt::Local(_))) {
            syn::visit::visit_block(self, b);
            return;
        }
        let outer = self.types.clone();
        syn::visit::visit_block(self, b);
        self.types = outer;
    }
    fn visit_local(&mut self, l: &'ast syn::Local) {
        for attr in l.attrs.iter().filter(|a| a.path().is_ident("cfg")) {
            if let syn::Meta::List(m) = &attr.meta {
                let range =
                    attr.pound_token.span.byte_range().start..l.semi_token.span.byte_range().end;
                let file = self.index.filename.to_string();
                self.index
                    .relations_mut()
                    .guards
                    .entry(file)
                    .or_default()
                    .push((
                        range,
                        m.delimiter.span().open().byte_range().end
                            ..m.delimiter.span().close().byte_range().start,
                    ));
            }
        }
        syn::visit::visit_local(self, l);
        let (pat, explicit) = if let syn::Pat::Type(t) = &l.pat {
            (t.pat.as_ref(), Some(t.ty.as_ref()))
        } else {
            (&l.pat, None)
        };
        if let syn::Pat::Ident(i) = pat {
            let key = i.ident.to_string();
            self.types.remove(&key);
            let owner = match (explicit, l.init.as_ref().map(|init| init.expr.as_ref())) {
                (Some(syn::Type::Path(t)), _) => Some(&t.path),
                (None, Some(syn::Expr::Struct(s))) => Some(&s.path),
                (None, Some(syn::Expr::Path(p))) => Some(&p.path),
                _ => None,
            };
            if let Some(path) = owner {
                self.types.insert(key, vec![path_name(path)]);
            }
        }
    }
    fn visit_expr_path(&mut self, e: &'ast syn::ExprPath) {
        if let Some(id) = e.path.get_ident()
            && let Some(owners) = self.types.get(&id.to_string())
        {
            for owner in owners {
                let path = self.index.path(self.module, owner);
                self.index
                    .relations_mut()
                    .type_uses
                    .push((id.span().byte_range(), path))
            }
        }
        syn::visit::visit_expr_path(self, e)
    }
    fn visit_expr_field(&mut self, e: &'ast syn::ExprField) {
        if let syn::Expr::Path(p) = e.base.as_ref()
            && let syn::Member::Named(id) = &e.member
            && let Some(owners) = self.types.get(&path_name(&p.path))
        {
            let r = id.span().byte_range();
            for owner in owners {
                let path = self
                    .index
                    .path(self.module, &format!("{owner}::#field::{id}"));
                self.index.refs.add(r.clone(), path, Kind::Reference);
            }
        }
        syn::visit::visit_expr_field(self, e);
    }
    fn visit_expr_method_call(&mut self, e: &'ast syn::ExprMethodCall) {
        let mut targets = vec![];
        if let syn::Expr::Path(p) = e.receiver.as_ref()
            && let Some(owners) = self.types.get(&path_name(&p.path))
        {
            for owner in owners {
                targets.push(
                    self.index
                        .path(self.module, &format!("{owner}::{}", e.method)),
                )
            }
        }
        let r = e.method.span().byte_range();
        // A type argument does not prove the return type. Keep these out of exact references.
        if let syn::Expr::MethodCall(inner) = e.receiver.as_ref()
            && let Some(args) = &inner.turbofish
            && args.args.len() == 1
            && let Some(syn::GenericArgument::Type(syn::Type::Path(ty))) = args.args.first()
        {
            let path = self.index.path(
                self.module,
                &format!("{}::{}", path_name(&ty.path), e.method),
            );
            self.index.refs.add(
                r.clone(),
                path,
                if self.proofs.methods.contains(&r.start) {
                    Kind::Managed
                } else {
                    Kind::Candidate
                },
            );
        }
        for path in targets {
            self.index.refs.add(r.clone(), path, Kind::Reference);
        }
        syn::visit::visit_expr_method_call(self, e);
    }
}

// Explicit use bindings are visible throughout their scope. Local
// macro_rules definitions instead take effect in lexical order.
#[derive(Clone, Copy, Default)]
struct MacroScope(u16);
impl MacroScope {
    fn bit(name: &str) -> u16 {
        const NAMES: &[&str] = &[
            "matches",
            "format",
            "assert",
            "assert_eq",
            "assert_ne",
            "debug_assert",
            "debug_assert_eq",
            "debug_assert_ne",
            "json",
            "serde_json",
        ];
        NAMES.iter().position(|&n| n == name).map_or(0, |i| 1 << i)
    }
    fn imports<'a>(mut self, items: impl IntoIterator<Item = &'a Item>) -> Self {
        for item in items {
            if let Item::Use(u) = item {
                self.bind(&u.tree, None)
            } else if let Item::Mod(m) = item
                && m.ident == "serde_json"
            {
                self.0 |= Self::bit("serde_json");
            }
        }
        self
    }
    fn bind(&mut self, tree: &UseTree, source: Option<&str>) {
        match tree {
            UseTree::Name(n) => {
                let name = n.ident.to_string();
                if !matches!(
                    (source, name.as_str()),
                    (Some("serde_json"), "json")
                        | (
                            Some("std" | "core"),
                            "matches"
                                | "assert"
                                | "assert_eq"
                                | "assert_ne"
                                | "debug_assert"
                                | "debug_assert_eq"
                                | "debug_assert_ne"
                        )
                        | (Some("std"), "format")
                ) {
                    self.0 |= Self::bit(&name);
                }
            }
            UseTree::Rename(r) => self.0 |= Self::bit(&r.rename.to_string()),
            UseTree::Path(p) if source.is_none() => self.bind(&p.tree, Some(&p.ident.to_string())),
            UseTree::Path(p) => self.bind(&p.tree, Some("")),
            UseTree::Group(g) => {
                for item in &g.items {
                    self.bind(item, source)
                }
            }
            UseTree::Glob(_) => {}
        }
    }
}
// Keep the original spans. Collect first so an unsupported key or a
// malformed sibling cannot leak a prefix of supposedly proven references.
fn json_values(m: &syn::Macro) -> syn::Result<Vec<syn::Expr>> {
    use syn::parse::{ParseStream, Parser};
    enum Container {
        Root,
        Object,
        Array,
    }
    let mut work = vec![(Container::Root, m.tokens.clone())];
    let mut values = Vec::new();
    while let Some((container, tokens)) = work.pop() {
        let parse = |input: ParseStream<'_>| -> syn::Result<()> {
            loop {
                if !matches!(container, Container::Root) && input.is_empty() {
                    break;
                }
                if matches!(container, Container::Object) {
                    input.parse::<syn::LitStr>()?;
                    input.parse::<syn::Token![:]>()?;
                }
                if input.peek(syn::token::Brace) {
                    let inner;
                    syn::braced!(inner in input);
                    work.push((Container::Object, inner.parse()?));
                } else if input.peek(syn::token::Bracket) {
                    let inner;
                    syn::bracketed!(inner in input);
                    work.push((Container::Array, inner.parse()?));
                } else {
                    let value = input.parse::<syn::Expr>()?;
                    if !matches!(&value,syn::Expr::Path(p) if p.path.is_ident("null")) {
                        values.push(value);
                    }
                }
                if input.is_empty() || matches!(container, Container::Root) {
                    break;
                }
                input.parse::<syn::Token![,]>()?;
            }
            Ok(())
        };
        parse.parse2(tokens)?;
    }
    Ok(values)
}

struct References<'a> {
    shadowed: MacroScope,
    idx: &'a mut Index,
    module: &'a str,
}
impl References<'_> {
    fn opaque_arguments(&mut self, m: &syn::Macro) {
        let delimiters = m.delimiter.span();
        self.idx
            .relations_mut()
            .opaque_macros
            .push(delimiters.open().byte_range().end..delimiters.close().byte_range().start);
    }
    fn record(&mut self, name: String, id: &syn::Ident) {
        let r = id.span().byte_range();
        let path = self.idx.path(self.module, &name);
        self.idx.refs.add(r, path, Kind::Reference);
    }
    fn import(&mut self, prefix: String, u: &UseTree) {
        match u {
            UseTree::Path(p) => self.import(format!("{prefix}{}::", p.ident), &p.tree),
            UseTree::Group(g) => {
                for t in &g.items {
                    self.import(prefix.clone(), t)
                }
            }
            UseTree::Rename(n) => self.record(format!("{prefix}{}", n.ident), &n.ident),
            UseTree::Name(n) => self.record(format!("{prefix}{}", n.ident), &n.ident),
            _ => {}
        }
    }
}
impl<'ast> syn::visit::Visit<'ast> for References<'_> {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if let Some((_, items)) = &m.content {
            let module = format!("{}::{}", self.module, m.ident);
            let mut nested = References {
                shadowed: self.shadowed.imports(items),
                idx: self.idx,
                module: &module,
            };
            for item in items {
                nested.visit_item(item)
            }
        }
    }
    fn visit_block(&mut self, block: &'ast syn::Block) {
        let old = self.shadowed;
        self.shadowed = old.imports(block.stmts.iter().filter_map(|s| match s {
            syn::Stmt::Item(i) => Some(i),
            _ => None,
        }));
        syn::visit::visit_block(self, block);
        self.shadowed = old;
    }
    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if item.mac.path.is_ident("macro_rules")
            && let Some(name) = &item.ident
        {
            self.shadowed.0 |= MacroScope::bit(&name.to_string());
        }
        syn::visit::visit_item_macro(self, item)
    }
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        // Read explicit paths only. Never expand a project macro.
        let name = path_name(&m.path);
        if self.shadowed.0 & MacroScope::bit(&name) != 0
            || (name == "serde_json::json" && self.shadowed.0 & MacroScope::bit("serde_json") != 0)
        {
            self.opaque_arguments(m);
            if let Some(id) = m.path.get_ident() {
                self.record(format!("macro::{id}"), id)
            }
            return;
        }
        if (name == "matches" || matches!(name.as_str(), "std::matches" | "core::matches"))
            && let Ok(subject) = m.parse_body_with(|input: syn::parse::ParseStream| {
                let subject = input.parse::<syn::Expr>()?;
                input.parse::<syn::Token![,]>()?;
                syn::Pat::parse_multi_with_leading_vert(input)?;
                if input.peek(syn::Token![if]) {
                    input.parse::<syn::Token![if]>()?;
                    input.parse::<syn::Expr>()?;
                }
                input.parse::<Option<syn::Token![,]>>()?;
                Ok(subject)
            })
        {
            // Patterns and guard bindings have a separate scope.
            self.visit_expr(&subject);
        }
        if name == "tauri::generate_handler" {
            if let Ok(paths) = m.parse_body_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            ) {
                for p in &paths {
                    self.visit_path(p)
                }
            }
            return;
        }
        if matches!(
            name.as_str(),
            "format"
                | "tokio::join"
                | "assert"
                | "assert_eq"
                | "assert_ne"
                | "debug_assert"
                | "debug_assert_eq"
                | "debug_assert_ne"
        ) && let Ok(args) = m.parse_body_with(
            syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated,
        ) {
            for e in &args {
                self.visit_expr(e)
            }
        }
        if matches!(name.as_str(), "serde_json::json" | "json") {
            match json_values(m) {
                Ok(values) => {
                    for value in values {
                        self.visit_expr(&value)
                    }
                }
                Err(_) => self.opaque_arguments(m),
            }
        }
        if m.path.is_ident("macro_rules") {
            return;
        }
        if let Some(id) = m.path.get_ident() {
            self.record(format!("macro::{id}"), id)
        }
    }
    fn visit_path(&mut self, p: &'ast syn::Path) {
        if let Some(last) = p.segments.last() {
            self.record(path_name(p), &last.ident)
        }
        syn::visit::visit_path(self, p);
    }
    fn visit_item_use(&mut self, u: &'ast syn::ItemUse) {
        self.import(String::new(), &u.tree)
    }
}
