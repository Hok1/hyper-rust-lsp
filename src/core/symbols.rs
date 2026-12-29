//! Ordered, page-bounded workspace symbols from independently verified Core sections.
//! Local completeness is not a workspace or authorization proof.
use crate::Index;
use hyper_lsp_core::{Cancellation, Error, Position, Range, Result};
use std::io::Write;
const MAGIC: &[u8; 4] = b"RSY1";

struct Projection<'a> {
    rows: &'a [u8],
    complete: bool,
}

fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
    let (head, rest) = bytes.split_at_checked(n).ok_or(Error::Invalid)?;
    *bytes = rest;
    Ok(head)
}
fn number(bytes: &mut &[u8]) -> Result<u32> {
    Ok(u32::from_le_bytes(
        take(bytes, 4)?.try_into().map_err(|_| Error::Invalid)?,
    ))
}
fn string<'a>(bytes: &mut &'a [u8]) -> Result<&'a str> {
    let n = number(bytes)? as usize;
    std::str::from_utf8(take(bytes, n)?).map_err(|_| Error::Invalid)
}
impl<'a> Projection<'a> {
    fn decode(bytes: &'a [u8]) -> Result<Self> {
        let mut rows = bytes.strip_suffix(MAGIC).ok_or(Error::Invalid)?;
        let complete = match take(&mut rows, 1)? {
            [1] => true,
            [0] => false,
            _ => return Err(Error::Invalid),
        };
        Ok(Self { rows, complete })
    }
    fn locally_complete(&self) -> bool {
        self.complete
    }
    /// The caller supplies the authorized URI and a once-lowercased needle.
    /// Stage results until the entire traversal succeeds.
    fn visit(
        &self,
        needle: &str,
        c: &Cancellation,
        mut visit: impl FnMut(&'a str, &'a str, Range) -> Result<()>,
    ) -> Result<()> {
        let mut bytes = self.rows;
        loop {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            if bytes.is_empty() {
                return Ok(());
            }
            let line = number(&mut bytes)?;
            let start = Position {
                line,
                character: number(&mut bytes)?,
            };
            let end = Position {
                line,
                character: number(&mut bytes)?,
            };
            if start >= end {
                return Err(Error::Invalid);
            }
            let kind_len = take(&mut bytes, 1)?[0] as usize;
            let kind =
                std::str::from_utf8(take(&mut bytes, kind_len)?).map_err(|_| Error::Invalid)?;
            let name = string(&mut bytes)?;
            let folded = string(&mut bytes)?;
            let key = if folded.is_empty() { name } else { folded };
            if key.contains(needle) {
                visit(name, kind, Range { start, end })?;
            }
        }
    }
}

// The seal only covers the file-local H1 rows. It never certifies Cargo reachability.
pub(super) const MARKER: &str = "names/v1/rust";
// Pending children are a topology issue, carried as Partial by the graph proof.
// This marker covers only the exact file-local list of H1 declaration spans.
pub(super) fn proven(leaf: Option<&Index>) -> bool {
    leaf.is_some_and(|p| !p.incomplete && !p.missing_dependencies)
}

