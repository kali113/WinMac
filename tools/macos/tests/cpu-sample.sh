#!/bin/bash
# Regression test for tools/macos/cpu-sample.sh with stand-ins for ps, top, sample and the other Mac tools (runs anywhere).
set -eu
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
TMP="$(mktemp -d "${TMPDIR:-/tmp}/cpu-sample-test.XXXXXX")"
sleep 300 & game=$!
trap 'kill "$game" 2>/dev/null || true; rm -rf "$TMP"' EXIT
bin="$TMP/bin"; out="$TMP/out"; mkdir -p "$bin" "$out"
export GAME="$game" STATE="$TMP" HOME="/Users/petra example" REFUSE=0

stub() { cat > "$bin/$1"; chmod +x "$bin/$1"; }
stub uname <<'E'
#!/bin/sh
echo Darwin
E
stub hostname <<'E'
#!/bin/sh
echo Petras-MacBook
E
stub id <<'E'
#!/bin/sh
echo petra
E
for t in afplay open; do printf '#!/bin/sh\nexit 0\n' > "$bin/$t"; chmod +x "$bin/$t"; done
stub sw_vers <<'E'
#!/bin/sh
echo 26.2
E
stub sysctl <<'E'
#!/bin/sh
case "$2" in
    machdep.cpu.brand_string) echo "Apple M4" ;; hw.model) echo Mac16,1 ;; hw.memsize) echo 17179869184 ;;
    hw.perflevel0.physicalcpu) echo 4 ;; hw.perflevel1.physicalcpu) echo 6 ;;
esac
E
stub pmset <<'E'
#!/bin/sh
if [ "${2:-}" = ps ]; then
    echo "Now drawing from 'AC Power'"; echo " -InternalBattery-0 (id=SERIAL99)	100%; charged;"
else echo " lowpowermode         0"; fi
E
# A clock that gives 10.00 s between two looks.
stub perl <<'E'
#!/bin/sh
n=$(cat "$STATE/clock" 2>/dev/null || echo 0); echo $((n + 1)) > "$STATE/clock"; printf '%d.00' $((1000 + n * 10))
E
# Processor time grows after top has run.
stub ps <<'E'
#!/bin/sh
late=0; [ ! -e "$STATE/top-ran" ] || late=1
case "$*" in
    *-E*|*wwE*)
        echo "/x/wine /x/winmac.exe run WINMAC_GPU=metal WINMAC_FRAME_WAITS=1 WINMAC_DATA_DIR=Z:\\Users\\petra WINMAC_REVISION=1e07684 (main) WINMAC_API_TOKEN=abc WINMAC_PLAYER_NAME=petra WINEMSYNC=1 SECRET=hidden RAYS=0" ;;
    *-M*)
        echo "USER      PID   TT   %CPU STAT PRI     STIME     UTIME COMMAND"
        if [ $late = 0 ]; then
            echo "petra    $GAME s001  98.6 R    31T   0:07.00  12:45.00 /x/wine winmac.exe run --execute /Users/petra example/Game.exe"
            echo "         $GAME         0.0 S    31T   0:01.00   0:08.00 "
            echo "         $GAME         0.0 S    31T   0:00.20   0:00.06 "
        else
            echo "petra    $GAME s001  98.6 R    31T   0:08.00  12:53.00 /x/wine winmac.exe run --execute /Users/petra example/Game.exe"
            echo "         $GAME         0.0 S    31T   0:00.20   0:00.06 "
            echo "         $GAME         0.0 S    31T   0:00.10   0:01.90 "
        fi ;;
    *)
        [ $late = 0 ] && set -- 60:00.00 1:00.00 2:00.00 0:01.00 5:00.00 || set -- 60:11.00 1:00.50 2:01.00 0:03.00 5:02.00
        echo "    1  50:00.00 /bin/sh tools/macos/winmac.sh run winmac.exe"
        echo "  $GAME $1 /Users/petra example/WinMac/target/wine-cx/bin/wine /Users/petra example/WinMac/target/release/winmac.exe run --execute Z:\\Users\\petra example\\Game.exe"
        echo "  902 $2 /Users/petra example/WinMac/target/wine-cx/bin/wineserver"
        echo "  903 $3 C:\\windows\\system32\\winedevice.exe"
        echo "  904 $4 /Applications/Private Diary.app/Contents/MacOS/Diary /Users/petra example/secret.txt"
        echo "  905 1-02:03:04.00 /System/Library/PrivateFrameworks/SkyLight.framework/Resources/WindowServer -daemon" 
        echo "  906 $5 /System/Library/Frameworks/Metal.framework/XPCServices/MTLCompilerService.xpc/Contents/MacOS/MTLCompilerService" ;;
