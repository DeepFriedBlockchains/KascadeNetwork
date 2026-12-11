#!/usr/bin/env python3
"""Build the private KASCADE Simnet MVP operator package (Linux .tar.gz or Windows .zip).

TEST ONLY. The package bundles the node, the native miner, the disposable-key test wallet,
the generated native 5 BPS profile, the launcher, the acceptance driver, operator docs,
per-file SHA256SUMS and build provenance. Archive ordering, timestamps and ownership are
normalized, so identical inputs produce an identical archive.

Usage: python3 package_mvp.py BUILD_DIR OUTPUT_ARCHIVE
       (BUILD_DIR is a cargo release directory built with the kascade-address-identity feature)
"""

import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

SOURCE = Path(__file__).resolve().parents[2]
WINDOWS = os.name == "nt"
EXE = ".exe" if WINDOWS else ""
NAME = "kascade-private-simnet-mvp"
BINARIES = ("kaspad", "zkas-miner", "kcade-simnet-testwallet")
# Added only when present in BUILD_DIR. kcade-krn-demo must be built in its own cargo command
# (-p kaspa-consensus --features krn-demo --bin kcade-krn-demo) so the feature never reaches kaspad.
OPTIONAL_BINARIES = ("kcade-krn-demo",)
ASSETS = {
    "LICENSE": "LICENSE",
    "NOTICE": "NOTICE",
    "lab.py": "scripts/phase6-simnet/lab.py",
    "mvp_acceptance.py": "scripts/phase6-simnet/mvp_acceptance.py",
    "owner.py": "scripts/phase6-simnet/owner.py",
    "sustained_rate.py": "scripts/phase6-simnet/sustained_rate.py",
    "README.md": "docs/development/PHASE6_PRIVATE_SIMNET_MVP.md",
    "KRN_OPERATOR_GUIDE.md": "docs/development/KRN_OPERATOR_GUIDE_2026-12-11.md",
}


def run(*command, **kwargs):
    return subprocess.check_output(command, cwd=SOURCE, text=True, **kwargs)


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    build = Path(sys.argv[1]).resolve()
    output = Path(sys.argv[2]).resolve()
    if run("git", "status", "--porcelain", "--untracked-files=no").strip():
        sys.exit("refusing to package from a modified checkout; commit first so provenance is exact")

    with tempfile.TemporaryDirectory() as work:
        pack = Path(work) / NAME
        (pack / "bin").mkdir(parents=True)
        for binary in BINARIES:
            shutil.copy2(build / f"{binary}{EXE}", pack / "bin" / f"{binary}{EXE}")
        for binary in OPTIONAL_BINARIES:
            if (build / f"{binary}{EXE}").is_file():
                shutil.copy2(build / f"{binary}{EXE}", pack / "bin" / f"{binary}{EXE}")
        for target, source in ASSETS.items():
            shutil.copy2(SOURCE / source, pack / target)
        # One-click owner console wrappers (CRLF batch files); harmless on Linux.
        for script in sorted((SOURCE / "scripts/phase6-simnet/windows").glob("*.cmd")):
            shutil.copy2(script, pack / script.name)
        profile = run("cargo", "run", "--locked", "--release", "--quiet", "-p", "kaspa-consensus-core",
                      "--example", "phase6_native_five_bps_profile")
        (pack / "native-pow.json").write_text(profile, newline="\n")

        inspected = json.loads(subprocess.check_output(
            [sys.executable, str(pack / "lab.py"), "profile", "--data", str(Path(work) / "profile-check"), "--utxoindex"],
            text=True))
        if inspected.get("target_time_per_block_ms") != 200 or inspected.get("skip_proof_of_work") is not False:
            sys.exit(f"packaged daemon does not report the native 200 ms profile: {inspected}")
        key = json.loads(subprocess.check_output(
            [str(pack / "bin" / f"kcade-simnet-testwallet{EXE}"), "keygen", "--out", str(Path(work) / "probe.json")], text=True))
        if not key["address"].startswith("kcadesim:"):
            sys.exit(f"test wallet was not built with the KASCADE address identity: {key['address']}")
        effective = dict(inspected)
        effective["coinbase_maturity_daa"] = json.loads(profile)["blockrate"]["coinbase_maturity"]
        effective["address_prefix"] = "kcadesim"
        (pack / "EFFECTIVE-PROFILE.json").write_text(json.dumps(effective, indent=2, sort_keys=True) + "\n", newline="\n")

        provenance = [
            f"package={NAME}",
            f"source_commit={run('git', 'rev-parse', 'HEAD').strip()}",
            f"cargo_lock_sha256={sha256(SOURCE / 'Cargo.lock')}",
            "cargo_features=kaspa-addresses/kascade-address-identity",
            *(f"{b}_cargo_features=kaspa-consensus/krn-demo (separate cargo command; not in kaspad)"
              for b in OPTIONAL_BINARIES if (pack / "bin" / f"{b}{EXE}").is_file()),
            f"build_host={platform.system()} {platform.machine()}",
            run("rustc", "--version", "--verbose").strip(),
            run("cargo", "--version").strip(),
            run("protoc", "--version").strip(),
        ]
        (pack / "BUILD-PROVENANCE.txt").write_text("\n".join(provenance) + "\n", newline="\n")

        files = sorted(p for p in pack.rglob("*") if p.is_file())
        sums = "".join(f"{sha256(p)}  {p.relative_to(pack).as_posix()}\n" for p in files)
        (pack / "SHA256SUMS").write_text(sums, newline="\n")
        files = sorted(p for p in pack.rglob("*") if p.is_file())

        epoch = int(run("git", "show", "-s", "--format=%ct", "HEAD").strip())
        output.parent.mkdir(parents=True, exist_ok=True)
        if output.name.endswith(".zip"):
            with zipfile.ZipFile(output, "w", zipfile.ZIP_DEFLATED) as archive:
                for path in files:
                    info = zipfile.ZipInfo(f"{NAME}/{path.relative_to(pack).as_posix()}", date_time=(2026, 1, 1, 0, 0, 0))
                    info.external_attr = (0o755 if path.parent.name == "bin" else 0o644) << 16
                    info.compress_type = zipfile.ZIP_DEFLATED
                    archive.writestr(info, path.read_bytes())
        elif output.name.endswith(".tar.gz"):
            raw = io.BytesIO()
            with tarfile.open(fileobj=raw, mode="w", format=tarfile.PAX_FORMAT) as archive:
                for path in files:
                    info = tarfile.TarInfo(f"{NAME}/{path.relative_to(pack).as_posix()}")
                    info.size = path.stat().st_size
                    info.mtime = epoch
                    info.mode = 0o755 if path.parent.name == "bin" else 0o644
                    info.uid = info.gid = 0
                    info.uname = info.gname = ""
                    archive.addfile(info, io.BytesIO(path.read_bytes()))
            with open(output, "wb") as handle, gzip.GzipFile(fileobj=handle, mode="wb", mtime=0, filename="") as gz:
                gz.write(raw.getvalue())
        else:
            sys.exit("output must end with .tar.gz or .zip")
        digest = sha256(output)
        Path(f"{output}.sha256").write_text(f"{digest}  {output.name}\n", newline="\n")
        print(json.dumps({"archive": str(output), "sha256": digest, "effective_profile": effective}, indent=2))


if __name__ == "__main__":
    main()