pub(super) fn encode(
    out: &mut impl Write,
    text: &str,
    leaf: Option<&Index>,
    c: &Cancellation,
) -> std::io::Result<()> {
    let word = |n: usize| {
        u32::try_from(n)
            .map(u32::to_le_bytes)
            .map_err(|_| std::io::ErrorKind::InvalidData)
    };
    let complete = proven(leaf);
    out.write_all(&[u8::from(complete)])?;
    let (mut offset, mut line, mut col) = (0, 0, 0);
    for d in leaf.into_iter().flat_map(|p| &p.defs) {
        if c.cancelled() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        if d.start < offset {
            (offset, line, col) = (0, 0, 0);
        }
        let gap = text
            .get(offset..d.start)
            .ok_or(std::io::ErrorKind::InvalidData)?;
        for ch in gap.chars() {
            if ch == '\n' {
                line += 1;
                col = 0;
            } else {
                col += ch.len_utf16();
            }
        }
        let token = text
            .get(d.start..d.end)
            .ok_or(std::io::ErrorKind::InvalidData)?;
        if token.is_empty() || token.contains('\n') {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        out.write_all(&word(line)?)?;
        out.write_all(&word(col)?)?;
        col += token.encode_utf16().count();
        out.write_all(&word(col)?)?;
        offset = d.end;
        let kind = d.kind.label();
        out.write_all(&[u8::try_from(kind.len()).map_err(|_| std::io::ErrorKind::InvalidData)?])?;
        out.write_all(kind.as_bytes())?;
        let name = d.path.rsplit("::").next().unwrap();
        let folded = name.to_lowercase();
        for s in [name, if folded == name { "" } else { &folded }] {
            out.write_all(&word(s.len())?)?;
            out.write_all(s.as_bytes())?;
        }
    }

    out.write_all(MAGIC)
}
use super::RustProvider;
use hyper_lsp_core::{
    Confidence, Handle, Item, Lease,
    shared::{Analysis, CandidateQuery, CandidateScope, Projected, ProjectionRole},
};
use std::sync::{Arc, Weak};

/// Keep only while the exact provider, authorization and revision remain active.
pub struct Catalog {
    host: Weak<dyn hyper_lsp_core::HostServices>,
    binding: Weak<()>,
    session: String,
    spec: Analysis,
    _lease: Lease,
    revision: u64,
    scope: CandidateScope,
    partial: bool,
}
impl RustProvider {
    /// Scoped to one clean binding. No draft rebind: changed topology needs fresh proof.
    pub fn symbol_catalog(
        &self,
        h: &Handle,
        session: &str,
        c: &Cancellation,
    ) -> Result<Option<Catalog>> {
        if !self.owns(h) {
            return Err(Error::Denied);
        }
        let spec = &self.shared.as_ref().ok_or(Error::Invalid)?.spec;
        let binding = Arc::downgrade(
            &self
                .binding
                .lock()
                .map_err(|_| Error::Unavailable)?
                .as_ref()
                .ok_or(Error::Stale)?
                .catalog_lifetime,
        );
        let revision = h.revision();
        let Some(proof) = h.prepare_candidates(session, spec, c)? else {
            return Ok(None);
        };
        let checked = self.topology(h, session, c, &proof, |engine, pending| {
            let mut expected = engine.index.parts.keys();
            let scope = h.prepare_section(session, spec, MARKER, c, &mut |uri, _| {
                let Some(path) = engine.relative(uri) else {
                    return Ok(ProjectionRole::Unknown);
                };
                // Only files admitted to this exact Cargo model are classified. A manifest
                // was consumed by Cargo resolution; unreachable files cannot contribute.
                if !engine.index.parts.contains_key(&path) {
                    return Ok(ProjectionRole::VerifiedContext);
                }
                if expected.next() != Some(&path) {
                    return Ok(ProjectionRole::Unknown);
                }
                let part = &engine.index.parts[&path];
                if !part.filename.is_empty()
                    && part.configured_target
                        != super::shared::library_projection(&path, &engine.features)
                {
                    return Ok(ProjectionRole::Unknown);
                }
                Ok(ProjectionRole::Member)
            })?;
            if expected.next().is_some() {
                return Ok(None);
            }
            let Some(scope) = scope else { return Ok(None) };
            let lease = h.reserve(
                session.len() + spec.provider.len() + spec.config.len() + size_of::<Catalog>(),
            )?;
            Ok(Some(Catalog {
                host: Arc::downgrade(&h.host),
                binding,
                session: session.to_owned(),
                spec: spec.clone(),
                _lease: lease,
                revision,
                scope,
                partial: pending || !engine.is_complete(),
            }))
        });
        match checked {
            Err(Error::BudgetExceeded | Error::Unavailable) => Ok(None),
            other => Ok(other?.flatten()),
        }
    }
}

#[derive(Debug)]
pub struct Exhausted {
    pub total: usize,
    pub partial: bool,
    pub sections: usize,
    pub bytes: usize,
}
impl Catalog {
    /// Results are provisional until exhausted. On any error invalidate the stream.
    /// Each callback borrows a page. No opaque cursor is reusable with another query.
    pub fn stream(
        &self,
        term: &str,
        limit: usize,
        c: &Cancellation,
        mut deliver: impl FnMut(&[Item], bool) -> Result<()>,
    ) -> Result<Exhausted> {
        if limit == 0 {
            return Err(Error::Invalid);
        }
        if self.binding.strong_count() == 0 {
            return Err(Error::Stale);
        }
        let h = self.host.upgrade().ok_or(Error::Stale)?;
        let keys = [term.to_lowercase()];
        let needle = &keys[0];
        let _needle = h.reserve(needle.capacity())?;
        let query = CandidateQuery {
            session: &self.session,
            revision: self.revision,
            analysis: &self.spec,
            proven_keys: Some(&keys),
        };
        // Empty input requests every declaration, including unnamed search results.
        let mut plan = if needle.is_empty() {
            let all = [MARKER.to_owned()];
            h.plan_projection(
                &self.scope,
                MARKER,
                CandidateQuery {
                    proven_keys: Some(&all),
                    ..query
                },
                c,
            )?
        } else {
            h.plan_names(&self.scope, MARKER, query, c)?
        }
        .ok_or(Error::Unavailable)?;
        let verify = || -> Result<()> {
            // No-key planning validates this sealed binding without visiting any payload.
            h.plan_projection(
                &self.scope,
                MARKER,
                CandidateQuery {
                    proven_keys: None,
                    ..query
                },
                c,
            )?;
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            if self.binding.strong_count() == 0 || h.revision() != self.revision {
                return Err(Error::Stale);
            }
            Ok(())
        };
        let _page = h.reserve(limit.saturating_mul(size_of::<Item>() + size_of::<Lease>()))?;
        let mut page = Vec::new();
        let mut leases = Vec::new();
        page.try_reserve_exact(limit)
            .map_err(|_| Error::BudgetExceeded)?;
        leases
            .try_reserve_exact(limit)
            .map_err(|_| Error::BudgetExceeded)?;
        let mut summary = Exhausted {
            total: 0,
            partial: self.partial,
            sections: 0,
            bytes: 0,
        };
        loop {
            let mut staged = None;
            if !h.next_section(&self.scope, &mut plan, c, &mut |uri, row| {
                let Projected::Saved(data) = row else {
                    return Err(Error::Stale);
                };
                let charge = h.reserve(uri.len().saturating_add(data.len()))?;
                staged = Some((uri.to_owned(), data.to_vec(), charge));
                Ok(())
            })? {
                break;
            }
            let (uri, bytes, _lease) = staged.ok_or(Error::Invalid)?;
            summary.sections += 1;
            summary.bytes += bytes.len();
            let projection = Projection::decode(&bytes)?;
            if !projection.locally_complete() {
                return Err(Error::Unavailable);
            }
            projection.visit(needle, c, |name, kind, range| {
                leases.push(h.reserve(uri.len() + kind.len() + name.len() + 4)?);
                page.push(Item {
                    uri: uri.clone(),
                    range,
                    name: name.into(),
                    kind: kind.into(),
                    confidence: Confidence::Exact,
                    provider_id: "rust".into(),
                    detail: None,
                    symbol_id: None,
                    reason: None,
                    parent_symbol_id: None,
                });
                summary.total += 1;
                if page.len() == limit {
                    verify()?;
                    deliver(&page, self.partial)?;
                    verify()?;
                    page.clear();
                    leases.clear();
                }
                Ok(())
            })?;
        }
        verify()?;
        if !page.is_empty() || summary.total == 0 {
            deliver(&page, self.partial)?;
            verify()?;
        }
        Ok(summary)
    }
}
