#!/usr/bin/env bash
# Analyse the BKTheta firmware blob with Ghidra headless.
#
# Prereqs:
#   - Ghidra (set GHIDRA_HOME to override the default below)
#   - a JDK (Java scripts are compiled at run time; `.py` is routed to PyGhidra
#     in Ghidra 12, which is why the report script is Java)
#
# Usage: ./gen_firmware_report.sh [path-to-blob]
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
GHIDRA_HOME="${GHIDRA_HOME:-$HOME/Documents/ghidra_12.1.3_PUBLIC}"
VENDOR="$ROOT/vendor"

BLOB="${1:-$VENDOR/firmware/Haltech-BK_Theta-1.13.0.blob}"
if [[ ! -f "$BLOB" ]]; then
    echo "firmware blob not found: $BLOB" >&2
    echo "Extract it first, see the 'Regenerating' section of README.md" >&2
    exit 1
fi

PROJ="$VENDOR/ghidra"
REPORT="$PROJ/firmware_report.txt"
mkdir -p "$PROJ"

echo "== structural scan"
python3 "$HERE/analyze_blob.py" "$BLOB" > "$PROJ/structure.txt"
python3 "$HERE/image_layout.py" "$BLOB" > "$PROJ/layout.txt"
python3 "$HERE/find_constants.py" "$BLOB" 32 > "$PROJ/constants.txt"

echo "== ghidra import + analysis (base 0, PowerPC big-endian)"
"$GHIDRA_HOME/support/analyzeHeadless" "$PROJ" BKThetaFirmware \
    -import "$BLOB" \
    -processor "PowerPC:BE:32:default" \
    -loader BinaryLoader -loader-baseAddr 0x0 \
    -analysisTimeoutPerFile 1800 \
    -scriptPath "$HERE" \
    -postScript DumpFirmware.java "$REPORT" \
        0x5F4B4 0x5E428 0x1100 0x1000 0x40000 0x10000

echo
echo "wrote:"
echo "  $REPORT"
echo "  $PROJ/structure.txt  $PROJ/layout.txt  $PROJ/constants.txt"
