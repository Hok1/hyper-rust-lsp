use super::*;
use hyper_lsp_core::{Confidence, Error};
use std::collections::BTreeMap;

type Edge = (usize, usize, RelationKind);
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Graph {
    #[serde(skip)]
    pub docs: Vec<std::sync::Arc<Document>>,
    shapes: BTreeMap<usize, (usize, bool, usize, bool)>,
    types: BTreeMap<String, Option<usize>>,
    implementations: Vec<(usize, String, String)>,
    // Trait row -> ordered type parameters, impl row -> supplied types.
    // Absence means non-generic. None records an unsupported argument.
    generics: BTreeMap<usize, Option<Vec<String>>>,
    gap: bool,
}
// Resolve only explicit paths within this crate. Never search by final segment.
fn qualify(module: &str, path: &syn::Path) -> Option<String> {
    if path.leading_colon.is_some() {
        return None;
    }
    let mut base = module.to_string();
    for seg in &path.segments {
        let name = seg.ident.to_string();
        match name.as_str() {
            "crate" => base = "crate".into(),
            "self" => {}
            "super" => base = base.rsplit_once("::")?.0.into(),
            _ => {
                base.push_str("::");
                base.push_str(&name);
            }
        }
    }
    Some(base)
}

fn primitive(name: &str) -> bool {
    matches!(
        name,
        "bool"
            | "char"
            | "str"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "f32"
            | "f64"
    )
}

fn arguments(
    args: &syn::AngleBracketedGenericArguments,
    generics: &syn::Generics,
) -> Option<Vec<String>> {
    args.args
        .iter()
        .map(|arg| {
            let syn::GenericArgument::Type(syn::Type::Path(ty)) = arg else {
                return None;
            };
            let id = ty.path.get_ident().filter(|_| ty.qself.is_none())?;
            let name = id.to_string();
            (primitive(&name) || generics.type_params().any(|p| p.ident == *id)).then_some(name)
        })
        .collect()
}

// Compare already parsed type spans without expanding aliases or running
// another parser. Only fully qualified standard constructors are admissible.
// Track remaining arguments iteratively so nesting cannot grow the call stack.
fn nested_binding(
    mut expected: &str,
    mut actual: &str,
    params: &[String],
    args: &[String],
) -> bool {
    let mut remaining = Vec::<u8>::new();
    loop {
        expected = expected.trim_start();
        actual = actual.trim_start();
        let end = expected.find(['<', ',', '>']).unwrap_or(expected.len());
        let name = expected[..end].trim_end();
        let arity = match name {
            "::std::vec::Vec"
            | "::alloc::vec::Vec"
            | "::std::option::Option"
            | "::core::option::Option"
            | "::std::boxed::Box"
            | "::alloc::boxed::Box" => 1,
            "::std::result::Result" | "::core::result::Result" => 2,
            _ => 0,
        };
        let target = if arity > 0 {
            name
        } else if let Some(i) = params.iter().position(|p| p == name) {
            args[i].as_str()
        } else if primitive(name) {
            name
        } else {
            return false;
        };
        expected = &expected[end..];
        let Some(rest) = actual.strip_prefix(target) else {
            return false;
        };
        actual = rest.trim_start();
        if arity > 0 {
            let (Some(e), Some(a)) = (expected.strip_prefix('<'), actual.strip_prefix('<')) else {
                return false;
            };
            remaining.push(arity);
            expected = e;
            actual = a;
            continue;
        }
        loop {
            let Some(count) = remaining.last_mut() else {
                return expected.is_empty() && actual.is_empty();
            };
            *count -= 1;
            // Each side may include a trailing comma independently, but
            // only after all required arguments of this constructor.
            if *count == 0 {
                expected = expected.strip_prefix(',').unwrap_or(expected).trim_start();
                actual = actual.strip_prefix(',').unwrap_or(actual).trim_start();
            }
            let sep = if *count == 0 { '>' } else { ',' };
            let (Some(e), Some(a)) = (expected.strip_prefix(sep), actual.strip_prefix(sep)) else {
                return false;
            };
            expected = e.trim_start();
            actual = a.trim_start();
            if sep == ',' {
                break;
            }
            remaining.pop();
        }
    }
}

