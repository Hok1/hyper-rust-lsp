"""Prepare an ignored, checksum-verified Core snapshot for offline candidate tests."""
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile

rev = Path("docs/CORE_REVISION").read_text().strip()
git = ["git", "-C", sys.argv[1], "-c", "core.autocrlf=false", "-c", "core.eol=lf"]
if subprocess.check_output([*git, "rev-parse", "--verify", rev + "^{commit}"], text=True).strip() != rev:
    raise ValueError("Expected the full pinned commit ID")
data = subprocess.check_output([*git, "archive", rev])
vendor = Path("target") / ("sdk-" + rev)
dest = vendor / "hyper-lsp-core"
dest.mkdir(parents=True, exist_ok=False)
with tarfile.open(fileobj=io.BytesIO(data)) as archive:
    archive.extractall(dest, filter="data")
files = {p.relative_to(dest).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
         for p in dest.rglob("*") if p.is_file()}
(dest / ".cargo-checksum.json").write_text(json.dumps({"files": files, "package": None}))
Path("target/phase2.toml").write_text(f'''[source.core]
git = "https://github.com/Hok1/hyper-lsp-core"
rev = "{rev}"
replace-with = "local-core"
[source.local-core]
directory = "{vendor.as_posix()}"
''')
