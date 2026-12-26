#!/bin/bash
# Finds, for each costly compute program, the way of translating it that this Mac's GPU runs fastest
# (docs/shader-tuning.md). Plays twice, both times with the log and the switches of tools/macos/play-logged.sh:
# first to see which programs cost the most, then with each of them made several ways that take turns by the frame.
#   RAYS=1 WINMAC_GAME_EXE='Z:\path\to\title.exe' tools/macos/tune-shaders.sh <tag> [WINMAC_X=value ...]
# In each run: load a save, stay in one place until the counter's Pipelines row shows nothing pending and as long
# after as the script says, then quit the title.
# The outcome is <tag>-forms.txt in the checkout's git-ignored bench-logs folder, for WINMAC_SHADER_FORMS.
# A step whose outcome is there already is left out: take another tag to start afresh, or delete <tag>-try.log to play
# the second run again.
#   TUNE_FORMS="SHADER_CLEAN_PASSES=31;DXIL_FAST_MATH=0" names the forms to try, at most five.
#   TUNE_TOP=60 tries fewer programs (120 unless set).
set -eu
tag="${1:?a name for the logs, e.g. city1}"; shift
REPO="$(cd "$(dirname "$0")/../.." && pwd)"
logs="$REPO/bench-logs"
mkdir -p "$logs"
# The logs are read by winmac.exe: a path as Wine names it.
z() { printf 'Z:%s' "$1" | tr '/' '\\'; }
tune() { WINMAC_GPU=metal WINMAC_SET= WINMAC_PREWARM=0 "$REPO/tools/macos/winmac.sh" tune-shaders "$@"; }
play() { "$REPO/tools/macos/play-logged.sh" "$@" WINMAC_METAL_GPU_TIMES=2 WINMAC_METAL_GPU_TIMES_ROWS=600 || true; }

if [ ! -f "$logs/$tag-trial.txt" ]; then
    if [ ! -f "$logs/$tag-times.log" ]; then
        echo "tune-shaders.sh: run 1 of 2. Stay in one place until the Pipelines row shows nothing pending and two minutes more, then quit."
        play "$tag-times" "$@"
    fi
    forms=()
    IFS=';' read -r -a named <<< "${TUNE_FORMS:-}" || true
    for form in ${named[@]+"${named[@]}"}; do forms+=(--form "$form"); done
    tune plan "$(z "$logs/$tag-times.log")" --top "${TUNE_TOP:-120}" ${forms[@]+"${forms[@]}"} --out "$(z "$logs/$tag-trial.txt")"
fi
if [ ! -f "$logs/$tag-try.log" ]; then
    echo "tune-shaders.sh: run 2 of 2. Stay in one place until the Pipelines row shows nothing pending and five minutes more, then quit."
    play "$tag-try" "$@" WINMAC_SHADER_TRIAL="$logs/$tag-trial.txt"
fi
before=
for kv in "$@"; do case "$kv" in WINMAC_SHADER_FORMS=*) before="${kv#*=}" ;; esac; done
before="${before:-${WINMAC_SHADER_FORMS:-}}"
case "$before" in /*) before="$(z "$before")" ;; esac
# Written under another name first: the table before may be this very file.
set -o pipefail
tune decide "$(z "$logs/$tag-try.log")" ${before:+--table "$before"} --out "$(z "$logs/$tag-forms.new")" | tee "$logs/$tag-forms.log"
mv -f "$logs/$tag-forms.new" "$logs/$tag-forms.txt"
echo "To play with it: WINMAC_SHADER_FORMS=$logs/$tag-forms.txt"