esac
E
stub top <<'E'
#!/bin/sh
touch "$STATE/top-ran"
echo "Processes: 500 total"; echo "PID   CSW   IDLEW SYSBSD SYSMACH #TH"
echo "$GAME 1000 10 100 200 150/9"; echo "902 500 5 50 60 1"
echo; echo "Processes: 500 total"; echo "PID   CSW   IDLEW SYSBSD SYSMACH #TH"
echo "$GAME 41000+ 110+ 5100+ 9200+ 151/8"; echo "902 80500+ 25+ 1050+ 2060+ 1"
E
stub sample <<'E'
#!/bin/sh
pid=$1; while [ "$1" != -file ]; do shift; done
if [ "$REFUSE" = 1 ]; then echo "sample cannot examine process $pid because you do not have appropriate privileges to examine it; try running with \`sudo\`." >&2; exit 1; fi
cat > "$2" <<R
Analysis of sampling wine (pid $pid) every 10 milliseconds
Process:         wine [$pid]
Path:            /Users/petra example/WinMac/target/wine-cx/bin/wine
Code Type:       X86-64 (translated)

Call graph:
    800 Thread_11   DispatchQueue_1: com.apple.main-thread  (serial)
    + 800 start  (in dyld) + 6992  [0x185dc44e4]
    +   800 mach_msg2_trap  (in libsystem_kernel.dylib) + 8  [0x185dc0001]
    800 Thread_12: winmac metal submit
    + 800 ???  (in <unknown binary>)  [0x10a000100]
    +   500 -[AGXG16GFamilyCommandBuffer commit]  (in AGXMetalG16G_B0) + 20  [0x1a0000001]
    +   ! 300 objc_msgSend  (in libobjc.A.dylib) + 32  [0x18000001]
    +   ! 200 -[AGXG16GFamilyCommandBuffer commit]  (in AGXMetalG16G_B0) + 24  [0x1a0000005]
    +   300 __psynch_cvwait  (in libsystem_kernel.dylib) + 8  [0x18000100]
    800 Thread_13: winmac-heap-sync-0
    + 400 swtch_pri  (in libsystem_kernel.dylib) + 8  [0x18000200]
    + 400 __ulock_wait2  (in libsystem_kernel.dylib) + 8  [0x18000300]
    800 Thread_14: winmac-heap-sync-1
    + 800 __ulock_wait2  (in libsystem_kernel.dylib) + 8  [0x18000300]
    800 Thread_15
    + 440 ???  (in <unknown binary>)  [0x20000001]
    + 360 ???  (in <unknown binary>)  [0x20000009]
    800 Thread_16: rosetta wait
    + 800 _pthread_cond_wait  (in libsystem_pthread.dylib) + 994  [0x7ff814ab6237]
    +   800 ???  (in <unknown binary>)  [0x7ff8a067eac8]
    +     800 ???  (in <unknown binary>)  [0x7ff89ff3ab80]
    800 Thread_17: rosetta yield
    + 800 cthread_yield  (in libsystem_pthread.dylib) + 20  [0x7ff814ab3514]
    +   800 ???  (in <unknown binary>)  [0x7ff8a0679724]
    +     800 ???  (in <unknown binary>)  [0x7ff89ff3ab80]
    800 Thread_18: rosetta copies
    + 600 _platform_memmove  (in libsystem_platform.dylib) + 20  [0x7ff814ab3000]
    + ! 600 ???  (in <unknown binary>)  [0x7ff8a0000001]
    + 200 usleep  (in libsystem_c.dylib) + 53  [0x7ff81494e0bf]
    +   200 ???  (in <unknown binary>)  [0x7ff8a067e7dc]
    +     200 ???  (in <unknown binary>)  [0x7ff89ff3ab80]
    800 Thread_19: com.apple.rosetta.exceptionserver
    + 800 ???  (in Rosetta Runtime Routines)  [0x7ff7ffe61ed0]

