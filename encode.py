from pathlib import Path
p=Path("src/core/hosted/facts.rs")
s=p.read_text()
s=s.replace("pub(in crate::core) fn extract(",'''// Coalesce small JSON fragments on the parser stack. Core still owns the
// single exactly-sized output and checks cancellation on every drain.
struct Fragments<W> {
    out: W,
    data: [u8; 4096],
    len: usize,
}

impl<W: std::io::Write> std::io::Write for Fragments<W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if data.len() > self.data.len() - self.len {
            self.flush()?;
            if data.len() >= self.data.len() {
                return self.out.write(data);
            }
        }
        let end = self.len + data.len();
        self.data[self.len..end].copy_from_slice(data);
        self.len = end;
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.out.write_all(&self.data[..self.len])?;
        self.len = 0;
        self.out.flush()
    }
}

pub(in crate::core) fn extract(''')
s=s.replace('''        serde_json::to_writer(&mut *out, &leaf).map_err(failure)?;
        serde_json::to_writer(&mut *out, &hosted).map_err(failure)?;''','''        use std::io::Write;
        let mut fragments = Fragments {
            out,
            data: [0; 4096],
            len: 0,
        };
        serde_json::to_writer(&mut fragments, &leaf).map_err(failure)?;
        serde_json::to_writer(&mut fragments, &hosted).map_err(failure)?;
        fragments.flush().map_err(|_| if c.cancelled() { Status::Cancelled } else { Status::Error })?;''')
assert "let mut fragments" in s
p.write_text(s)
