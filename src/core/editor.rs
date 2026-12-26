use super::RustProvider;
use hyper_lsp_core::{
    Cancellation, Document, Handle, Operation, Position, Range, Request, Status, byte_offset,
    editor::*, position,
};

fn gap(reason: &str) -> Outcome<Batch> {
    Ok(Batch {
        partial_reason: Some(reason.into()),
        ..Default::default()
    })
}
impl EditorProvider for RustProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            provider: "rust".into(),
            language: "rust".into(),
            major: 1,
            config: serde_json::to_string(&self.target).expect("serializable target"),
            index_version: 8,
            operations: if self.shared.is_some() {
                vec![
                    Kind::Hover,
                    Kind::SignatureHelp,
                    Kind::Diagnostics,
                    Kind::CodeActions,
                ]
            } else {
                vec![]
            },
            max_page: 200,
        }
    }
    fn query(&self, h: &Handle, q: &Query, c: &Cancellation) -> Outcome<Batch> {
        if c.cancelled() {
            return Err(Status::Cancelled);
        }
        if !self.owns(h) || q.workspace_id != h.workspace || q.revision != h.revision() {
            return Err(Status::Stale);
        }
        let doc = q.document.as_ref().ok_or(Status::Unsupported)?;
        let snap = h.read(&q.session_id, &doc.uri).map_err(|_| Status::Stale)?;
        if doc.version != snap.version || snap.revision != q.revision {
            return Err(Status::Stale);
        }
        if matches!(
            q.action,
            Action::Diagnostics(Scope::File) | Action::CodeActions { .. }
        ) {
            let packet = self
                .shared
                .as_ref()
                .ok_or(Status::Unsupported)?
                .load(&doc.uri, &snap.text, c)
                .map_err(super::hosted::facts::status)?;
            let mut batch = Batch::default();
            if matches!(q.action, Action::Diagnostics(_)) {
                batch.partial_reason =
                    Some("Rust syntax only; type and dependency checks unavailable".into());
            }
            if let Some((start, end, repair)) = packet.syntax {
                let at = |i| position(&snap.text, i).map_err(|_| Status::Error);
                let range = Range {
                    start: at(start)?,
                    end: at(end)?,
                };
                let id = format!(
                    "rust.syntax:{}:{}:{}:{}",
                    q.revision, doc.uri, doc.version, start
                );
                let fix = format!("{id}:semicolon");
                if let Action::CodeActions {
                    diagnostic_id,
                    range: selected,
                } = &q.action
                {
                    if diagnostic_id == &id
                        && *selected == range
                        && let Some(i) = repair
                    {
                        let pos = at(i)?;
                        batch.items.push(Entry::CodeAction {
                            id: fix,
                            title: "Insert missing semicolon".into(),
                            edits: vec![Edit {
                                range: Range {
                                    start: pos,
                                    end: pos,
                                },
                                expected: String::new(),
                                insert: ";".into(),
                            }],
                        });
                    }
                } else {
                    batch.items.push(Entry::Diagnostic {
                        id,
                        location: Location {
                            document: doc.clone(),
                            range,
                        },
                        severity: Severity::Error,
                        rule: "rust.syntax".into(),
                        message: if repair.is_some() {
                            "Missing semicolon before let"
                        } else {
                            "Rust syntax could not be parsed"
                        }
                        .into(),
                        related: vec![],
                        fix_ids: repair.map(|_| fix).into_iter().collect(),
                    });
                }
            }
            return Ok(batch);
        }
        let (pos, parameter) = match q.action {
            Action::Hover(pos) => (pos, None),
            Action::SignatureHelp(cursor) => {
                let i = byte_offset(&snap.text, cursor).map_err(|_| Status::Error)?;
                let packet = self
                    .shared
                    .as_ref()
                    .ok_or(Status::Unsupported)?
                    .load(&doc.uri, &snap.text, c)
                    .map_err(super::hosted::facts::status)?;
                let Some((offset, n, method)) = packet.call(i) else {
                    return gap("no proven Rust call at cursor");
                };
                (
                    position(&snap.text, offset).map_err(|_| Status::Error)?,
                    Some((n, method)),
                )
            }
            _ => return Err(Status::Unsupported),
        };
        let request = Request {
            contract: "H1".into(),
            operation: Operation::Definition,
            workspace_id: q.workspace_id.clone(),
            session_id: q.session_id.clone(),
            revision: q.revision,
            request_id: q.request_id.clone(),
            document: Some(doc.clone()),
            position: Some(pos),
            query: None,
            limit: None,
            cursor: None,
            include_declaration: None,
        };
        let page = self
            .run(h, &request, c)
            .map_err(super::hosted::facts::status)?;
        let Some(hit) = page.direct(&request) else {
            return match page.status {
                Status::Ok => Ok(Batch::default()),
                Status::Partial => gap("unresolved or ambiguous Rust binding"),
                s => Err(s),
            };
        };
        let target = h.read(&q.session_id, &hit.uri).map_err(|_| Status::Stale)?;
        if target.revision != q.revision {
            return Err(Status::Stale);
        }
        let packet = self
            .shared
            .as_ref()
            .ok_or(Status::Unsupported)?
            .load(&hit.uri, &target.text, c)
            .map_err(super::hosted::facts::status)?;
        let Some(row) = packet.declarations().find(|r| r.selection == hit.range) else {
            return gap("declaration not available");
        };
        let Some(signature) = row.signature else {
            return gap("signature not available");
        };
        if let Some((n, method)) = parameter {
            let Some(params) = row.parameter_types else {
                return gap("not a callable declaration");
            };
            // Dot syntax supplies the receiver, UFCS passes it explicitly.
            let receiver = usize::from(method);
            let active_parameter = n.checked_add(receiver).filter(|i| *i < params.len());
            return Ok(Batch {
                items: vec![Entry::SignatureHelp {
                    signatures: vec![signature],
                    active_signature: 0,
                    active_parameter,
                }],
                ..Default::default()
            });
        }
        let declaration = word(&snap.text, pos)?;
        Ok(Batch {
            items: vec![Entry::Hover {
                declaration,
                signature,
                summary: format!("{} {}", row.kind, row.name),
                source: Location {
                    document: Document {
                        uri: hit.uri.clone(),
                        version: target.version,
                    },
                    range: hit.range,
                },
            }],
            ..Default::default()
        })
    }
}
fn word(text: &str, pos: Position) -> Outcome<Range> {
    let i = byte_offset(text, pos).map_err(|_| Status::Error)?;
    let separator = |ch: char| ch != '_' && !ch.is_alphanumeric();
    let start = text[..i].trim_end_matches(|ch| !separator(ch)).len();
    let end = i + text[i..].find(separator).unwrap_or(text.len() - i);
    Ok(Range {
        start: position(text, start).map_err(|_| Status::Error)?,
        end: position(text, end).map_err(|_| Status::Error)?,
    })
}
