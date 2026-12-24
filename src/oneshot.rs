//! The CLI owns exactly one authorized snapshot. stdio retains its edit adapter.
use super::{Path, Result, Url, Value, json, read_sources};
use hyper_lsp_core::{
    Budget, Cancellation, Change, Error, LanguageProvider, Request, Status, collect,
    shared::Runtime,
};
use hyper_rust_lsp::core::SharedRust;
use std::sync::Arc;

fn fail(e: Error) -> String {
    match e {
        Error::BudgetExceeded => "budgetExceeded".into(),
        _ => format!("Core {e:?}"),
    }
}

pub(super) fn run(
    path: &Path,
    request: Option<Request>,
    cache: Option<&Path>,
    report: bool,
) -> Result<Value> {
    let root = path.canonicalize()?;
    let url = Url::from_directory_path(&root).map_err(|_| "invalid root")?;
    let workspace = request.as_ref().map_or("cli", |r| r.workspace_id.as_str());
    let session = request.as_ref().map_or("cli", |r| r.session_id.as_str());
    let budget = Arc::new(Budget::new(64 << 20));
    let rt = match cache {
        None => Runtime::new(workspace, url.as_str(), budget.clone()).map_err(fail)?,
        #[cfg(all(feature = "sqlite", windows))]
        Some(dir) => {
            let private = dir.canonicalize()?;
            if !dir.is_absolute()
                || !private.is_dir()
                || private.starts_with(&root)
                || root.starts_with(&private)
            {
                return Err("use a private external cache directory".into());
            }
            Runtime::open_cached(
                workspace,
                url.as_str(),
                budget.clone(),
                &private,
                100_000_000,
            )
            .map_err(fail)?
        }
        #[cfg(not(all(feature = "sqlite", windows)))]
        Some(_) => return Err("cache requires the sqlite feature on Windows".into()),
    };
    let files = read_sources(&root)?;
    let cargo = files
        .iter()
        .find(|(p, _)| p == "Cargo.toml")
        .and_then(|(_, s)| toml::from_str::<toml::Value>(s).ok());
    let library = cargo
        .as_ref()
        .and_then(|m| {
            m.get("lib")
                .and_then(|l| l.get("name"))
                .or_else(|| m.get("package")?.get("name"))
        })
        .and_then(|v| v.as_str())
        .unwrap_or("workspace")
        .replace('-', "_");
    let rust = SharedRust::install(&rt, url.as_str(), &library, 32 << 20).map_err(fail)?;
    let mut inputs = std::collections::BTreeMap::new();
    for (path, text) in files {
        if path.contains(['\\', ':', '%', '?', '#']) {
            return Err("invalid path".into());
        }
        let uri = url.join(&path)?;
        if !uri.as_str().starts_with(url.as_str())
            || inputs.insert(uri.to_string(), text.into()).is_some()
        {
            return Err("invalid path".into());
        }
    }
    rt.apply(&[Change::Rescan { files: inputs }])
        .map_err(fail)?;
    let (p, h) = rust.connect(session, 20_000_000).map_err(fail)?;
    let c = Cancellation::default();
    let result = if let Some(req) = &request {
        // Standalone requests address snapshot 1. Never upgrade stale input.
        let mut q = req.clone();
        let page = if req.revision != 1 {
            req.page(Status::Stale, vec![])
        } else {
            q.revision = h.revision();
            let mut reply = collect(&p, &h, &q, &c);
            reply.revision = req.revision;
            reply
        };
        serde_json::to_value(page)?
    } else {
        let (symbols, complete) = p.index_summary(&h, session, &c).map_err(fail)?;
        if complete {
            json!({"status":"ok","symbols":symbols,"complete":true})
        } else {
            json!({"status":"partial","symbols":symbols,"complete":false,"reason":"missing dependency or invalid source"})
        }
    };
    if report {
        let mut stats =
            json!({"parses":rust.parses(),"peakLeaseBytes":budget.peak(),"hits":0,"writes":0});
        #[cfg(all(feature = "sqlite", windows))]
        if cache.is_some() {
            let s = rt.cache_stats().map_err(fail)?;
            stats["hits"] = json!(s.hits);
            stats["writes"] = json!(s.writes);
            stats["databaseBytes"] = json!(s.database_bytes);
            stats["lastError"] = json!(s.last_error.map(|e| format!("{e:?}")));
        }
        stats["leaseBytes"] = json!(budget.in_use());
        eprintln!("{stats}");
    }
    p.release(&h, None, "end");
    Ok(result)
}
