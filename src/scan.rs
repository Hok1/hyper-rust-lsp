use super::{Path, Result, fs};
use std::io::Read;

// Read one opened snapshot, never the optional didSave payload. Validate the
// whole UTF-8 stream, including scalars split across I/O boundaries.
pub(super) fn read_disk(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let before = file.metadata()?;
    if !before.is_file() {
        return Err("not a file".into());
    }
    let size = usize::try_from(before.len())?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size)?;
    let mut chunk = [0u8; 65536];
    while bytes.len() < size {
        let n = chunk.len().min(size - bytes.len());
        file.read_exact(&mut chunk[..n])?;
        bytes.extend_from_slice(&chunk[..n]);
    }
    let after = fs::metadata(path)?;
    if file.read(&mut chunk[..1])? != 0
        || after.len() != before.len()
        || after.modified()? != before.modified()?
        || path.canonicalize()? != path
    {
        return Err("source changed during read".into());
    }
    Ok(String::from_utf8(bytes)?)
}
pub(super) fn sources(root: &Path, mut budget: Option<u64>) -> Result<Vec<(String, String)>> {
    let mut stack = vec![root.to_owned()];
    let mut visited = std::collections::BTreeSet::new();
    let mut files = vec![];
    while let Some(dir) = stack.pop() {
        if !visited.insert(dir.canonicalize()?) {
            continue;
        }
        for ent in fs::read_dir(dir)? {
            let ent = ent?;
            let path = ent.path();
            let ty = ent.file_type()?;
            if ty.is_symlink() || !path.canonicalize()?.starts_with(root) {
                continue;
            }
            if ty.is_dir() {
                if !matches!(
                    ent.file_name().to_str(),
                    Some("target" | ".git" | "node_modules")
                ) {
                    stack.push(path)
                }
            } else if ty.is_file()
                && (path.ends_with("Cargo.toml") || path.extension().is_some_and(|e| e == "rs"))
            {
                if let Some(left) = &mut budget {
                    *left = left
                        .checked_sub(ent.metadata()?.len() + 128)
                        .ok_or("budgetExceeded")?;
                }
                files.push((
                    path.strip_prefix(root)?
                        .to_str()
                        .ok_or("invalid filename")?
                        .replace('\\', "/"),
                    read_disk(&path)?,
                ));
            }
        }
    }
    Ok(files)
}