Total number in stack (recursive counted multiple, when >=5):

Binary Images:
       0x104 - 0x105 +wine (0) <AAAA> /Users/petra example/WinMac/target/wine-cx/bin/wine
R
E
run() { rm -f "$TMP/top-ran" "$TMP/clock" "$out"/*
    PATH="$bin:$PATH" CPU_SAMPLE_WAIT=0 CPU_SAMPLE_CLOCK=10 CPU_SAMPLE_INSIDE=0 CPU_SAMPLE_SERVER=0 CPU_SAMPLE_OUT="$out" \
        bash "$ROOT/tools/macos/cpu-sample.sh" "$1" 2>"$TMP/err" || { cat "$TMP/err" >&2; exit 1; }
    report=$(cat "$out"/winmac-cpu-*.txt); }
fail() { printf 'FAIL: %s\n%s\n' "$1" "$report" >&2; exit 1; }
has() { printf '%s\n' "$report" | grep -Fq -- "$1" || fail "missing: $1"; }
hasnt() { ! printf '%s\n' "$report" | grep -Fiq -- "$1" || fail "should not be there: $1"; }

run street
[ "${SHOW:-0}" = 0 ] || printf '%s\n' "$report"
has "spot: street"
has "Apple M4, Mac16,1, 16 GB, cores 4 + 6, macOS 26.2, AC Power, low power mode 0"
has "   110.0 %  the game (winmac.exe)"
has "     5.0 %  wineserver"
has "    10.0 %  Wine winedevice.exe"
has "    20.0 %  all other programs together"
has "    20.0 %  Metal shader compiler (MTLCompilerService)"
has "3 threads; 1 started and 1 ended in between. All together 110 % of a core: own code 99 %, system calls 11 %."
has "    90.0 %  own code  80.0 %  system  10.0 %  main thread"
has "4000 context switches, 10 wakeups of an idle core, 500 Unix and 900 Mach system calls a second; threads 151/8"
has "8000 context switches"
has "code: X86-64 (translated)"
has "800 looks, 9 threads. Found running or yielding: 388 % of a core (yielding 150 %). By the clock above: 110 %."
has "    62.5 % run    0.0 % yield  winmac metal submit"
has "     0.0 % run   50.0 % yield  winmac-heap-sync (2 threads)"
has "    62.5 %  Metal and the graphics driver"
has "   100.0 %  game and WinMac code (names not visible)"
has "1 threads were at one nameless address"
# Under Rosetta 2: a system call is told by the address where they all end, and a system function keeps its name.
has "     0.0 % run  100.0 % yield  rosetta yield"
has "rosetta copies: run 75.0 %, yield 0.0 %, wait 25.0 %"
has "    75.0 %  _platform_memmove  (libsystem_platform.dylib)"
hasnt "rosetta wait: run"; hasnt "exceptionserver"
has "winmac metal submit: run 62.5 %, yield 0.0 %, wait 37.5 %"
has "    37.5 %  objc_msgSend  (libobjc.A.dylib)"
has "== 4. Inside wineserver"
has "WINMAC_FRAME_WAITS=1"; has "WINMAC_REVISION=1e07684"; has "RAYS=0"
for private in petra diary secret SERIAL99 MacBook /Users 0x1 TOKEN hidden DATA_DIR Game.exe; do hasnt "$private"; done

REFUSE=1 run drive
has "macOS did not allow a look inside this Wine"
has "   110.0 %  the game (winmac.exe)"

# No game: a plain sentence, no file.
rm -f "$out"/*
stub ps <<'E'
#!/bin/sh
echo "  904 0:01.00 /bin/zsh winmac.exe"
E
if PATH="$bin:$PATH" CPU_SAMPLE_WAIT=0 CPU_SAMPLE_OUT="$out" bash "$ROOT/tools/macos/cpu-sample.sh" 2>"$TMP/err"; then report=; fail "ran without a game"; fi
grep -q "The game isn't running" "$TMP/err"
[ -z "$(ls "$out")" ]
echo "cpu-sample.sh tests: ok"
