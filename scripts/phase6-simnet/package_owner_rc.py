#!/usr/bin/env python3
"""Wrap a private Simnet MVP package into the owner-operable developer test package.

TEST ONLY, private distribution. Adds the no-Python PowerShell operator (kascade.ps1 / kascade.cmd),
owner documentation and test-only warnings to an MVP package built by package_mvp.py (or an
equivalent directory), renames the engineering guide to README-MVP.md, extends BUILD-PROVENANCE.txt,
recomputes SHA256SUMS and writes a deterministic .zip plus its .sha256.

Usage: python3 package_owner_rc.py BASE OUTPUT.zip RC_LABEL [BUILD_NOTE]
       BASE is an MVP .zip, .tar.gz or extracted kascade-private-simnet-mvp directory.
"""

import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

HERE = Path(__file__).resolve().parent
SOURCE = HERE.parents[1]
OWNER = HERE / "owner-rc"
NAME = "kascade-simnet-devtest"
REQUIRED = ("bin/kaspad.exe", "bin/kascade-miner.exe", "bin/kcade-simnet-testwallet.exe", "native-pow.json",
            "EFFECTIVE-PROFILE.json", "BUILD-PROVENANCE.txt", "README.md", "lab.py", "mvp_acceptance.py")
OVERLAY = ("kascade.ps1", "kascade.cmd", "START-HERE.txt", "docs/INSTALL.md", "docs/MINING-AND-WALLET.md",
           "docs/RPC-TROUBLESHOOTING.md", "docs/KNOWN-LIMITATIONS.md")


def sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def git(*args):
    return subprocess.check_output(("git", *args), cwd=SOURCE, text=True).strip()


def extract(base, work):
    base = Path(base).resolve()
    if base.is_dir():
        return base
    out = Path(work) / "base"
    if base.name.endswith(".zip"):
        with zipfile.ZipFile(base) as archive:
            archive.extractall(out)
    else:
        with tarfile.open(base) as archive:
            archive.extractall(out, filter="data")
    roots = [p for p in out.iterdir() if p.is_dir()]
    if len(roots) != 1:
        sys.exit("base archive must contain exactly one top-level directory")
    return roots[0]


def main():
    if len(sys.argv) not in (4, 5):
        sys.exit(__doc__)
    base_arg, output, label = sys.argv[1], Path(sys.argv[2]).resolve(), sys.argv[3]
    note = sys.argv[4] if len(sys.argv) == 5 else ""
    if not output.name.endswith(".zip"):
        sys.exit("output must be a .zip (Windows package)")
    if git("status", "--porcelain", "--untracked-files=no", "--", str(HERE.relative_to(SOURCE))):
        sys.exit("refusing to package modified owner scripts; commit first so provenance is exact")

    with tempfile.TemporaryDirectory() as work:
        base = extract(base_arg, work)
        missing = [f for f in REQUIRED if not (base / f).is_file()]
        if missing:
            sys.exit(f"base is not a Windows MVP package, missing: {missing}")
        base_sums = (base / "SHA256SUMS").read_text().splitlines()
        for line in base_sums:
            digest, name = line.split("  ", 1)
            if sha256(base / name) != digest:
                sys.exit(f"base package digest mismatch: {name}")
        effective = json.loads((base / "EFFECTIVE-PROFILE.json").read_text())
        if effective.get("target_time_per_block_ms") != 200 or effective.get("skip_proof_of_work") is not False \
                or effective.get("network_id") != "simnet" or effective.get("address_prefix") != "kcadesim":
            sys.exit(f"base package does not carry the native 5 BPS kcadesim Simnet profile: {effective}")

        pack = Path(work) / NAME
        shutil.copytree(base, pack)
        (pack / "SHA256SUMS").unlink()
        (pack / "README.md").rename(pack / "README-MVP.md")
        for rel in OVERLAY:
            (pack / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(OWNER / rel, pack / rel)
        provenance = (pack / "BUILD-PROVENANCE.txt").read_text().rstrip("\n").splitlines()
        provenance = [f"base_{line}" if line.startswith("package=") else line for line in provenance]
        provenance += [
            f"package={NAME}",
            f"release_candidate={label}",
            "distribution=PRIVATE developer test only; not a public release",
            f"owner_scripts_commit={git('rev-parse', 'HEAD')}",
            f"owner_scripts_tree={git('rev-parse', 'HEAD:' + OWNER.relative_to(SOURCE).as_posix())}",
        ]
        if note:
            provenance.append(f"build_note={note}")
        (pack / "BUILD-PROVENANCE.txt").write_text("\n".join(provenance) + "\n", newline="\n")

        files = sorted(p for p in pack.rglob("*") if p.is_file())
        sums = "".join(f"{sha256(p)}  {p.relative_to(pack).as_posix()}\n" for p in files)
        (pack / "SHA256SUMS").write_text(sums, newline="\n")
        files = sorted(p for p in pack.rglob("*") if p.is_file())

        output.parent.mkdir(parents=True, exist_ok=True)
        with zipfile.ZipFile(output, "w", zipfile.ZIP_DEFLATED) as archive:
            for path in files:
                info = zipfile.ZipInfo(f"{NAME}/{path.relative_to(pack).as_posix()}", date_time=(2026, 1, 1, 0, 0, 0))
                info.external_attr = (0o755 if path.parent.name == "bin" else 0o644) << 16
                info.compress_type = zipfile.ZIP_DEFLATED
                archive.writestr(info, path.read_bytes())
        digest = sha256(output)
        Path(f"{output}.sha256").write_text(f"{digest}  {output.name}\n", newline="\n")
        print(json.dumps({"archive": str(output), "sha256": digest, "files": len(files)}, indent=2))


if __name__ == "__main__":
    main()
