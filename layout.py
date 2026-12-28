# Test-only fresh caches under the Actions runner target. Never use an end-user database.
import sqlite3,sys,pathlib
folder=pathlib.Path(sys.argv[1]).resolve()
assert folder.parent==pathlib.Path("target").resolve() and (folder/".shared-writer.lock").stat().st_size==1
db=folder/"index-v1.sqlite"
assert db.is_file()
rowid=int(sys.argv[2])%2
c=sqlite3.connect(db)
schema=c.execute("SELECT sql FROM sqlite_master WHERE name='shared_facts_v1'").fetchone()[0]
assert 'WITHOUT ROWID' in schema
c.execute('BEGIN IMMEDIATE')
c.execute('ALTER TABLE shared_facts_v1 RENAME TO old_facts')
c.execute(schema.replace('WITHOUT ROWID','') if rowid else schema)
c.execute('INSERT INTO shared_facts_v1 SELECT * FROM old_facts ORDER BY uri,provider')
assert c.execute('SELECT count(*) FROM shared_facts_v1').fetchone()[0]==243
assert not c.execute('SELECT * FROM old_facts EXCEPT SELECT * FROM shared_facts_v1').fetchone()
c.execute('DROP TABLE old_facts')
c.commit()
c.execute('VACUUM')
c.close()
print('layout',sys.argv[2],rowid,db.stat().st_size)

