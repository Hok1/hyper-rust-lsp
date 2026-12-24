//! Preflight for one conventional Cargo package, before the host splits its inventory.
use super::Files;
use hyper_lsp_core::{Error, Result};
use std::sync::Arc;
use syn::visit::Visit;

/// Read only module-reachable inputs, relative to one authorized package root.
/// The callback must use a pinned session snapshot, bound reads by the supplied
/// remaining bytes and return None only for confirmed absence. Any error means
/// incomplete coverage. Success is not a claim about workspace-wide coverage.
pub fn bounded_crate(
    max_files: usize,
    max_bytes: usize,
    read: impl FnMut(&str, usize) -> Result<Option<Arc<str>>> + Send,
) -> Result<Files> {
    if max_files == 0 || max_bytes == 0 {
        return Err(Error::BudgetExceeded);
    }
    // Isolate syn's thread-local span storage from host spans.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(8 * 1024 * 1024)
            .spawn_scoped(scope, move || {
                walk(max_files, max_bytes, read, |_, base, text| {
                    let ast = syn::parse_file(text).map_err(|_| Error::Invalid)?;
                    let mut guard = Unsupported::default();
                    guard.visit_file(&ast);
                    if guard.conditional {
                        return Err(Error::Unavailable);
                    }
                    let mut children = Vec::new();
                    modules(base, &ast.items, &mut children, max_files)?;
                    drop(ast);
                    proc_macro2::extra::invalidate_current_thread_spans();
                    Ok(children)
                })
            })
            .map_err(|_| Error::Unavailable)?
            .join()
            .map_err(|_| Error::Unavailable)?
    })
}

pub(crate) fn walk(
    max_files: usize,
    max_bytes: usize,
    mut read: impl FnMut(&str, usize) -> Result<Option<Arc<str>>>,
    mut discover: impl FnMut(&str, &str, &str) -> Result<Vec<String>>,
) -> Result<Files> {
    let mut files = Files::new();
    let mut left = max_bytes;
    let mut load = |path: &str| -> Result<Option<Arc<str>>> {
        let allowance = if files.len() < max_files {
            left.saturating_sub(path.len())
        } else {
            0
        };
        let Some(text) = read(path, allowance)? else {
            return Ok(None);
        };
        left = left
            .checked_sub(path.len() + text.len())
            .ok_or(Error::BudgetExceeded)?;
        if files.len() >= max_files {
            return Err(Error::BudgetExceeded);
        }
        if files.insert(path.to_owned(), text.clone()).is_some() {
            return Err(Error::Conflict);
        }
        Ok(Some(text))
    };
    let manifest = load("Cargo.toml")?.ok_or(Error::Missing)?;
    let cargo = toml::from_str::<toml::Value>(&manifest).map_err(|_| Error::Invalid)?;
    if cargo
        .get("package")
        .and_then(|p| p.get("name"))
        .and_then(|v| v.as_str())
        .is_none()
        || ["workspace", "bin", "example", "test", "bench"]
            .iter()
            .any(|k| cargo.get(*k).is_some())
        || cargo.get("lib").and_then(|l| l.get("path")).is_some()
    {
        return Err(Error::Unavailable);
    }
    let mut pending = Vec::new();
    for path in ["src/lib.rs", "src/main.rs"] {
        if let Some(text) = load(path)? {
            pending.push((path.to_owned(), "src".to_owned(), text))
        }
    }
    if pending.is_empty() {
        return Err(Error::Missing);
    }
    while let Some((path, base, text)) = pending.pop() {
        let children = discover(&path, &base, &text)?;
        if children.len() > max_files {
            return Err(Error::BudgetExceeded);
        }
        for dir in children {
            let flat = load(&format!("{dir}.rs"))?;
            let nested = load(&format!("{dir}/mod.rs"))?;
            let child = match (flat, nested) {
                (Some(t), None) => (format!("{dir}.rs"), t),
                (None, Some(t)) => (format!("{dir}/mod.rs"), t),
                (None, None) => return Err(Error::Missing),
                _ => return Err(Error::Conflict),
            };
            pending.push((child.0, dir, child.1));
        }
    }
    Ok(files)
}

// This fast path has no trusted target metadata or macro expansion.
#[derive(Default)]
pub(crate) struct Unsupported {
    pub conditional: bool,
    pub path_override: bool,
}
impl<'ast> Visit<'ast> for Unsupported {
    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        self.path_override |= attr.path().is_ident("path");
        self.conditional |= ["cfg", "cfg_attr", "path"]
            .iter()
            .any(|key| attr.path().is_ident(key));
    }
    fn visit_item_macro(&mut self, _: &'ast syn::ItemMacro) {
        self.conditional = true;
    }
}
pub(crate) fn modules(
    base: &str,
    items: &[syn::Item],
    out: &mut Vec<String>,
    limit: usize,
) -> Result<()> {
    for item in items {
        if let syn::Item::Mod(m) = item {
            if m.ident.to_string().starts_with("r#") {
                return Err(Error::Unavailable);
            }
            let dir = format!("{base}/{}", m.ident);
            if let Some((_, items)) = &m.content {
                modules(&dir, items, out, limit)?
            } else {
                if out.len() >= limit {
                    return Err(Error::BudgetExceeded);
                }
                out.push(dir);
            }
        }
    }
    Ok(())
}
