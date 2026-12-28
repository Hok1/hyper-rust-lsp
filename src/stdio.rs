use super::{Provider, with_budget};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, BufRead, Read, Write},
    path::Path,
};
use url::Url;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
#[path = "scan.rs"]
mod scan;

// Only the process-owned adapter accounts for the actual authorized inputs.
// Embedded providers retain their caller-specified hard lease.
fn install(root: &Path, current: &mut Option<Provider>) -> Result<()> {
    let files = scan::sources(root, None)?;
    let bytes = files
        .iter()
        .try_fold(0usize, |n, (path, text)| {
            n.checked_add(path.len())?.checked_add(text.len())
        })
        .ok_or("input size overflow")?;
    let input = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    if let Some(h) = current {
        h.budget = h
            .used_overlays()
            .checked_add(bytes)
            .ok_or("input size overflow")?;
        h.replace_files(h.revision(), input)?;
    } else {
        let uri = Url::from_directory_path(root).map_err(|_| "invalid root")?;
        *current = Some(with_budget(uri.as_str(), "stdio", input, bytes)?);
    }
    Ok(())
}

fn frame(input: &mut impl BufRead) -> Result<Option<Value>> {
    let mut size = None;
    loop {
        let mut s = String::new();
        if input.by_ref().take(8192).read_line(&mut s)? == 0 {
            return Ok(None);
        }
        if s.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = s.split_once(':')
            && k.eq_ignore_ascii_case("Content-Length")
        {
            size = Some(v.trim().parse::<usize>()?)
        }
    }
    let mut bytes = vec![0; size.filter(|n| *n <= 8_000_000).ok_or("invalid frame")?];
    input.read_exact(&mut bytes)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}
