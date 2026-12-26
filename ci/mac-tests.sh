#!/bin/bash
# Runs every script test in tools/macos/tests, from the top of a WinMac checkout, and ends with 1 only for a NEW failure:
# one that known.txt (beside this script) doesn't explain, or a test of main that is gone.
# Usage: mac-tests.sh [test ...]      TEST_SECONDS=180 for each test, unless set.
set -u
here=$(cd "$(dirname "$0")" && pwd)
logs=$(mktemp -d "${RUNNER_TEMP:-/tmp}/mac-tests.XXXXXX")
passed=0; skipped=0; cannot=0; new=0; notes=""
note() { notes="$notes$1
"; }
trim() { sed 's/^ *//;s/ *$//'; }
field() { awk -F ' [|] ' -v t="$1" -v f="$2" '$1 == t { print $f; exit }' "$here/known.txt" | trim; }

if [ $# -gt 0 ]; then names="$*"; else
    names=$(for t in tools/macos/tests/*.sh; do basename "$t" .sh; done)
    while read -r n; do
        [ -f "tools/macos/tests/$n.sh" ] && continue
        new=$((new + 1)); echo "::error::$n: main has this test, this branch doesn't"; note "- **NEW** $n: the test is gone"
    done < "$here/main-tests.txt"
fi

for n in $names; do
    t=tools/macos/tests/$n.sh; log=$logs/$n.log; text=$(field "$n" 2); why=$(field "$n" 3)
    if [ "$text" = skip ]; then echo "SKIP   $n ($why)"; skipped=$((skipped + 1)); continue; fi
    # With the shell its first line names: three tests are zsh and fail in any other.
    case $(head -n 1 "$t") in *zsh*) shell=zsh ;; *bash*) shell=bash ;; *) shell=sh ;; esac
    from=$(date +%s)
    perl -e 'alarm shift; exec @ARGV or exit 127' "${TEST_SECONDS:-180}" "$shell" "$t" > "$log" 2>&1 < /dev/null; code=$?
    took=$(($(date +%s) - from))s
    if [ $code = 0 ]; then
        if grep -qE '^SKIP(PED)?([: ]|$)' "$log"; then
            echo "SKIP   $n $took ($(grep -m 1 -E '^SKIP' "$log"))"; skipped=$((skipped + 1))
        else
            echo "PASS   $n $took"; passed=$((passed + 1))
            [ -n "$text" ] && { echo "::notice::$n passes here now, take it off known.txt"; note "- $n passes here now, it can come off the list"; }
        fi
        continue
    fi
    # 142: stopped by the alarm. Never "known", whatever the log says.
    if [ -n "$text" ] && [ $code != 142 ] && grep -qE -- "$text" "$log"; then
        echo "CAN'T  $n $took ($why)"; cannot=$((cannot + 1))
    else
        echo "FAIL   $n $took (code $code$([ $code = 142 ] && echo ', too slow'))"; new=$((new + 1))
        echo "::error::$n failed (code $code), and not for a known reason"; note "- **NEW** $n failed (code $code)"
    fi
    echo "::group::$n"; tail -n 25 "$log"; echo "::endgroup::"
done

line="$passed pass, $skipped skipped, $cannot can't run on this Mac, $new new failures"
echo "$line"
[ -n "${GITHUB_STEP_SUMMARY:-}" ] && printf '**%s**\n\n%s\n' "$line" "$notes" >> "$GITHUB_STEP_SUMMARY"
[ $new = 0 ]
