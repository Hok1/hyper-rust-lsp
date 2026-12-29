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

