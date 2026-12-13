#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 2 && ( $# != 3 || ${3:-} != --five-bps ) ]]; then
    echo "Usage: bash scripts/phase6-simnet/package.sh BUILD_DIRECTORY OUTPUT.tar.gz [--five-bps]" >&2
    exit 2
fi

source_root=$(git -C "$(dirname "$0")" rev-parse --show-toplevel)
build=$(realpath "$1")
output=$(realpath -m "$2")
cd "$source_root"
git diff --quiet HEAD --
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
pack="$work/kascade-simnet"
mkdir -p "$pack/bin"
install -m 755 "$build/kaspad" "$build/kascade-miner" "$pack/bin/"
install -m 644 LICENSE NOTICE scripts/phase6-simnet/lab.py docs/development/PHASE6_SIMNET_OPERATOR_PACKAGE.md "$pack/"
if [[ ${3:-} == --five-bps ]]; then
    cargo run --locked --release --quiet -p kaspa-consensus-core --example phase6_native_five_bps_profile > "$pack/native-pow.json"
    chmod 644 "$pack/native-pow.json"
    python3 "$pack/lab.py" profile --data "$work/profile-check" | python3 -c '
import json
import sys

if json.load(sys.stdin).get("target_time_per_block_ms") != 200:
    sys.exit("native 5 BPS package did not report a 200 ms target")
'
else
    install -m 644 scripts/phase6-simnet/native-pow.json "$pack/"
fi
{
    echo "source_commit=$(git rev-parse HEAD)"
    echo "cargo_lock_sha256=$(sha256sum Cargo.lock | cut -d ' ' -f 1)"
    rustc --version --verbose
    cargo --version
    protoc --version
} > "$pack/BUILD-PROVENANCE.txt"
(
    cd "$pack"
    sha256sum bin/kaspad bin/kascade-miner LICENSE NOTICE native-pow.json lab.py PHASE6_SIMNET_OPERATOR_PACKAGE.md BUILD-PROVENANCE.txt > SHA256SUMS
)
epoch=$(git show -s --format=%ct HEAD)
tar --sort=name --mtime="@$epoch" --owner=0 --group=0 --numeric-owner -C "$work" -cf - kascade-simnet | gzip -n > "$work/package.tar.gz"
mkdir -p "$(dirname "$output")"
install -m 644 "$work/package.tar.gz" "$output"
(
    cd "$(dirname "$output")"
    sha256sum "$(basename "$output")" > "$(basename "$output").sha256"
)
