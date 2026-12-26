#!/bin/sh
# tools/macos/tune-shaders.sh with stand-ins for the title and winmac.exe: which runs it starts with which switches, how
# paths reach Wine, that it goes on where it stopped, and that the launcher hands the GPU family and the files on.
set -eu
cd "$(dirname "$0")/../../.."
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
mkdir -p "$dir/tools/macos" "$dir/target/metal"
cp tools/macos/tune-shaders.sh tools/macos/play-main-mac.sh tools/macos/rays*.sh "$dir/tools/macos/"
cat > "$dir/tools/macos/play-logged.sh" <<'STUB'
#!/bin/bash
echo "play $*" >> "$CALLS"
echo log > "$(dirname "$0")/../../bench-logs/$1.log"
exit 3
STUB
cat > "$dir/tools/macos/winmac.sh" <<'STUB'
#!/bin/bash
if [ "$1" = run ]; then echo "${WINMAC_APPLE_FAMILY-unset} ${WINMAC_SHADER_FORMS-unset} ${WINMAC_SHADER_TRIAL-unset}"; exit; fi
echo "winmac $*" >> "$CALLS"
[ -z "${FAIL:-}" ] || { echo "nothing decided" >&2; exit 1; }
while [ $# -gt 1 ]; do [ "$1" != --out ] || out="$2"; shift; done
echo outcome > "$(printf '%s' "${out#Z:}" | tr '\\' '/')"
STUB
printf '#!/bin/sh\necho "$TEST_FAMILY"\n' > "$dir/target/metal/gpu-family"
chmod +x "$dir"/tools/macos/*.sh "$dir/target/metal/gpu-family"
export CALLS="$dir/calls"
w() { printf 'Z:%s' "$dir/bench-logs/$1" | tr '/' '\\'; }
expect() { printf '%s\n' "$@" > "$dir/want"; diff "$dir/want" "$CALLS"; : > "$CALLS"; }
times="WINMAC_METAL_GPU_TIMES=2 WINMAC_METAL_GPU_TIMES_ROWS=600"

bash "$dir/tools/macos/tune-shaders.sh" a RAYS=1 > "$dir/said"
expect "play a-times RAYS=1 $times" \
    "winmac tune-shaders plan $(w a-times.log) --top 120 --out $(w a-trial.txt)" \
    "play a-try RAYS=1 WINMAC_SHADER_TRIAL=$dir/bench-logs/a-trial.txt $times" \
    "winmac tune-shaders decide $(w a-try.log) --out $(w a-forms.new)"
grep -q "WINMAC_SHADER_FORMS=$dir/bench-logs/a-forms.txt" "$dir/said"

# The second run again only, on top of a table; and a plan of one's own.
rm "$dir/bench-logs/a-try.log"
WINMAC_SHADER_FORMS="$dir/bench-logs/old.txt" bash "$dir/tools/macos/tune-shaders.sh" a > /dev/null
expect "play a-try WINMAC_SHADER_TRIAL=$dir/bench-logs/a-trial.txt $times" \
    "winmac tune-shaders decide $(w a-try.log) --table $(w old.txt) --out $(w a-forms.new)"
rm "$dir/bench-logs/a-trial.txt"
TUNE_TOP=60 TUNE_FORMS="SHADER_OPT=0 FAST_MATH=0;DXIL_FAST_MATH=0" bash "$dir/tools/macos/tune-shaders.sh" a > /dev/null
expect "winmac tune-shaders plan $(w a-times.log) --top 60 --form SHADER_OPT=0 FAST_MATH=0 --form DXIL_FAST_MATH=0 --out $(w a-trial.txt)" \
    "winmac tune-shaders decide $(w a-try.log) --out $(w a-forms.new)"

# A run that decides nothing names no table to use and leaves the one before as it was.
echo before > "$dir/bench-logs/a-forms.txt"
if FAIL=1 bash "$dir/tools/macos/tune-shaders.sh" a > "$dir/said" 2>&1; then exit 1; fi
if grep -q "To play with it" "$dir/said"; then exit 1; fi
[ "$(cat "$dir/bench-logs/a-forms.txt")" = before ]

launch() { env -i PATH="$PATH" WINMAC_GPU=metal RAYS=0 "$@" sh "$dir/tools/macos/play-main-mac.sh" test.exe --console series-s 2> /dev/null; }
test "$(launch TEST_FAMILY=1009 WINMAC_SHADER_FORMS=/a/b.txt)" = '1009 Z:\a\b.txt unset'
test "$(launch TEST_FAMILY=1010 WINMAC_SHADER_TRIAL=/a/b.txt)" = '1010 unset Z:\a\b.txt'
echo "tune-shaders: ok"