pub fn serve_stdio() -> Result<()> {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };
    // One bounded ingress queue. The reader can interrupt an active query
    // without observing or mutating its workspace snapshot.
    let (send, recv) = mpsc::sync_channel(4);
    let active = Arc::new(Mutex::new(BTreeMap::<String, Arc<AtomicBool>>::new()));
    let pending = active.clone();
    std::thread::Builder::new()
        .name("lsp-input".into())
        .spawn(move || {
            let mut input = io::stdin().lock();
            loop {
                let m = match frame(&mut input) {
                    Ok(Some(m)) => m,
                    Ok(None) => break,
                    Err(e) => {
                        let _ = send.send(Err(e.to_string()));
                        break;
                    }
                };
                if m["method"] == "$/cancelRequest" {
                    if let Some(flag) = pending.lock().unwrap().get(&m["params"]["id"].to_string())
                    {
                        flag.store(true, Ordering::Release);
                    }
                    continue;
                }
                let cancel = Arc::new(AtomicBool::new(false));
                if let Some(id) = m.get("id") {
                    pending
                        .lock()
                        .unwrap()
                        .insert(id.to_string(), cancel.clone());
                }
                let exit = m["method"] == "exit";
                if send.send(Ok((m, cancel))).is_err() || exit {
                    break;
                }
            }
        })?;
    let mut out = io::stdout().lock();
    let mut root = None;
    let mut host = None;
    let mut shutdown = false;
    let mut versions = BTreeMap::new();
    for input in recv {
        let (m, cancel) = input?;
        let p = &m["params"];
        let doc = &p["textDocument"];
        let uri = doc["uri"].as_str().unwrap_or("");
        let mut response = json!({"jsonrpc":"2.0","id":m["id"]});
        let result = match m["method"].as_str().unwrap_or("") {
            "exit" => {
                return if shutdown {
                    Ok(())
                } else {
                    Err("exit before shutdown".into())
                };
            }
            "shutdown" => {
                shutdown = true;
                Value::Null
            }
            "initialize" if host.is_none() => {
                let path = Url::parse(p["rootUri"].as_str().ok_or("rootUri")?)?
                    .to_file_path()
                    .map_err(|_| "file root")?;
                let path = path.canonicalize()?;
                install(&path, &mut host)?;
                root = Some(path);
                json!({"capabilities":{"definitionProvider":true,"implementationProvider":true,"referencesProvider":true,"hoverProvider":true,"typeDefinitionProvider":true,"documentSymbolProvider":true,"workspaceSymbolProvider":true,"textDocumentSync":{"openClose":true,"change":1,"save":true}}})
            }
            "textDocument/didOpen" | "textDocument/didChange" => {
                let text = doc["text"]
                    .as_str()
                    .or_else(|| p["contentChanges"][0]["text"].as_str());
                if let (Some(h), Some(text), Some(version)) =
                    (&mut host, text, doc["version"].as_u64())
                {
                    h.budget = h
                        .used_overlays()
                        .checked_add(text.len())
                        .ok_or("input size overflow")?;
                    if h.apply("stdio", uri, version, text).is_ok() {
                        versions.insert(uri.to_owned(), version);
                    }
                }
                continue;
            }
            "workspace/didChangeWatchedFiles" => {
                // Never follow event-supplied paths. Refresh only the initialized root.
                if let Some(root) = &root
                    && p["changes"]
                        .as_array()
                        .is_some_and(|changes| !changes.is_empty())
                {
                    install(root, &mut host)?;
                }
                continue;
            }
            "textDocument/didSave" => {
                if let (Some(h), Some(root)) = (&mut host, &root)
                    && let Some(name) = h.relative(uri)
                    && h.files.contains_key(&name)
                    && doc["version"]
                        .as_u64()
                        .is_none_or(|v| versions.get(uri) == Some(&v))
                {
                    // This worker owns all revisions. Never take text or paths from
                    // a save notification as evidence of a successful disk write.
                    let path = root.join(&name);
                    let disk = path
                        .canonicalize()
                        .ok()
                        .filter(|p| {
                            p.starts_with(root)
                                && Url::from_file_path(p).is_ok_and(|u| u.as_str() == uri)
                        })
                        .and_then(|p| scan::read_disk(&p).ok());
                    if let Some(text) = disk {
                        let budget = h.used_overlays();
                        h.commit_saved(name, text.into(), budget);
                    } else {
                        // Withdraw only the unconfirmed base. Preserve open drafts
                        // until close. A watched rescan can authorize it again.
                        let files = h.files.clone();
                        let input = files
                            .iter()
                            .filter(|(path, _)| **path != name)
                            .map(|(path, text)| (path.as_str(), text.as_ref()))
                            .collect();
                        h.replace_files(h.revision(), input)?;
                    }
                }
                continue;
            }
            "textDocument/didClose" => {
                if let Some(h) = &mut host {
                    h.close("stdio", uri);
                }
                versions.remove(uri);
                continue;
            }
            method @ ("textDocument/typeDefinition"
            | "workspace/symbol"
            | "textDocument/documentSymbol"
            | "textDocument/hover"
            | "textDocument/definition"
            | "textDocument/implementation"
            | "textDocument/references")
                if !shutdown && host.is_some() =>
            {
                let mut q = json!({"contract":"H1","workspaceId":"stdio","sessionId":"stdio","revision":host.as_ref().unwrap().revision(),"requestId":m["id"],"operation":method.split('/').next_back(),"document":{"uri":uri,"version":versions.get(uri).copied().unwrap_or(1)},"position":p["position"],"includeDeclaration":p["context"]["includeDeclaration"]});
                if method == "workspace/symbol" {
                    q["operation"] = json!("workspaceSymbol");
                    q["document"] = Value::Null;
                    q["query"] = p["query"].clone();
                }
                q["limit"] = json!(200);
                let mut r = host.as_ref().unwrap().query_with(&q, &cancel);
                if method == "textDocument/hover" {
                    let i = &r["items"][0];
                    if i["confidence"] == "exact" {
                        json!({"contents":{"kind":"plaintext","value":i["detail"]},"range":i["range"]})
                    } else {
                        Value::Null
                    }
                } else if r["nextCursor"].is_null() {
                    Value::Array(exact_items(method, &mut r))
                } else {
                    if m.get("id").is_none() {
                        continue;
                    }
                    let provider = host.as_ref().unwrap();
                    let size =
                        write_pages(provider, method, q.clone(), r, &cancel, &mut io::sink())?;
                    // The input thread can only cancel. This worker owns all
                    // workspace changes, so replay sees the identical view.
                    active.lock().unwrap().remove(&m["id"].to_string());
                    if !cancel.load(Ordering::Acquire) {
                        let prefix = format!(r#"{{"jsonrpc":"2.0","id":{},"result":["#, m["id"]);
                        let length = prefix
                            .len()
                            .checked_add(size)
                            .and_then(|n| n.checked_add(2))
                            .ok_or("response length overflow")?;
                        write!(out, "Content-Length: {length}\r\n\r\n{prefix}")?;
                        // Once the header is sent the frame must finish.
                        let committed = AtomicBool::new(false);
                        let first = provider.query_with(&q, &committed);
                        write_pages(provider, method, q, first, &committed, &mut out)?;
                        out.write_all(b"]}")?;
                        out.flush()?;
                        continue;
                    }
                    Value::Null
                }
            }
            _ => {
                response["error"] = json!({"code":-32601,"message":"Unsupported method"});
                Value::Null
            }
        };
        if m.get("id").is_none() {
            continue;
        }
        active.lock().unwrap().remove(&m["id"].to_string());
        if cancel.load(Ordering::Acquire) {
            response["error"] = json!({"code":-32800,"message":"Request cancelled"});
        }
        if response.get("error").is_none() {
            response["result"] = result
        }
        let body = response.to_string();
        // One line-buffered write for small responses. The final LF is JSON
        // whitespace inside Content-Length. Don't copy large result pages.
        if body.len() <= 4096 {
            let frame = format!("Content-Length: {}\r\n\r\n{body}\n", body.len() + 1);
            out.write_all(frame.as_bytes())?;
        } else {
            write!(out, "Content-Length: {}\r\n\r\n{body}", body.len())?;
        }
        out.flush()?;
    }
    Ok(())
}

