"""Native CI release experiment. Run from the repository root after cargo fetch."""

import hashlib
import io
import json
import lzma
import os
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

import tomllib

NAME = "hyper-rust-lsp"
EXE = ".exe" if os.name == "nt" else ""
PROFILES = [
    # name, opt-level, LTO, codegen units, syn defaults
    ("stripped", "3", "false", 16, True),
    ("thin-s", "s", "thin", 1, True),
    ("fat-z", "z", "fat", 1, True),
    ("fat-z-min", "z", "fat", 1, False),
]


def output(*args):
    return subprocess.check_output(
        args, text=True, encoding="utf8", timeout=120
    ).strip()


def sha(data):
    return hashlib.sha256(data).hexdigest()


def notices(sqlite):
    flags = ["--features", "sqlite"] if sqlite else []
    metadata = json.loads(
        output("cargo", "metadata", *flags, "--format-version=1", "--locked", "--offline")
    )
    result = []
    for p in sorted(metadata["packages"], key=lambda p: (p["name"], p["version"])):
        home = Path(p["manifest_path"]).parent
        files = sorted(
            f
            for f in home.iterdir()
            if f.is_file()
            and f.name.upper().startswith(("LICENSE", "NOTICE", "COPYING"))
        )
        if not files:
            raise RuntimeError("License missing: " + p["name"])
        result.append(f"{p['name']} {p['version']} ({p['license']})")
        result.extend(f.read_text(encoding="utf8") for f in files)
    return "\n\n".join(result).encode()


