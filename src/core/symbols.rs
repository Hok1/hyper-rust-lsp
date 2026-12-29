//! Borrowed symbol rows inside the same leased facts payload.
//! Local completeness is not a workspace or authorization proof.
use crate::Index;
use hyper_lsp_core::{Cancellation, Error, Position, Range, Result};
use std::io::Write;
const MAGIC: &[u8; 4] = b"RSY1";

pub struct Projection<'a> {
    rows: &'a [u8],
    complete: bool,
    pub(crate) original: &'a [u8],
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
    pub fn decode(bytes: &'a [u8]) -> Result<Self> {
        let body = bytes.strip_suffix(MAGIC).ok_or(Error::Invalid)?;
        let (data, footer) = body
            .split_at_checked(body.len().checked_sub(8).ok_or(Error::Invalid)?)
            .ok_or(Error::Invalid)?;
        let (original, mut rows) = data
            .split_at_checked(
                usize::try_from(u64::from_le_bytes(
                    footer.try_into().map_err(|_| Error::Invalid)?,
                ))
                .map_err(|_| Error::Invalid)?,
            )
            .ok_or(Error::Invalid)?;
        let complete = match take(&mut rows, 1)? {
            [1] => true,
            [0] => false,
            _ => return Err(Error::Invalid),
        };
        Ok(Self {
            rows,
            complete,
            original,
        })
    }
    pub fn encoded_len(&self) -> usize {
        self.rows.len() + 13
    }
    pub fn locally_complete(&self) -> bool {
        self.complete
    }
    /// The caller supplies the authorized URI and a once-lowercased needle.
    /// Stage results until the entire traversal succeeds.
    pub fn visit(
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
pub(super) const MARKER: &str = "rust:symbol-rows:v1";
pub(super) fn proven(leaf: Option<&Index>) -> bool {
    leaf.is_some_and(|p| !p.incomplete && !p.pending_modules && !p.missing_dependencies)
}

pub(super) fn encode(
    out: &mut impl Write,
    original: usize,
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
    out.write_all(&(original as u64).to_le_bytes())?;
    out.write_all(MAGIC)
}
