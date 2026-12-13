#!/usr/bin/env python3
"""Genesis integrity guard for KASCADE Simnet (Duet remediation, 2026-12-13).

Fails closed if any tracked file or operational configuration could select, pin or
reintroduce the rejected Claude Duet genesis, or if the approved #184 genesis
`kcade-simnet-v1` is not the one selected by the `kascade-simnet-genesis` feature.

Checks
  1. consensus/core/src/config/genesis.rs: every GenesisBlock hash is parsed from its
     byte array; KASCADE_SIMNET_GENESIS must equal the approved hash and no definition
     may equal the rejected hash.
  2. consensus/core/src/config/params.rs: SELECTED_SIMNET_GENESIS may only be the
     inherited SIMNET_GENESIS (feature off) or KASCADE_SIMNET_GENESIS (feature on).
  3. Operational pins (package script, owner launcher, workflow FEATURES) must name the
     approved hash and the `kascade-simnet-genesis` feature.
  4. Every tracked file is scanned, as text and as raw bytes, for the rejected genesis in
     every encoding we know of: hex (both byte orders, any case), byte arrays in hex or
     decimal, raw 32 bytes (both orders), base64 / base64url (padded or not), the 16-hex
     P2P tag prefix, the rejected merkle root, and the Duet feature and constant names.
     Only the negative-fixture directories and this guard itself are exempt.

Usage
  python3 scripts/genesis-guard/check_genesis_integrity.py [--root DIR]
  python3 scripts/genesis-guard/check_genesis_integrity.py --self-test

Exit status 0 means no finding; 1 means at least one finding; 2 means a usage error.
A simple text search is not enough on its own, which is why the checks above parse the
byte arrays and recompute alternate encodings. The Rust test
consensus/core/tests/genesis_integrity.rs recomputes the hashes from the full header.
"""
from __future__ import annotations

import argparse
import base64
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

APPROVED_HEX = "03d59853a822dfc64309e0a46a569936a972dc366ff38c57d3f5aa97515b9091"
# Rejected Claude Duet genesis (branch duet/kcade-experimental-genesis-20261211 remains remote; quarantine pending owner-approved cleanup).
REJECTED_HEX = "fe32186657bf3947de86e8f65e87f256122f86f01cd4870c354c3c824f8e4dfc"
REJECTED_MERKLE_HEX = "5f8370d42edb2f6a27cfcfe4960edb6efd331f6d1a18177b89186d6cf9cad344"
REJECTED_NAMES = ("kascade-experimental-genesis", "KCADE_SIMNET_EXPERIMENTAL_GENESIS", "kcade-simnet experimental genesis")

EXEMPT_PREFIXES = (
    "scripts/genesis-guard/",
    "consensus/core/tests/fixtures/negative-genesis/",
)
# This test deliberately embeds the rejected hash to prove it is refused.
# Exempt its exact path only; similarly named files must still be scanned.
EXEMPT_FILES = {"consensus/core/tests/genesis_integrity.rs"}

PACKAGING_PREFIXES = (".github/workflows/", "scripts/phase6-simnet/")

GENESIS_RS = "consensus/core/src/config/genesis.rs"
PARAMS_RS = "consensus/core/src/config/params.rs"
SIMNET_FEATURE = "kascade-simnet-genesis"


def _encodings(hex_value: str) -> dict[str, list[str]]:
    raw = bytes.fromhex(hex_value)
    rev = raw[::-1]
    text: list[str] = []
    for b in (raw, rev):
        text.append(b.hex())
        text.append(base64.b64encode(b).decode().rstrip("="))
        text.append(base64.urlsafe_b64encode(b).decode().rstrip("="))
    return {"text": text, "bytes": [raw, rev]}


REJECTED = _encodings(REJECTED_HEX)
REJECTED_MERKLE = _encodings(REJECTED_MERKLE_HEX)
TAG_PREFIX = REJECTED_HEX[:16]

_HEX_ARRAY = re.compile(r"(?:0x[0-9a-fA-F]{1,2}\s*,?\s*(?://[^\n]*\n\s*)?){32,}")
_DEC_ARRAY = re.compile(r"(?:\b\d{1,3}\b\s*,\s*){31,}\b\d{1,3}\b")


def _byte_arrays(text: str) -> list[bytes]:
    found = []
    for m in _HEX_ARRAY.finditer(text):
        found.append(bytes(int(x, 16) for x in re.findall(r"0x([0-9a-fA-F]{1,2})", m.group(0))))
    for m in _DEC_ARRAY.finditer(text):
        vals = [int(x) for x in re.findall(r"\d+", m.group(0))]
        if all(v < 256 for v in vals):
            found.append(bytes(vals))
    return found


