#!/bin/bash
# The graphics crate's own tests on Windows, from the top of a WinMac checkout. Ends with 1 only for a failure that plain
# main doesn't have there (windows-known.txt, beside this script). A new failure gets one more try, alone, because some
# tests measure time on a busy machine. If it passes then, it is named as shaky and doesn't count.
set -u
here=$(cd "$(dirname "$0")" && pwd); log=${RUNNER_TEMP:-/tmp}/gpu-tests.log
run() { ${GPU_TESTS:-cargo test -p winmac-gpu --lib --locked --no-fail-fast --} "$@" 2>&1 | tr -d '\r'; }
run > "$log"
if ! grep -q '^test result' "$log"; then grep -A 12 '^error' "$log" | head -80; echo "::error::the graphics tests didn't build or didn't end"; exit 1; fi
new=0; known=0
for t in $(sed -n 's/^test \(.*\) \.\.\. FAILED$/\1/p' "$log" | sort -u); do
    if grep -qxF -- "$t" "$here/windows-known.txt"; then known=$((known + 1)); continue; fi
    if run --exact "$t" | grep -q '^test result: ok. 1 passed'; then echo "::warning::$t failed once and passes alone: shaky"; continue; fi
    new=$((new + 1)); echo "::error::$t fails, and not on main"
    sed -n "/^---- $t stdout/,/^$/p" "$log" | head -30
done
grep '^test result' "$log"
line="$known fail as on main (no graphics chip there), $new new failures"
echo "$line"; [ -n "${GITHUB_STEP_SUMMARY:-}" ] && echo "**$line**" >> "$GITHUB_STEP_SUMMARY"
[ $new = 0 ]
