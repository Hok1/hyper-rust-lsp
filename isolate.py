from pathlib import Path
def update(file,old,new):
 p=Path(file)
 s=p.read_text(encoding='utf8')
 assert s.count(old)==1,old
 p.write_text(s.replace(old,new),encoding='utf8')
pin='6b9d646ab812585ccf73ab273484b62bfbf13b39'
update('Cargo.toml',f'git = "https://github.com/Hok1/hyper-lsp-core", rev = "{pin}"','path = "upstream"')
update('Cargo.lock',f'source = "git+https://github.com/Hok1/hyper-lsp-core?rev={pin}#{pin}"\n','')
update('src/core/shared.rs','"neutral-main-v1"','"neutral-main-v1-probe-keys"')
update('src/core/hosted/facts.rs','let hosted = (!hosted_overflow).then_some(&packet);','''let hosted = (!hosted_overflow).then_some(&packet);
if out.wants_candidate_keys() {
 let names=leaf.iter().flat_map(|i|i.defs.iter().map(|d|d.path.as_str()).chain(i.refs.names.iter().map(|s|s.as_ref())));
 let bytes=names.clone().fold(128usize,|n,k|n.saturating_add(24+k.len()));
 let _charge=out.scratch(bytes).map_err(status)?;
 let mut keys=Vec::with_capacity(1+names.clone().count());
 keys.push("scope:requires-proof".to_string());
 for k in names{check(c)?;keys.push(k.to_owned());}
 keys.sort_unstable();keys.dedup();
 out.candidate_keys(&keys).map_err(status)?;
}''')