def scan_content(path: str, data: bytes) -> list[str]:
    findings = []
    for label, enc in (("rejected genesis", REJECTED), ("rejected merkle root", REJECTED_MERKLE)):
        for b in enc["bytes"]:
            if b in data:
                findings.append(f"{path}: raw 32-byte {label}")
    text = data.decode("utf-8", errors="ignore")
    squashed = re.sub(r"[\s_:\-]", "", text).lower()
    for label, enc in (("rejected genesis", REJECTED), ("rejected merkle root", REJECTED_MERKLE)):
        for t in enc["text"]:
            hay = squashed if all(c in "0123456789abcdef" for c in t) else text
            if t in hay:
                findings.append(f"{path}: {label} encoded as {t[:12]}...")
        for arr in _byte_arrays(text):
            for b in enc["bytes"]:
                if b in arr:
                    findings.append(f"{path}: {label} as a byte array")
    if TAG_PREFIX in squashed and not any(f.startswith(f"{path}: rejected genesis") for f in findings):
        findings.append(f"{path}: rejected genesis P2P tag prefix {TAG_PREFIX}")
    for name in REJECTED_NAMES:
        if name.lower() in text.lower():
            findings.append(f"{path}: rejected Duet genesis name '{name}'")
    return sorted(set(findings))


def tracked_files(root: Path) -> list[str]:
    try:
        out = subprocess.run(["git", "-C", str(root), "ls-files", "-z"], check=True, capture_output=True).stdout
        return [p for p in out.decode().split("\0") if p]
    except (subprocess.CalledProcessError, FileNotFoundError):
        return [str(p.relative_to(root)) for p in root.rglob("*") if p.is_file() and ".git" not in p.parts]


def parse_genesis_blocks(src: str) -> dict[str, str]:
    blocks = {}
    for m in re.finditer(r"pub const (\w+): GenesisBlock = GenesisBlock \{\s*hash: Hash::from_bytes\(\[(.*?)\]\)", src, re.S):
        vals = re.findall(r"0x([0-9a-fA-F]{1,2})", m.group(2))
        blocks[m.group(1)] = bytes(int(v, 16) for v in vals).hex()
    return blocks


def check_definitions(root: Path) -> list[str]:
    findings = []
    gpath, ppath = root / GENESIS_RS, root / PARAMS_RS
    if not gpath.exists() or not ppath.exists():
        return [f"missing {GENESIS_RS} or {PARAMS_RS}: cannot verify genesis selection"]
    blocks = parse_genesis_blocks(gpath.read_text())
    if blocks.get("KASCADE_SIMNET_GENESIS") != APPROVED_HEX:
        findings.append(f"{GENESIS_RS}: KASCADE_SIMNET_GENESIS is {blocks.get('KASCADE_SIMNET_GENESIS')}, expected {APPROVED_HEX}")
    for name, h in blocks.items():
        if h == REJECTED_HEX:
            findings.append(f"{GENESIS_RS}: {name} defines the rejected Duet genesis")
    params = ppath.read_text()
    selections = re.findall(r"#\[cfg\(([^\]]*)\)\]\s*pub const SELECTED_SIMNET_GENESIS: GenesisBlock = (\w+);", params)
    allowed = {
        f'not(feature = "{SIMNET_FEATURE}")': "SIMNET_GENESIS",
        f'feature = "{SIMNET_FEATURE}"': "KASCADE_SIMNET_GENESIS",
    }
    if {c.strip(): v for c, v in selections} != allowed:
        findings.append(f"{PARAMS_RS}: SELECTED_SIMNET_GENESIS selections {selections} differ from the approved pair {sorted(allowed.items())}")
    if not re.search(r"genesis:\s*SELECTED_SIMNET_GENESIS", params):
        findings.append(f"{PARAMS_RS}: SIMNET_PARAMS.genesis does not use SELECTED_SIMNET_GENESIS")
    if len(re.findall(r"pub const SELECTED_SIMNET_GENESIS", params)) != 2:
        findings.append(f"{PARAMS_RS}: expected exactly two SELECTED_SIMNET_GENESIS definitions")
    return findings


OPERATIONAL_PINS = (
    ("scripts/phase6-simnet/package_mvp.py", r'KASCADE_SIMNET_GENESIS\s*=\s*"([0-9a-fA-F]{64})"'),
    ("scripts/phase6-simnet/owner-rc/kascade.ps1", r'configured_genesis_hash\s*=\s*"([0-9a-fA-F]{64})"'),
)


def check_operational(root: Path, files: list[str]) -> list[str]:
    findings = []
    for rel, pattern in OPERATIONAL_PINS:
        p = root / rel
        if not p.exists():
            continue
        pins = re.findall(pattern, p.read_text(errors="ignore"))
        if not pins:
            findings.append(f"{rel}: no genesis pin found")
        for pin in pins:
            if pin.lower() != APPROVED_HEX:
                findings.append(f"{rel}: pins genesis {pin}, expected {APPROVED_HEX}")
    for rel in files:
        # Packaging paths only. Identity test harnesses (e.g. scripts/identity/) deliberately build the
        # kcade-simnet identity on the inherited genesis to test name-based separation; they ship nothing.
        if not rel.startswith(PACKAGING_PREFIXES):
            continue
        text = (root / rel).read_text(errors="ignore")
        for m in re.finditer(r"(?:FEATURES\s*[:=]\s*|--features[ =])[\"']?([\w\-/,]+)", text):
            feats = m.group(1).split(",")
            if any(f.endswith("kascade-network-identity") for f in feats) and not any(f.endswith(SIMNET_FEATURE) for f in feats):
                findings.append(f"{rel}: builds the kcade-simnet network identity without {SIMNET_FEATURE} (would run the inherited genesis)")
    return findings


