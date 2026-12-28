//! Query-local proof and UTF-16 columns for a leaf after its source lease ends.
use super::{Index, Kind};
use hyper_lsp_core::{Cancellation, Error, Result};
use std::ops::Range;

#[derive(Default)]
pub(super) struct Released {
    // One bit per excess UTF-8 byte. Scalar boundaries are the only offsets
    // exposed by syn. The prefix avoids rescanning long lines for each result.
    blocks: Vec<(usize, u64)>,
    snippets: Vec<(Range<usize>, Box<str>)>,
}

impl Released {
    fn excess(&self, offset: usize) -> usize {
        if self.blocks.is_empty() {
            return 0;
        }
        let (prefix, mask) = self.blocks[offset / 64];
        prefix + (mask & ((1u64 << (offset % 64)) - 1)).count_ones() as usize
    }
    pub(super) fn units(&self, start: usize, end: usize) -> usize {
        end - start - (self.excess(end) - self.excess(start))
    }
}

impl Index {
    pub(super) fn snippet(&self, range: Range<usize>) -> Option<&str> {
        if let Some(source) = &self.source {
            return source.get(range);
        }
        self.released
            .as_ref()?
            .snippets
            .iter()
            .find(|(r, _)| r == &range)
            .map(|(_, s)| s.as_ref())
    }

    pub(super) fn release_source(
        &mut self,
        c: &Cancellation,
        reserve: impl FnOnce(usize) -> Result<()>,
    ) -> Result<()> {
        let Some(source) = self.source.take() else {
            return Ok(());
        };
        let guards = self
            .relations()
            .guards
            .values()
            .flatten()
            .map(|(_, g)| g.clone());
        let fields = self
            .defs
            .iter()
            .filter(|d| d.kind == Kind::Field)
            .map(|d| d.start..d.end);
        let ranges = guards.chain(fields);
        let blocks = if source.is_ascii() {
            0
        } else {
            source.len() / 64 + 1
        };
        let mut bytes = std::mem::size_of::<Released>()
            + self.lines.capacity() * std::mem::size_of::<usize>()
            + blocks * std::mem::size_of::<(usize, u64)>();
        let mut count = 0;
        for r in ranges.clone() {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            if let Some(s) = source.get(r) {
                bytes = bytes
                    .checked_add(s.len() + std::mem::size_of::<(Range<usize>, Box<str>)>())
                    .ok_or(Error::BudgetExceeded)?;
                count += 1;
            }
        }
        reserve(bytes)?;
        let mut data = Released::default();
        data.snippets
            .try_reserve_exact(count)
            .map_err(|_| Error::BudgetExceeded)?;
        if blocks != 0 {
            let bytes = source.as_bytes();
            data.blocks
                .try_reserve_exact(blocks)
                .map_err(|_| Error::BudgetExceeded)?;
            let mut count = 0;
            for (i, chunk) in bytes.chunks(64).enumerate() {
                if c.cancelled() {
                    return Err(Error::Cancelled);
                }
                let mut mask = 0u64;
                if !chunk.is_ascii() {
                    for (j, &b) in chunk.iter().enumerate() {
                        // A four-byte scalar contributes two UTF-16 units:
                        // its first continuation byte is not excess.
                        if b & 0xc0 == 0x80 && bytes[i * 64 + j - 1] < 0xf0 {
                            mask |= 1 << j;
                        }
                    }
                }
                data.blocks.push((count, mask));
                count += mask.count_ones() as usize;
            }
            if bytes.len().is_multiple_of(64) {
                data.blocks.push((count, 0));
            }
        }
        for r in ranges {
            if c.cancelled() {
                return Err(Error::Cancelled);
            }
            if let Some(s) = source.get(r.clone()) {
                data.snippets.push((r, s.into()));
            }
        }
        self.released = Some(Box::new(data));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn released_columns_match_utf16_across_blocks_and_crlf() {
        let mut text = String::new();
        for i in 0..128 {
            text.push_str(&"x".repeat(i));
            text.push_str("🦀中é\r\n");
        }
        let mut part = Index {
            source: Some(text.as_str().into()),
            ..Index::default()
        };
        part.release_source(&Cancellation::default(), |_| Ok(()))
            .unwrap();
        let data = part.released.unwrap();
        let mut start = 0;
        for (i, ch) in text.char_indices() {
            assert_eq!(data.units(start, i), text[start..i].encode_utf16().count());
            if ch == '\n' {
                start = i + 1;
            }
        }
        assert_eq!(data.units(start, text.len()), 0);
    }
}
