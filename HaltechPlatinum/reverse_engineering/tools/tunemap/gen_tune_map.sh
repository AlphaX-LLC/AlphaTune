#!/usr/bin/env bash
# Extract the Haltech Platinum (BKTheta) tune map from ECUManager.exe.
#
# Two stages:
#   1. PatchAssembly  - rewrites two methods in a *copy* of the vendor assembly
#                       that rely on .NET Framework CLR internals Mono lacks,
#                       so the settings tree can be constructed outside Windows.
#   2. DumpTuneMap    - loads the patched assembly, builds the settings tree and
#                       serialises every parameter to JSON.
#
# The patched assembly and the JSON are vendor-derived: they land in
# vendor/tunemap/ and are git-ignored. Nothing here is redistributed.
#
# Usage: ./gen_tune_map.sh [path-to-ECUManager.exe]
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
VENDOR="$ROOT/vendor/tunemap"

EXE="${1:-$ROOT/../ECU Manager 1.14/ECUManager.exe}"
if [[ ! -f "$EXE" ]]; then
    echo "ECUManager.exe not found at: $EXE" >&2
    echo "Pass the path explicitly: $0 '/path/to/ECU Manager 1.14/ECUManager.exe'" >&2
    exit 1
fi

CECIL="$(find /usr/lib/mono/gac/Mono.Cecil -name Mono.Cecil.dll 2>/dev/null | head -1)"
if [[ -z "$CECIL" ]]; then
    echo "Mono.Cecil not found (install mono-devel, or set CECIL=...)" >&2
    exit 1
fi

mkdir -p "$VENDOR"
cd "$HERE"

echo "== building tools"
mcs -r:"$CECIL" -out:"$VENDOR/PatchAssembly.exe" PatchAssembly.cs
mcs -out:"$VENDOR/DumpTuneMap.exe" DumpTuneMap.cs

echo "== patching a local copy of the vendor assembly"
# Cecil keeps the input file open while writing, so patch to a distinct path.
rm -f "$VENDOR/ECUManager.patched.exe"
mono "$VENDOR/PatchAssembly.exe" "$EXE" "$VENDOR/ECUManager.patched.exe"

echo "== extracting the tune map"
mono "$VENDOR/DumpTuneMap.exe" "$VENDOR/ECUManager.patched.exe" "$VENDOR/tune_map.json"

echo
echo "wrote $VENDOR/tune_map.json"