def package(binary, info, licenses):
    buf = io.BytesIO()
    with tarfile.open(fileobj=buf, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        for name, content in [
            (NAME + EXE, binary),
            ("LICENSE", Path("LICENSE").read_bytes()),
            ("THIRD-PARTY.txt", licenses),
            ("BUILD.json", json.dumps(info, sort_keys=True).encode()),
        ]:
            member = tarfile.TarInfo(name)
            member.size = len(content)
            member.mode = 0o755 if name == NAME + EXE else 0o644
            tar.addfile(member, io.BytesIO(content))
    filters = [{"id": lzma.FILTER_LZMA2, "preset": 7 | lzma.PRESET_EXTREME}]
    if info["target"].startswith("x86_64"):
        filters.insert(0, {"id": lzma.FILTER_X86})
    return lzma.compress(buf.getvalue(), filters=filters)


def smoke(exe, version, sqlite=False):
    assert output(exe, "--version") == version
    root = Path("fixtures/pair").resolve()
    index = json.loads(output(exe, "index", "--root", root, "--json"))
    assert index["symbols"] > 0 and index["complete"]
    query = json.loads(Path("fixtures/request.json").read_text())
    query["document"]["uri"] = (root / "app/src/main.rs").as_uri()
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "request.json"
        path.write_text(json.dumps(query), encoding="utf8")
        result = json.loads(
            output(exe, "query", "--root", root, "--request", path, "--json")
        )
        assert (
            result["items"][0]["name"] == "Render"
            and result["items"][0]["confidence"] == "exact"
        )
        cache = Path(tmp) / "private"
        cache.mkdir()
        if not sqlite:
            denied = subprocess.run(
                [exe, "index", "--root", root / "api", "--cache-dir", cache],
                capture_output=True, timeout=60,
            )
            assert denied.returncode and b"sqlite feature" in denied.stdout
            assert not list(cache.iterdir())
        else:
            for hits, parses in [(0, 2), (2, 0)]:
                check = subprocess.run(
                    [exe, "index", "--root", root / "api", "--cache-dir", cache, "--cache-stats"],
                    capture_output=True, check=True, timeout=60,
                )
                stats = json.loads(check.stderr)
                assert json.loads(check.stdout)["complete"]
                assert (stats["hits"], stats["parses"]) == (hits, parses)
    frames = []
    for i, (method, params) in enumerate(
        [
            ("initialize", {"rootUri": root.as_uri()}),
            ("initialized", {}),
            (
                "textDocument/definition",
                {"textDocument": query["document"], "position": query["position"]},
            ),
            ("shutdown", {}),
            ("exit", {}),
        ]
    ):
        message = {"jsonrpc": "2.0", "method": method, "params": params}
        if i in (0, 2, 3):
            message["id"] = i
        body = json.dumps(message).encode()
        frames.append(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    data = subprocess.check_output([exe, "--stdio"], input=b"".join(frames), timeout=30)
    replies = []
    while data:
        header, data = data.split(b"\r\n\r\n", 1)
        size = int(header.split(b":")[1])
        replies.append(json.loads(data[:size]))
        data = data[size:]
    assert [r["id"] for r in replies] == [0, 2, 3]
    assert replies[1]["result"][0]["uri"] == (root / "api/src/model.rs").as_uri()


def main():
    version = tomllib.loads(Path("Cargo.toml").read_text())["package"]["version"]
    commit = output("git", "rev-parse", "HEAD")
    assert commit == os.environ["GITHUB_SHA"]
    target = next(
        s.split(": ")[1]
        for s in output("rustc", "-vV").splitlines()
        if s.startswith("host: ")
    )
    assert target == sys.argv[1], target
    info = {
        "version": version,
        "commit": commit,
        "target": target,
        "compiler": output("rustc", "--version"),
        "core": Path("docs/CORE_REVISION").read_text().strip(),
    }
    assert info["core"] in Path("Cargo.lock").read_text()
    # The output is distributed publicly. Replace absolute runner paths in diagnostics.
    os.environ["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(
        [
            f"--remap-path-prefix={Path.cwd()}=/workspace",
            f"--remap-path-prefix={Path.home()}=/builder",
        ]
    )
    licenses = notices(False)
    rows = []
    best = None
    out = Path("dist")
    out.mkdir(exist_ok=True)
    # Only memory builds are eligible. Rebuild the winning profile once with
    # SQLite for an apples-to-apples size and restart check on this same SHA.
    for i in range(len(PROFILES) + 1):
        sqlite = i == len(PROFILES)
        if sqlite:
            i = min(range(len(rows)), key=lambda j: rows[j]["archive_bytes"])
        label, opt, lto, units, defaults = PROFILES[i]
        profile = {
            "strip": "symbols",
            "lto": lto,
            "opt_level": opt,
            "codegen_units": str(units),
            "panic": "unwind",
        }
        os.environ.update(
            {"CARGO_PROFILE_RELEASE_" + k.upper(): v for k, v in profile.items()}
        )
        args = [] if defaults else ["--no-default-features"]
        if sqlite:
            args += ["--features", "sqlite"]
        subprocess.run(
            [
                "cargo",
                "build",
                "--release",
                "--locked",
                "--offline",
                "--bin",
                NAME,
                "--example",
                "host_base",
                "--example",
                "host_rust",
                *args,
            ],
            check=True,
        )
        base = Path("target/release")
        exe = base / (NAME + EXE)
        binary = exe.read_bytes()
        for private in (str(Path.home()), str(Path.cwd())):
            if private.encode() in binary or private.encode("utf-16-le") in binary:
                raise RuntimeError("Unmapped runner path in CLI")
        smoke(exe, version, sqlite)
        hosts = [base / "examples" / (n + EXE) for n in ("host_base", "host_rust")]
        assert [output(h) for h in hosts] == ["0 0", "5 4"]
        sizes = [h.stat().st_size for h in hosts]
        build = dict(
            **info,
            sqlite=sqlite,
            profile=label,
            settings=profile,
            syn_defaults=defaults,
            cli_sha256=sha(binary),
        )
        archive = package(binary, build, notices(True) if sqlite else licenses)
        row = dict(
            **build,
            cli_bytes=len(binary),
            archive_bytes=len(archive),
            host_base=sizes[0],
            host_rust=sizes[1],
            linked_delta=sizes[1] - sizes[0],
            sha256=sha(archive),
        )
        print(json.dumps(row), flush=True)
        if sqlite:
            comparison = row
            continue
        rows.append(row)
        if best is None or len(archive) < len(best):
            best = archive
    winner = min(rows, key=lambda x: x["archive_bytes"])
    file = f"{NAME}-v{version}-{target}.tar.xz"
    (out / file).write_bytes(best)
    with tempfile.TemporaryDirectory() as tmp:
        with tarfile.open(out / file) as tar:
            tar.extractall(tmp, filter="data")
        exe = Path(tmp) / (NAME + EXE)
        assert sha(exe.read_bytes()) == winner["cli_sha256"]
        smoke(exe, version)
    report = dict(
        **info,
        asset=file,
        winner=winner,
        profiles=rows,
        sqlite_comparison=comparison,
        under_goal=len(best) < 1_000_000,
    )
    (out / (target + ".json")).write_text(json.dumps(report, indent=2), encoding="utf8")
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf8") as stream:
        print(
            f"### {target} · {commit}\n\nProfile | CLI | .tar.xz | Core | Hosted | Delta\n---|---:|---:|---:|---:|---:",
            file=stream,
        )
        for r in rows:
            print(
                " | ".join(
                    str(r[k])
                    for k in [
                        "profile",
                        "cli_bytes",
                        "archive_bytes",
                        "host_base",
                        "host_rust",
                        "linked_delta",
                    ]
                ),
                file=stream,
            )


if __name__ == "__main__":
    main()