impl Graph {
    fn compatible(
        &self,
        tr: usize,
        implementation: usize,
        declaration: &Declaration,
        method: &Declaration,
    ) -> bool {
        let (Some(want), Some(got), Some(ret), Some(actual)) = (
            &declaration.parameter_types,
            &method.parameter_types,
            &declaration.return_type,
            &method.return_type,
        ) else {
            return false;
        };
        let bindings = match (self.generics.get(&tr), self.generics.get(&implementation)) {
            (None, None) => None,
            (Some(Some(params)), Some(Some(args))) if params.len() == args.len() => {
                Some((params, args))
            }
            _ => return false,
        };
        let equal = |expected: &str, found: &str| {
            let Some((params, args)) = bindings else {
                return expected == found;
            };
            if let Some(i) = params.iter().position(|p| p == expected) {
                return args[i] == found;
            }
            if expected.starts_with("::")
                && expected.contains('<')
                && nested_binding(expected, found, params, args)
            {
                return true;
            }
            // Never substitute substrings, associated paths or ambiguous
            // nested names. Equal spelling alone does not bind a parameter.
            expected == found
                && !expected
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|word| params.iter().zip(args).any(|(p, a)| p == word && p != a))
        };
        equal(ret, actual)
            && want.len() == got.len()
            && want
                .iter()
                .zip(got)
                .all(|(a, b)| matches!((a,b),(Some(a),Some(b)) if equal(a,b)))
    }

    pub(super) fn merge(&mut self, other: Self, doc: &Document, offset: usize, n: usize) {
        self.docs
            .extend(std::iter::repeat_n(std::sync::Arc::new(doc.clone()), n));
        self.generics
            .extend(other.generics.into_iter().map(|(i, x)| (i + offset, x)));
        self.shapes
            .extend(other.shapes.into_iter().map(|(i, x)| (i + offset, x)));
        for (name, id) in other.types {
            self.types
                .entry(name)
                .and_modify(|v| *v = None)
                .or_insert(id.map(|i| i + offset));
        }
        self.implementations.extend(
            other
                .implementations
                .into_iter()
                .map(|(i, tr, ty)| (i + offset, tr, ty)),
        );
        self.gap |= other.gap;
    }
    pub fn method(&mut self, row: usize, sig: &Signature) {
        self.shapes.insert(
            row,
            (
                sig.inputs.len(),
                sig.receiver().is_some(),
                sig.generics.type_params().count(),
                sig.asyncness.is_some(),
            ),
        );
    }
    pub fn record(&mut self, item: &Item, module: &str, name: &syn::Ident, row: usize) {
        if let Item::Trait(t) = item
            && !t.generics.params.is_empty()
        {
            self.generics.insert(
                row,
                t.generics
                    .params
                    .iter()
                    .map(|param| match param {
                        syn::GenericParam::Type(t) => Some(t.ident.to_string()),
                        _ => None,
                    })
                    .collect(),
            );
        }
        match item {
            Item::Struct(_) | Item::Enum(_) | Item::Trait(_) => {
                self.types
                    .entry(format!("{module}::{name}"))
                    .and_modify(|i| *i = None)
                    .or_insert(Some(row));
            }
            Item::Impl(i) if i.trait_.is_some() => {
                let (negative, path, _) = i.trait_.as_ref().unwrap();
                let syn::Type::Path(owner) = i.self_ty.as_ref() else {
                    self.gap = true;
                    return;
                };
                if negative.is_some()
                    || owner.qself.is_some()
                    || i.generics.type_params().any(|param| {
                        param.ident == owner.path.segments[0].ident
                            || param.ident == path.segments[0].ident
                    })
                {
                    self.gap = true;
                    return;
                }
                match &path.segments.last().unwrap().arguments {
                    syn::PathArguments::None => {}
                    syn::PathArguments::AngleBracketed(args) => {
                        self.generics.insert(row, arguments(args, &i.generics));
                    }
                    syn::PathArguments::Parenthesized(_) => {
                        self.generics.insert(row, None);
                    }
                }
                if let (Some(tr), Some(ty)) = (qualify(module, path), qualify(module, &owner.path))
                {
                    self.implementations.push((row, tr, ty))
                } else {
                    self.gap = true
                }
            }
            _ => {}
        }
    }
    fn edges(
        &self,
        rows: &[Declaration],
        s: &Scope,
        c: &Cancellation,
    ) -> Checked<(Vec<Edge>, bool)> {
        let mut gap = self.gap;
        let mut methods = BTreeMap::new();
        for (i, d) in rows.iter().enumerate() {
            if d.kind == "method" {
                let key = (d.parent_id.as_deref().unwrap(), d.name.as_str());
                if methods.insert(key, i).is_some() {
                    return Ok((vec![], true));
                }
            }
        }
        let mut out = Vec::new();
        let mut pair = |a: usize, b: usize, forward, reverse| {
            for (i, j, kind) in [(a, b, forward), (b, a, reverse)] {
                if *self.docs[i] == s.document && intersects(s.visible, rows[i].selection) {
                    out.push((i, j, kind));
                }
            }
        };
        for (i, tr, ty) in &self.implementations {
            check(c)?;
            let (Some(Some(t)), Some(Some(owner))) = (self.types.get(tr), self.types.get(ty))
            else {
                gap = true;
                continue;
            };
            if rows[*t].kind != "trait" || !matches!(rows[*owner].kind.as_str(), "struct" | "enum")
            {
                gap = true;
                continue;
            }
            pair(
                *i,
                *t,
                RelationKind::Implements,
                RelationKind::ImplementedBy,
            );
            let parent = rows[*i].symbol_id.as_str();
            for (&(id, name), &m) in methods.range((parent, "")..) {
                if id != parent {
                    break;
                }
                if let Some(&target) = methods.get(&(rows[*t].symbol_id.as_str(), name)) {
                    // Arity alone cannot prove an override during an incomplete
                    // edit. Unresolved substitutions and aliases stay partial.
                    let method = &rows[m];
                    let declaration = &rows[target];
                    if self.shapes.get(&m) != self.shapes.get(&target)
                        || !self.compatible(*t, *i, declaration, method)
                    {
                        gap = true;
                        continue;
                    }
                    pair(
                        m,
                        target,
                        RelationKind::Override,
                        RelationKind::OverriddenBy,
                    );
                } else {
                    gap = true
                }
            }
        }
        out.sort_by_key(|&(i, j, _)| (rows[i].selection, j));
        Ok((out, gap))
    }
}
fn partial(q: &HostedQuery) -> HostedResult<Relation> {
    if q.cursor().is_some() {
        return Err(Status::Stale);
    }
    Ok(Batch {
        items: vec![],
        next_cursor: None,
        partial_reason: Some("Cannot establish a complete local Cargo module graph".into()),
    })
}
// Only one outstanding, explicitly leased relation continuation per binding.
// A displaced page is reconstructible from Core facts. No AST or source is pinned.
pub(in crate::core) struct Continuation {
    scope: Scope,
    key: u64,
    rows: Vec<Relation>,
    gap: bool,
    _lease: hyper_lsp_core::Lease,
}
impl Continuation {
    fn matches(&self, s: &Scope) -> bool {
        let old = &self.scope;
        old.revision == s.revision
            && old.generation == s.generation
            && old.session_id == s.session_id
            && old.document == s.document
            && old.visible == s.visible
            && old.limit == s.limit
            && old.workspace_id == s.workspace_id
    }
    fn batch(&self, q: &HostedQuery) -> HostedResult<Relation> {
        page(q, self.key, self.rows.iter().cloned(), self.gap)
    }
}
pub(super) fn relations(
    p: &RustProvider,
    h: &Handle,
    q: &HostedQuery,
    c: &Cancellation,
) -> HostedResult<Relation> {
    let cap = p.budget(h, q, c)?;
    let s = q.scope();
    if p.shared.is_some() {
        let mut state = p.binding.lock().map_err(|_| Status::Error)?;
        let b = state.as_mut().ok_or(Status::Stale)?;
        if q.cursor().is_some()
            && let Some(saved) = b.continuation.as_ref().filter(|v| v.matches(s))
        {
            let batch = saved.batch(q)?;
            if batch.next_cursor.is_none() {
                b.continuation = None;
            }
            return Ok(batch);
        }
        b.continuation = None;
    }
    let root = url::Url::parse(&p.root).map_err(|_| Status::Error)?;
    let docs = std::sync::Mutex::new(BTreeMap::new());
    let mut hash = DefaultHasher::new();
    (s.generation, s.revision, &s.document.uri).hash(&mut hash);
    let read = |path: &str, left: usize| {
        if c.cancelled() {
            return Err(Error::Cancelled);
        }
        let uri = root.join(path).map_err(|_| Error::Invalid)?.to_string();
        if !uri.starts_with(&p.root) {
            return Err(Error::Denied);
        }
        let snap = match h.read(&s.session_id, &uri) {
            Ok(v) => v,
            Err(Error::Missing) => return Ok(None),
            Err(e) => return Err(e),
        };
        if snap.revision != s.revision {
            return Err(Error::Stale);
        }
        if snap.text.len() > left {
            return Err(Error::BudgetExceeded);
        }
        (path, snap.version, &snap.text).hash(&mut hash);
        docs.lock().map_err(|_| Error::Unavailable)?.insert(
            path.to_owned(),
            Document {
                uri,
                version: snap.version,
            },
        );
        Ok(Some(snap.text))
    };
    let mut model = Model {
        graph: Some(Graph::default()),
        ..Default::default()
    };
    // Each path consumes at least one byte of the host input lease. Walk only
    // reachable modules and merge each projection before reading the next.
    let files = if let Some(shared) = &p.shared {
        crate::bounded::walk(cap, cap, read, |path, _, text| {
            let uri = root.join(path).map_err(|_| Error::Invalid)?.to_string();
            let mut packet = shared.load(&s.session_id, &uri, text, c)?;
            let children = packet.children.take().ok_or(Error::Unavailable)?;
            model.append(packet, &docs.lock().map_err(|_| Error::Unavailable)?[path]);
            Ok(children)
        })
    } else {
        crate::bounded_crate(cap, cap, read)
    };
    let files = match files {
        Ok(files) => files,
        Err(Error::Cancelled) => return Err(Status::Cancelled),
        Err(Error::Stale) => return Err(Status::Stale),
        Err(Error::BudgetExceeded) => return Err(Status::BudgetExceeded),
        Err(_) => return partial(q),
    };
    let docs = docs.into_inner().map_err(|_| Status::Error)?;
    if !docs.values().any(|d| *d == s.document) {
        return partial(q);
    }
    let multiple = files.contains_key("src/lib.rs") && files.contains_key("src/main.rs");
    if multiple {
        return partial(q);
    }
    if p.shared.is_none() {
        super::parse_task(|| {
            for (path, text) in &files {
                let Some(src) = path
                    .strip_prefix("src/")
                    .and_then(|v| v.strip_suffix(".rs"))
                else {
                    continue;
                };
                let module = match src {
                    "lib" | "main" => "crate".into(),
                    other => format!(
                        "crate::{}",
                        other
                            .strip_suffix("/mod")
                            .unwrap_or(other)
                            .replace('/', "::")
                    ),
                };
                model.parse(s, &docs[path], text, &module, c)?;
            }
            Ok(())
        })?;
    }
    p.budget(h, q, c)?;
    if model.gap {
        return partial(q);
    }
    let (edges, gap) = model.graph.as_ref().unwrap().edges(&model.rows, s, c)?;
    check(c)?;
    let graph = model.graph.as_ref().unwrap();
    let endpoint = |i: usize| Endpoint {
        document: (*graph.docs[i]).clone(),
        selection: model.rows[i].selection,
        symbol_id: model.rows[i].symbol_id.clone(),
    };
    let key = hash.finish();
    let make = |(i, j, kind)| Relation {
        source: endpoint(i),
        target: endpoint(j),
        kind,
        confidence: Confidence::Exact,
    };
    if p.shared.is_some() && edges.len() > s.limit {
        let endpoint_bytes = |i: usize| graph.docs[i].uri.len() + model.rows[i].symbol_id.len();
        let bytes = std::mem::size_of::<Continuation>()
            + s.workspace_id.len()
            + s.session_id.len()
            + s.document.uri.len()
            + edges
                .iter()
                .map(|&(i, j, _)| {
                    std::mem::size_of::<Relation>() + endpoint_bytes(i) + endpoint_bytes(j)
                })
                .sum::<usize>();
        if bytes <= cap
            && let Ok(lease) = h.host.reserve(bytes)
        {
            let saved = Continuation {
                scope: s.clone(),
                key,
                rows: edges.into_iter().map(make).collect(),
                gap,
                _lease: lease,
            };
            let batch = saved.batch(q)?;
            if batch.next_cursor.is_some() {
                p.budget(h, q, c)?;
                let mut state = p.binding.lock().map_err(|_| Status::Error)?;
                state.as_mut().ok_or(Status::Stale)?.continuation = Some(saved);
            }
            return Ok(batch);
        }
    }
    page(q, key, edges.into_iter().map(make), gap)
}
