use super::*;
use crate::{Files, Index, bounded};
use hyper_lsp_core::{Error, Result as CoreResult};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, atomic::Ordering};
use syn::visit::Visit;

#[derive(Serialize, Deserialize)]
pub(in crate::core) struct Packet {
    pub(super) children: Option<Vec<String>>,
    rows: Vec<Row>,
    graph: links::Graph,
    gap: bool,
}
#[derive(Serialize, Deserialize)]
struct Row(#[serde(with = "DeclarationWire")] Declaration);
#[derive(Serialize, Deserialize)]
#[serde(remote = "Declaration")]
struct DeclarationWire {
    symbol_id: String,
    parent_id: Option<String>,
    name: String,
    kind: String,
    range: Range,
    selection: Range,
    signature: Option<String>,
    parameter_types: Option<Vec<Option<String>>>,
    return_type: Option<String>,
}
pub(super) fn status(e: Error) -> Status {
    match e {
        Error::Cancelled => Status::Cancelled,
        Error::BudgetExceeded => Status::BudgetExceeded,
        Error::Stale => Status::Stale,
        _ => Status::Error,
    }
}
impl Packet {
    pub(in crate::core) fn restore(mut self, text: &str) -> CoreResult<Self> {
        fn expand(raw: &mut String, text: &str) -> CoreResult<()> {
            if raw == "()" {
                return Ok(());
            }
            let (start, len) = raw.split_once(':').ok_or(Error::Invalid)?;
            let start = start.parse::<usize>().map_err(|_| Error::Invalid)?;
            let len = len.parse::<usize>().map_err(|_| Error::Invalid)?;
            *raw = text
                .get(start..start.checked_add(len).ok_or(Error::Invalid)?)
                .ok_or(Error::Invalid)?
                .to_owned();
            Ok(())
        }
        for Row(d) in &mut self.rows {
            for part in d
                .signature
                .iter_mut()
                .chain(d.return_type.iter_mut())
                .chain(d.parameter_types.iter_mut().flatten().flatten())
            {
                expand(part, text)?;
            }
        }
        Ok(self)
    }

    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }
}
impl Model {
    pub(super) fn append(&mut self, packet: Packet, doc: &Document) -> Checked<()> {
        if self.rows.len() + packet.rows.len() > MAX_ROWS {
            return Err(Status::BudgetExceeded);
        }
        if let Some(g) = &mut self.graph {
            g.merge(packet.graph, doc, self.rows.len(), packet.rows.len());
        }
        self.gap |= packet.gap;
        self.rows.extend(packet.rows.into_iter().map(|r| r.0));
        Ok(())
    }
}

pub(in crate::core) fn extract(
    workspace: &str,
    library: &str,
    file: &str,
    uri: &str,
    text: &str,
    c: &Cancellation,
    features: &crate::Features,
) -> CoreResult<Vec<u8>> {
    let mut output = Vec::new();
    parse_task(|| {
        check(c)?;
        if let Some(counter) = &features.counter {
            counter.fetch_add(1, Ordering::Relaxed);
        }
        let ast = syn::parse_file(text).ok();
        let mut model = Model {
            offsets: true,
            graph: Some(links::Graph::default()),
            ..Default::default()
        };
        let mut hosted_overflow = false;
        let mut leaf = None;
        let mut children = None;
        if let Some(ast) = ast {
            let stem = file.strip_suffix(".rs").unwrap();
            let base = match stem {
                "src/main" | "src/lib" => "src",
                s => s.strip_suffix("/mod").unwrap_or(s),
            };
            let suffix = base.strip_prefix("src").unwrap_or(base).replace('/', "::");
            let doc = Document {
                uri: uri.into(),
                version: 0,
            };
            match model.visit(workspace, &doc, text, &format!("crate{suffix}"), c, &ast) {
                Ok(()) => {}
                Err(Status::BudgetExceeded) => hosted_overflow = true,
                Err(e) => return Err(e),
            }
            let mut guard = bounded::Unsupported::default();
            guard.visit_file(&ast);
            let mut dirs = Vec::new();
            if bounded::modules(base, &ast.items, &mut dirs, MAX_ROWS).is_ok() {
                if !guard.conditional {
                    children = Some(dirs.clone())
                }
                // Do not bind path overrides or conditional modules to a guessed file.
                if !guard.path_override && file.starts_with("src/") {
                    let module = format!("{library}{suffix}");
                    let mut index = Index {
                        configured_target: features.target.is_some(),
                        features: Arc::new(features.clone()),
                        module: module.clone(),
                        base: base.into(),
                        filename: file.into(),
                        ..Index::default()
                    };
                    // Record unresolved module choices. The query binds flat vs mod.rs
                    // against its authorized file set, never against the extractor's disk.
                    let candidates: Files = dirs
                        .into_iter()
                        .map(|s| (format!("{s}.rs"), Arc::from("")))
                        .collect();
                    index.analyze(&candidates, file, &module, base, ast);
                    index.refs.finish();
                    leaf = Some(index);
                }
            }
        } else {
            model.gap = true
        }
        check(c)?;
        let packet = Packet {
            children,
            rows: model.rows.into_iter().map(Row).collect(),
            graph: model.graph.unwrap(),
            gap: model.gap,
        };
        // One Core lease, two independently decodable projections. Neither
        // navigation nor Hosted needs to allocate the other projection.
        output.extend_from_slice(&[0; 4]);
        serde_json::to_writer(&mut output, &leaf).map_err(|_| Status::Error)?;
        let boundary = u32::try_from(output.len()).map_err(|_| Status::BudgetExceeded)?;
        output[..4].copy_from_slice(&boundary.to_le_bytes());
        if hosted_overflow {
            output.extend_from_slice(b"null");
        } else {
            serde_json::to_writer(&mut output, &packet).map_err(|_| Status::Error)?;
        }
        output.shrink_to_fit();
        Ok(())
    })
    .map_err(|s| match s {
        Status::Cancelled => Error::Cancelled,
        Status::BudgetExceeded => Error::BudgetExceeded,
        _ => Error::Unavailable,
    })?;
    Ok(output)
}
