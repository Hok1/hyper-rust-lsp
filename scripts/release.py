"""Verify the Windows x64 CI artifacts without executing downloaded code."""

import hashlib
import json
import subprocess
import sys
import tarfile
from pathlib import Path

import tomllib

version = tomllib.loads(Path("Cargo.toml").read_text())["package"]["version"]
tag = "v" + version
sha = sys.argv[1]
assert tag == sys.argv[2]
out = Path("release-assets")
out.mkdir()
reports = Path("reports")
core = Path("docs/CORE_REVISION").read_text().strip()
assert subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip() == sha
source = f"hyper-rust-lsp-{tag}-source.tar.gz"
# Preserve the pinned Git rev. cargo package would replace it with a registry dependency.
subprocess.run(
    [
        "git",
        "-c", "core.autocrlf=false", "-c", "core.eol=lf",
        "archive",
        "--format=tar.gz",
        f"--prefix=hyper-rust-lsp-{version}/",
        f"--output={out / source}",
        sha,
    ],
    check=True,
)
with tarfile.open(out / source) as archive:
    for path in [Path("Cargo.toml"), Path("Cargo.lock"), *Path("src").rglob("*.rs")]:
        assert (
            archive.extractfile(f"hyper-rust-lsp-{version}/{path.as_posix()}").read()
            == subprocess.check_output(["git", "show", f"{sha}:{path.as_posix()}"])
        )
platforms = {source: "source"}
notes = [
    f"hyper-rust-lsp {version} · {sha}",
    "",
    "Platform | Profile | Archive B | CLI B | Core host B | Rust host B | Linked delta B",
    "---|---|---:|---:|---:|---:|---:",
]
for target in ["x86_64-pc-windows-msvc"]:
    name = f"hyper-rust-lsp-{tag}-{target}.tar.xz"
    platforms[name] = target
    platforms[target + ".json"] = target
    record = json.loads((reports / (target + ".json")).read_text())
    assert (
        record["asset"] == name
        and record["version"] == version
        and record["target"] == target
        and record["commit"] == sha
    )
    assert record["core"] == Path("docs/CORE_REVISION").read_text().strip()
    w = record["winner"]
    assert w == min(record["profiles"], key=lambda r: r["archive_bytes"])
    assert w["commit"] == sha and w["target"] == target and w["sqlite"] is False
    comparison = record["sqlite_comparison"]
    assert comparison["sqlite"] is True
    assert all(comparison[k] == w[k] for k in ["profile", "settings", "syn_defaults", "target", "commit", "core"])
    data = (reports / name).read_bytes()
    assert (
        len(data) == w["archive_bytes"]
        and hashlib.sha256(data).hexdigest() == w["sha256"]
    )
    (out / name).write_bytes(data)
    (out / (target + ".json")).write_bytes((reports / (target + ".json")).read_bytes())
    notes.append(
        " | ".join(
            str(w[k])
            for k in [
                "target",
                "profile",
                "archive_bytes",
                "cli_bytes",
                "host_base",
                "host_rust",
                "linked_delta",
            ]
        )
    )
notes.extend(
    [
        "",
        "Windows x64 CLI and stdio server. In-memory CLI without SQLite. For persistent index/query, build the source with --features sqlite and supply an authorized private --cache-dir. Extract with `tar -xf` and run `hyper-rust-lsp --version`.",
        "Each JSON records all tested profiles and the Core revision. The archive target is <1,000,000 bytes. Linked delta compares two minimal hosts, not a Desktop measurement. Source archives are separate.",
        "",
        f"Same-profile SQLite comparison only (not shipped): {comparison['archive_bytes']} B compressed and {comparison['cli_bytes']} B raw.",
        f"Rust source with pinned Core dependency: {source} ({(out / source).stat().st_size} B).",
        f"Core: {core}. CI: https://github.com/Hok1/hyper-rust-lsp/actions/runs/{sys.argv[3]}",
        "Checksums cover binaries, source, measurement reports and manifest.",
    ]
)
assets = [
    {
        "name": name,
        "target": target,
        "bytes": (out / name).stat().st_size,
        "sha256": hashlib.sha256((out / name).read_bytes()).hexdigest(),
    }
    for name, target in platforms.items()
]
manifest = {
    "crate": "hyper-rust-lsp",
    "version": version,
    "tag": tag,
    "commit": sha,
    "sdk_pin": core,
    "targets": ["x86_64-pc-windows-msvc"],
    "ci_run": sys.argv[3],
    "assets": assets,
}
(out / "manifest.json").write_text(
    json.dumps(manifest, indent=2) + "\n", encoding="utf8"
)
(out / "SHA256SUMS").write_text(
    "".join(
        f"{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.name}\n"
        for f in sorted(out.iterdir())
    ),
    encoding="utf8",
    newline="\n",
)
Path("notes.md").write_text("\n".join(notes) + "\n", encoding="utf8")