fn exact_items(method: &str, r: &mut Value) -> Vec<Value> {
    r["items"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .filter(|i| i["confidence"] == "exact")
        .map(|i| {
            let location = json!({"uri":i["uri"].take(),"range":i["range"].take()});
            if matches!(method, "textDocument/documentSymbol" | "workspace/symbol") {
                let kind = match i["kind"].as_str().unwrap_or("") {
                    "struct" => 23,
                    "trait" => 11,
                    "enum" => 10,
                    "variant" => 22,
                    "method" => 6,
                    "field" => 8,
                    "constant" => 14,
                    "type" => 5,
                    _ => 12,
                };
                json!({"location":location,"kind":kind,"name":i["name"]})
            } else {
                location
            }
        })
        .collect()
}

// Serialize one page at a time. The first pass measures the exact JSON byte
// count, including separators only between nonempty exact-result pages.
fn write_pages(
    provider: &Provider,
    method: &str,
    mut q: Value,
    mut page: Value,
    cancel: &std::sync::atomic::AtomicBool,
    out: &mut impl Write,
) -> Result<usize> {
    let mut written = 0usize;
    loop {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
        let items = exact_items(method, &mut page);
        if !items.is_empty() {
            let bytes = serde_json::to_vec(&items)?;
            let inner = &bytes[1..bytes.len() - 1];
            if written != 0 {
                out.write_all(b",")?;
                written = written.checked_add(1).ok_or("response length overflow")?;
            }
            out.write_all(inner)?;
            written = written
                .checked_add(inner.len())
                .ok_or("response length overflow")?;
        }
        if page["nextCursor"].is_null() {
            break;
        }
        q["cursor"] = page["nextCursor"].take();
        page = provider.query_with(&q, cancel);
    }
    Ok(written)
}
