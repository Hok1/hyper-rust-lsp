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

with open('src/core.rs','a',encoding='utf8') as f: f.write('\nimpl RustProvider {\n    pub fn symbol_oracle(\n        &self,\n        h: &Handle,\n        c: &Cancellation,\n        mut output: impl FnMut(usize, Page),\n        terms: &[(&str, usize)],\n    ) -> Vec<String> {\n        let r:Request=serde_json::from_value(serde_json::json!({"contract":"H1","workspaceId":"w","requestId":"symbols","sessionId":"a","revision":h.revision(),"operation":"workspaceSymbol","query":""})).unwrap();\n        self.with_snapshot(h, &r, c, None, |engine| {\n            for (i, (term, limit)) in terms.iter().enumerate() {\n                let mut q = serde_json::to_value(&r).unwrap();\n                q["query"] = (*term).into();\n                q["limit"] = (*limit).into();\n                loop {\n                    let page: Page =\n                        serde_json::from_value(engine.query_snapshot(&q, || false)).unwrap();\n                    assert!(matches!(page.status, Status::Ok | Status::Partial));\n                    let cursor = page.next_cursor.clone();\n                    output(i, page);\n                    if let Some(next) = cursor {\n                        q["cursor"] = next.into()\n                    } else {\n                        break;\n                    }\n                }\n            }\n            engine.index.parts.keys().cloned().collect()\n        })\n        .unwrap()\n    }\n}\n')