def run(root: Path) -> list[str]:
    files = tracked_files(root)
    findings = check_definitions(root) + check_operational(root, files)
    for rel in files:
        if rel in EXEMPT_FILES or rel.startswith(EXEMPT_PREFIXES):
            continue
        p = root / rel
        if not p.is_file() or p.stat().st_size > 50_000_000:
            continue
        findings += scan_content(rel, p.read_bytes())
    return findings


def self_test(root: Path) -> int:
    """Copies the guarded files into a scratch tree, injects each known bad case and checks it is caught."""
    needed = [GENESIS_RS, PARAMS_RS] + [rel for rel, _ in OPERATIONAL_PINS]
    raw = bytes.fromhex(REJECTED_HEX)
    cases = {
        "clean tree": None,
        "hex": ("docs/x.md", f"genesis {REJECTED_HEX}"),
        "upper-case hex": ("docs/x.md", REJECTED_HEX.upper()),
        "reversed hex": ("docs/x.json", raw[::-1].hex()),
        "base64": ("docs/x.txt", base64.b64encode(raw).decode()),
        "base64url": ("docs/x.txt", base64.urlsafe_b64encode(raw).decode().rstrip("=")),
        "rust byte array": ("src/x.rs", ", ".join(f"0x{b:02x}" for b in raw)),
        "decimal byte array": ("src/x.ts", "[" + ", ".join(str(b) for b in raw) + "]"),
        "raw bytes": ("data/x.bin", b"\x00" * 7 + raw + b"\x01"),
        "p2p tag": ("docs/x.md", f"kcade-simnet/genesis-{REJECTED_HEX[:16]}"),
        "merkle root": ("docs/x.md", REJECTED_MERKLE_HEX),
        "feature name": ("kaspad/Cargo.toml", "kascade-experimental-genesis = []"),
        "package pin": ("scripts/phase6-simnet/package_mvp.py", f'KASCADE_SIMNET_GENESIS = "{REJECTED_HEX}"'),
        "launcher pin": ("scripts/phase6-simnet/owner-rc/kascade.ps1", f'configured_genesis_hash = "{"ab" * 32}"'),
        "identity without genesis feature": (".github/workflows/x.yaml", "  FEATURES: kaspad/kascade-network-identity"),
        "params selects other genesis": (PARAMS_RS, "SWAP"),
        "genesis.rs approved hash edited": (GENESIS_RS, "EDIT"),
    }
    failures = 0
    for name, case in cases.items():
        with tempfile.TemporaryDirectory() as tmp:
            t = Path(tmp)
            for rel in needed:
                if (root / rel).exists():
                    (t / rel).parent.mkdir(parents=True, exist_ok=True)
                    shutil.copy2(root / rel, t / rel)
            if case:
                rel, content = case
                dest = t / rel
                dest.parent.mkdir(parents=True, exist_ok=True)
                if content == "SWAP":
                    dest.write_text(dest.read_text().replace("= KASCADE_SIMNET_GENESIS;", "= DEVNET_GENESIS;"))
                elif content == "EDIT":
                    dest.write_text(dest.read_text().replace("0x03, 0xd5, 0x98, 0x53", "0xfe, 0x32, 0x18, 0x66", 1))
                elif rel in (r for r, _ in OPERATIONAL_PINS):
                    text = dest.read_text()
                    text = re.sub(r'(KASCADE_SIMNET_GENESIS\s*=\s*"|configured_genesis_hash\s*=\s*")[0-9a-fA-F]{64}', lambda m: m.group(1) + content.split('"')[1], text)
                    dest.write_text(text)
                elif isinstance(content, bytes):
                    dest.write_bytes(content)
                else:
                    dest.write_text(content + "\n")
            findings = run(t)
            ok = (not findings) if case is None else bool(findings)
            failures += 0 if ok else 1
            print(f"{'PASS' if ok else 'FAIL'}  {name}: {len(findings)} finding(s)" + ("" if ok or case else f" {findings}"))
    print(f"self-test: {len(cases) - failures}/{len(cases)} passed")
    return 1 if failures else 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--root", default=Path(__file__).resolve().parents[2], type=Path)
    ap.add_argument("--self-test", action="store_true")
    args = ap.parse_args()
    root = args.root.resolve()
    if args.self_test:
        return self_test(root)
    findings = run(root)
    for f in findings:
        print(f"FINDING  {f}")
    print(f"genesis guard: {len(findings)} finding(s); approved {APPROVED_HEX}")
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
