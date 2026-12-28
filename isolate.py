from pathlib import Path
Path('verify_keys.py').write_text("""import sqlite3,pathlib,sys
p=pathlib.Path(sys.argv[1]).resolve()/'index-v1.sqlite'
assert p.is_relative_to(pathlib.Path('target').resolve())
db=sqlite3.connect(p.as_uri()+'?mode=ro',uri=True)
docs=db.execute('select count(*) from candidate_doc').fetchone()[0]
keys=db.execute('select count(*) from candidate_lookup').fetchone()[0]
facts=db.execute('select count(*) from shared_facts_v1').fetchone()[0]
print('persisted',docs,keys,facts,p.stat().st_size)
assert docs==facts==int(sys.argv[2]) and keys>docs
assert db.execute('select count(*) from candidate_doc d left join shared_facts_v1 f using(uri,provider) where f.uri is null').fetchone()[0]==0
db.close()
""")

t=Path('tests/manifest.rs')
s=t.read_text(encoding='utf8')
d=s[s.index('    #[link(name = "bcrypt")]'):s.index('    let dir = std::env::temp_dir().join(format!("rust-ready-')]
t.write_text(s+'\n'+d+'\n'+Path('measure.rs').read_text(),encoding='utf8')
s=t.read_text()
s=s.replace('let mut all = inventory();\n    let lib = format!("{ROOT}api/src/lib.rs");','''let mut all=inventory();
    let unrelated:usize=std::env::var("EXTRA").unwrap().parse().unwrap();
    for i in 0..unrelated{all.0.insert(format!("{ROOT}outside/noise{i}.rs"),"pub struct Render;".into());}
    println!("extra {unrelated}");
    let lib = format!("{ROOT}api/src/lib.rs");''')
i=s.index('fn prepared_scope_excludes_unrelated_siblings')
j=s.index('        let batch',i)
k=s.index('        println!(',s.index('rt.release_saved(&session',j))
s=s[:j]+'''        for group in uris.chunks(16){
        let batch:Vec<_>=group.iter().map(|&u|Change::Saved{uri:u.into(),text:Arc::from(host.inventory.0[u].as_ref())}).collect();
        rt.apply(&batch).unwrap();drop(batch);
        let views=group.iter().map(|&u|session.view(rust.analysis(),u).unwrap()).collect::<Vec<_>>();
        drop(session.facts_batch_parallel(&views,&c,4).unwrap());drop(views);
        rt.release_saved(&session,session.revision(),group,&c).unwrap();
        }
''' +s[k:]
assert 'extra {unrelated}' in s
t.write_text(s)

for name,k,tag in [('src/core.rs','return Err(Error::Conflict);','eprintln!("mismatch {file} {module} {configured}");'),('src/lib.rs','self.incomplete |= part.incomplete;','if part.incomplete {eprintln!("incomplete {file}");}'),('src/lib.rs','if self.parts.contains_key(file) {','')]:
 if not tag: continue
 p=Path(name)
 s=p.read_text()
 s=s.replace(k,tag+k,1)
 p.write_text(s)
