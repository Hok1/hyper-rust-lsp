"""Verify the four native CI artifacts without executing downloaded code."""

import hashlib
import json
import sys
from pathlib import Path

import tomllib

version = tomllib.loads(Path("Cargo.toml").read_text())["package"]["version"]
tag = "v" + version
sha = sys.argv[1]
assert tag == sys.argv[2]
out = Path("release-assets")
out.mkdir()
reports = Path("reports")
notes = [
    f"hyper-rust-lsp {version} · {sha}",
    "",
    "Platform | Profile | Archive B | CLI B | Core host B | Rust host B | Linked delta B",
    "---|---|---:|---:|---:|---:|---:",
]
for target in [
    "x86_64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
]:
    name = f"hyper-rust-lsp-{tag}-{target}.tar.xz"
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
    assert w["commit"] == sha and w["target"] == target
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
        "Native CLI and stdio server. Extract with `tar -xf` and run `hyper-rust-lsp --version`.",
        "Each JSON records all tested profiles and the Core revision. The archive target is <1,000,000 bytes. Linked delta compares two minimal hosts, not a Desktop measurement. Source archives are separate.",
        "",
        "Checksums cover binaries and measurement reports.",
    ]
)
(out / "SHA256SUMS").write_text(
    "".join(
        f"{hashlib.sha256(f.read_bytes()).hexdigest()}  {f.name}\n"
        for f in sorted(out.iterdir())
    ),
    encoding="utf8",
)
Path("notes.md").write_text("\n".join(notes) + "\n", encoding="utf8")
