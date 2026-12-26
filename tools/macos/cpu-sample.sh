#!/bin/bash
# mac: shows where the processor time goes while the game runs, in one short text file that can be posted.
#   tools/macos/cpu-sample.sh [name of the spot, such as street or drive]
# Start it while the game runs, go back to the game before the first sound and stay there until the second one.
# Takes about 35 s in all, needs no password and installs nothing. It changes no setting; the game is stopped for a moment
# at every look inside it (100 a second for 8 s), so the frame rate during those 8 s is no measurement.
#
# 1. For 10 s, from outside (ps, top): the processor time of the game, of each of its threads, of wineserver and of the
#    helpers; context switches, wakeups and system calls a second.
# 2. For 8 s, inside the game (/usr/bin/sample): each named thread's time running, yielding and waiting (or in a
#    system call that could not be told from a wait). Where macOS does
#    not allow that, the file says so and part 1 is still there.
# 3. For 3 s, inside wineserver, when it used 3 % of a core or more.
#
# The file holds no path, user name, computer name, serial number or name of a program that is not part of the game or of
# macOS: those others are one sum. docs/tuning.md, "Where the processor time goes".
# CPU_SAMPLE_WAIT, _CLOCK, _INSIDE and _SERVER (seconds) change the times, CPU_SAMPLE_OUT the folder of the file.
set -u
export LC_ALL=C   # decimal points in ps and top whatever the Mac's language

now() { perl -MTime::HiRes=time -e 'printf "%.2f", time' 2>/dev/null || date +%s; }
say() { printf '%s\n' "$*" >&2; }
sound() { [ ! -f "/System/Library/Sounds/$1.aiff" ] || afplay "/System/Library/Sounds/$1.aiff" >/dev/null 2>&1 & }

# Every process: pid, seconds of processor time, command line. Stays in the temporary folder.
processes() {
    ps -Axww -o pid=,time=,args= | awk '
        { n = split($2, t, /[:-]/); s = 0; for (i = 1; i <= n; i++) s = s * (n == 4 && i == 2 ? 24 : 60) + t[i]
          pid = $1; $1 = ""; $2 = ""; sub(/^ +/, ""); print pid "\t" s "\t" $0 }'
}

# The game's process: winmac.exe itself, not the shell or Python script that started it; the busiest if there are several.
find_game() {
    awk -F'\t' '
        $3 ~ /winmac\.exe/ {
            split($3, w, " "); first = w[1]; sub(/.*\//, "", first)
            if (first ~ /^-?(sh|bash|zsh|env|awk|grep|tee|sudo|script|caffeinate|[Pp]ython[0-9.]*)$/) next
            if (!found || $2 > best) { best = $2; pid = $1; found = 1 }
        }
        END { if (found) print pid }' "$1"
}

# Each thread of a process: seconds in the system, seconds in its own code (ps -M; the line's user name is dropped here).
threads_of() {
    ps -M -p "$1" 2>/dev/null | awk '
        function sec(t,   p, n, s, i) { n = split(t, p, ":"); s = 0; for (i = 1; i <= n; i++) s = s * 60 + p[i]; return s }
        NR > 1 { for (i = 2; i <= NF; i++) if ($i ~ /^[0-9]+:[0-9.]+$/ && $(i-1) ~ /^[0-9]+:[0-9.]+$/) { print sec($(i-1)), sec($i); break } }'
}

# Processor use by process between two lists, as shares of one core.
process_table() {
    awk -F'\t' -v elapsed="$3" -v game="$4" '
        function base(s,   w, n, i, name) {
            if (s ~ /MTLCompilerService/) return "Metal shader compiler (MTLCompilerService)"
            if (s ~ /winmac-msc-worker/) return "WinMac shader translation (winmac-msc-worker)"
            if (s ~ /wineserver/) return "wineserver"
            n = split("services.exe winedevice.exe explorer.exe plugplay.exe svchost.exe rpcss.exe conhost.exe tabtip.exe", w, " ")
            for (i = 1; i <= n; i++) if (index(s, w[i])) return "Wine " w[i]
            if (s ~ /winmac\.exe/ && s !~ /^[^ ]*(sh|env|tee|script|caffeinate|[Pp]ython[0-9.]*) /) return "WinMac, a second process"
            split(s, w, " "); name = w[1]; sub(/.*\//, "", name)
            if (s ~ /^\/(System|usr\/libexec|usr\/sbin)\// && name ~ /^(WindowServer|coreaudiod|replayd|screencapture|screencaptureui|backupd|mds|mds_stores|mdworker_shared|bluetoothd|gamecontrollerd|gamepolicyd|syspolicyd|XprotectService|fseventsd|photoanalysisd|mediaanalysisd|softwareupdated|audioaccessoryd)$/) return "macOS " name
            return "all other programs together"
        }
        FNR == NR { before[$1] = $2; next }
        {
            d = $2 - (($1 in before) ? before[$1] : 0)
            if (d <= 0) next
            name = ($1 == game) ? "the game (winmac.exe)" : base($3)
            sum[name] += d; count[name]++
        }
        END { for (n in sum) if (100 * sum[n] / elapsed >= 0.5 || n == "wineserver") printf "%8.1f %%  %s%s\n", 100 * sum[n] / elapsed, n, (count[n] > 1 ? " (" count[n] " processes)" : "") }
    ' "$1" "$2" | sort -rn
}

# The threads' names in the order of a report of /usr/bin/sample: the oldest first, as ps lists them.
names_in() {
    awk '
        /^Call graph:/ { on = 1; next }
        /^Total number in stack/ { exit }
        on && /^ +[0-9]+ Thread_/ {
            line = $0; sub(/^ +[0-9]+ Thread_[0-9a-fA-F]+:? */, "", line)
            if (line ~ /com\.apple\.main-thread/) line = "main thread"
            sub(/DispatchQueue_[0-9]+: */, "queue ", line); sub(/ +\((serial|concurrent)\).*/, "", line); sub(/ +$/, "", line)
            print (line == "" ? "(no name)" : line)
        }' "$1" 2>/dev/null
}

# The busiest threads by the clock of macOS. Threads are listed oldest first; new ones come at the end. The names are
# those of the look inside, which began right after: it has every thread of the second list, in the same order.
clock_table() {
    awk -v elapsed="$3" -v names="$4" '
        FNR == NR { as[++na] = $1; au[na] = $2; next }
        { bs[++nb] = $1; bu[nb] = $2 }
        END {
            while ((getline line < names) > 0) name[++nn] = line
            i = 1; lost = 0
            for (j = 1; j <= nb; j++) {
                while (i <= na && (bs[j] < as[i] || bu[j] < au[i] || bs[j] + bu[j] - as[i] - au[i] > elapsed * 1.1 + 0.05)) { i++; lost++ }
                if (i <= na) { s = bs[j] - as[i]; u = bu[j] - au[i]; i++ } else { s = bs[j]; u = bu[j]; fresh++ }
                printf "%.4f %.1f %.1f %s\n", 100 * (s + u) / elapsed, 100 * u / elapsed, 100 * s / elapsed, ((nn >= nb) ? name[j] : "")
            }
            lost += (na >= i) ? na - i + 1 : 0
            printf "-1 %d %d %d\n", nb, fresh, lost
        }' "$1" "$2" | sort -rn | awk '
        $1 < 0 { printf "  %d threads; %d started and %d ended in between. All together %.0f %% of a core: own code %.0f %%, system calls %.0f %%.\n", $2, $3, $4, all, u, s; next }
        { all += $1; u += $2; s += $3
          if (NR <= 20 && $1 >= 0.5) { a = $1; b = $2; c = $3; $1 = $2 = $3 = ""; sub(/^ +/, ""); printf "%8.1f %%  own code %5.1f %%  system %5.1f %%%s\n", a, b, c, (($0 == "") ? "" : "  " $0) } }'
}

# Per second, from the first and the last of the two looks top takes: context switches, wakeups of an idle core, system calls.
rates() {
    awk -v pid="$2" -v s="$3" '
        function num(v) { gsub(/[^0-9]/, "", v); return v + 0 }
        { p = $1; gsub(/[^0-9]/, "", p) }
        p == pid && NF >= 6 { n++; for (i = 2; i <= 5; i++) { v = num($i); if (n == 1) a[i] = v; b[i] = v } th = $6 }
        END {
            if (n < 2) { print "  top gave no numbers"; exit }
            printf "  %.0f context switches, %.0f wakeups of an idle core, %.0f Unix and %.0f Mach system calls a second; threads %s\n",
                (b[2]-a[2])/s, (b[3]-a[3])/s, (b[4]-a[4])/s, (b[5]-a[5])/s, th
        }' "$1"
}

# A report of /usr/bin/sample as shares of one core by thread. Only thread names, function names and library names come
# out of it: no addresses, paths or process header.
# Under Rosetta 2 a system function shows its name one or two nameless steps above the place where the thread stands, and
# every system call ends at one same nameless address, the gate: the one at which three threads or more stand. What stands
# below ntdll.so stays nameless: it is Wine's own code or the Windows code Wine called.
inside_table() {
    awk -v clock="$2" '
        function stood() { if (lad != "" && !((lad, ltid) in there)) { there[lad, ltid] = 1; if (++many[lad] > many[gate] && many[lad] >= 3) gate = lad } lad = "" }
        FNR == NR {
            if (/^Call graph:/) { look = 1; next }
            if (/^Total number in stack/) { stood(); look = 0 }
            if (!look) next
            if (/^ +[0-9]+ Thread_/) { stood(); ltid++; next }
            if (!match($0, /^[ +!:|]+[0-9]+ /)) next
            match(substr($0, 1, RLENGTH), /[0-9]+ $/)
            if (RSTART <= ld) stood()
            ld = RSTART; lad = ""
            if (/\?\?\?  \(in <unknown binary>\)/ && match($0, /\[0x[0-9a-fA-F]+/)) lad = substr($0, RSTART + 1, RLENGTH - 1)
            next
        }
        function kind(name, image) {
            if (name ~ /^(swtch_pri|swtch|thread_switch|sched_yield|cthread_yield|pthread_yield_np)$/) return "yield"
            if (name ~ /^(__psynch_(cvwait|mutexwait|rw_)|__ulock_wait|semaphore_(timed)?wait|mach_msg|__workq_kernreturn|kevent|__select|poll|__poll|__semwait_signal|__sigwait|__sigsuspend|sigsuspend|nanosleep|clock_sleep_trap|mach_wait_until|__wait4|__recvfrom|__recvmsg|__accept|__read_nocancel|read$|__bsdthread_ctl|start_wqthread$|__proc_info_wait)/) return "wait"
            return "run"
        }
        # Where running time is counted: Metal if the call came through it, else what holds the code.
        function place(image, metal, bridge) {
            if (metal) return "Metal and the graphics driver"
            if (image ~ /^(ntdll|win32u|winemac|winecoreaudio|winebus|wineserver|ws2_32|dnsapi|user32|crypt32|avicap32|kerberos|secur32)\.(so|drv)/ || image == "wineserver" || image == "wine") return "Wine"
            if (bridge) return "WinMac Metal bridge"
            if (image == "" || image ~ /unknown binary|translation|[Rr]osetta|^runtime$|\.(exe|dll)$/) return "game and WinMac code (names not visible)"
            if (image ~ /^libsystem_kernel/) return "macOS system calls"
            return "other macOS libraries"
        }
        function take(   self, k, p, key, n) {
            self = cnt[top] - kids[top]
            if (self > 0) {
                k = kind(fn[top], im[top])
                if (gate != "" && ad[top] == gate) {
                    for (n = top; n > 1 && fn[n] == "???"; n--) ;
                    if (n > 1) { fn[top] = fn[n]; im[top] = im[n] }
                    k = (fn[top] ~ /yield|swtch|thread_switch/) ? "yield" : "wait"
                } else if (name[tid] == "com.apple.rosetta.exceptionserver") k = "wait"
                got[tid, k] += self
                if (k == "run") {
                    p = place(im[top], me[top], br[top]); at[p] += self
                    if (fn[top] == "???") { key = tid SUBSEP ad[top]; spot[key] += self; if (spot[key] > most[tid]) most[tid] = spot[key] }
                }
                key = tid SUBSEP fn[top] (im[top] == "" ? "" : "  (" im[top] ")"); leaf[key] += self
            }
            top--
        }
        function family(n) { sub(/[ #_-]*[0-9]+$/, "", n); return n }
        /^Call graph:/ { on = 1; next }
        /^Total number in stack/ { while (top > 0) take(); on = 0 }
        !on { next }
        /^ +[0-9]+ Thread_/ {
            while (top > 0) take()
            tid = ++nt; all[tid] = $1
            line = $0; sub(/^ +[0-9]+ Thread_[0-9a-fA-F]+:? */, "", line)
            queue = ""
            if (match(line, /DispatchQueue_[0-9]+: */)) { queue = substr(line, RSTART + RLENGTH); line = substr(line, 1, RSTART - 1); sub(/ +\((serial|concurrent)\).*/, "", queue) }
            sub(/ +$/, "", line)
            name[tid] = (line != "") ? line : (queue != "" ? "queue " queue : "(no name)")
            top = 1; dep[1] = -1; cnt[1] = $1; kids[1] = 0; fn[1] = "(top of the thread)"; im[1] = "?"; me[1] = br[1] = 0; ad[1] = ""
            next
        }
        match($0, /^[ +!:|]+[0-9]+ /) {
            head = substr($0, 1, RLENGTH); rest = substr($0, RLENGTH + 1)
            match(head, /[0-9]+ $/); d = RSTART; c = substr(head, RSTART) + 0
            while (top > 1 && dep[top] >= d) take()
            if (top < 1) next
            kids[top] += c
            image = ""; addr = ""
            if (match(rest, /\[0x[0-9a-fA-F]+/)) addr = substr(rest, RSTART + 1, RLENGTH - 1)
            i = index(rest, "  (in ")
            if (i) { f = substr(rest, 1, i - 1); image = substr(rest, i + 6); sub(/\).*/, "", image) }
            else { f = rest; sub(/ +\[0x.*/, "", f); sub(/ \+ [0-9].*/, "", f) }
            sub(/.*\//, "", image)
            if (f ~ /^(0x[0-9a-fA-F]+)?$/) f = "???"
            if (f == "???" && image ~ /unknown binary/ && top > 1 && fn[top] != "???" && im[top] !~ /^(ntdll\.so|Rosetta|\?|$)/) { f = fn[top]; image = im[top] }
            top++; dep[top] = d; cnt[top] = c; kids[top] = 0; fn[top] = f; im[top] = image; ad[top] = addr
            me[top] = me[top-1] || image ~ /^(Metal|AGXMetal|IOGPU|MetalFX|MetalPerformance|libMTL|MTLCompiler|GPUCompiler|IOAccelerator|MTLSimDriver|MetalTools)/
            br[top] = br[top-1] || image ~ /^(winmac_metal|libwinmac)/
        }
        END {
            if (!nt) { print "  no threads in the report"; exit }
            for (t = 1; t <= nt; t++) {
                if (all[t] > longest) longest = all[t]
            }
            for (t = 1; t <= nt; t++) {
                r[t] = 100 * got[t, "run"] / longest; y[t] = 100 * got[t, "yield"] / longest; w[t] = 100 * got[t, "wait"] / longest
                sum += r[t] + y[t]; ys += y[t]; f = family(name[t]); fr[f] += r[t]; fy[f] += y[t]; fn2[f]++
                if (100 * most[t] / longest >= 25) { stuck++; stuckshare += 100 * most[t] / longest }
            }
            printf "  %d looks, %d threads. Found running or yielding: %.0f %% of a core (yielding %.0f %%). By the clock above: %.0f %%.\n", longest, nt, sum, ys, clock
            if (stuck) printf "  %d threads were at one nameless address in a quarter of the looks or more (%.0f %% of a core in all): they may be waiting there.\n", stuck, stuckshare
            if (sum > clock * 1.5 + 50) print "  CAREFUL: far more \"running\" here than the clock says, so many threads that wait could not be told from running ones. Trust the clock."
            print "\n-- by kind of thread (running, yielding; % of one core)"; fflush()
            for (f in fr) if (fr[f] + fy[f] >= 0.5) printf "%8.1f %% run %6.1f %% yield  %s%s\n", fr[f], fy[f], f, (fn2[f] > 1 ? " (" fn2[f] " threads)" : "") | "sort -rn"
            close("sort -rn")
            print "\n-- running time by place"; fflush()
            for (p in at) if (100 * at[p] / longest >= 0.5) printf "%8.1f %%  %s\n", 100 * at[p] / longest, p | "sort -rn"
            close("sort -rn")
            print "\n-- busiest threads, and where each was found"
            for (k = 1; k <= 14; k++) {
                b = 0; for (t = 1; t <= nt; t++) if (!(t in done) && (!b || r[t] + y[t] > r[b] + y[b])) b = t
                if (!b || r[b] + y[b] < 1) break
                done[b] = 1
                printf "%s: run %.1f %%, yield %.1f %%, wait %.1f %%\n", name[b], r[b], y[b], w[b]
                delete mine
                for (x in leaf) { split(x, part, SUBSEP); if (part[1] == b) mine[part[2]] = leaf[x] }
                for (q = 1; q <= 6; q++) {
                    m = ""; for (x in mine) if (m == "" || mine[x] > mine[m]) m = x
                    if (m == "" || 100 * mine[m] / longest < 0.5) break
                    printf "%8.1f %%  %.110s\n", 100 * mine[m] / longest, m
                    delete mine[m]
                }
            }
        }' "$1" "$1"
}

# The WINMAC_ switches the game was started with: numbers and short plain words only, never a path.
switches() {
    ps -wwE -o command= -p "$1" 2>/dev/null | tr ' ' '\n' | awk '
        !/^(WINMAC_[A-Z0-9_]+|RAYS|RAYS_PLUS|WINEMSYNC)=/ { next }
        { i = index($0, "="); n = substr($0, 1, i - 1); v = substr($0, i + 1) }
        n ~ /TOKEN|SECRET|PASS|USER|NAME|_KEY$|_ID$/ { next }
        v ~ /^[0-9][0-9.,x:-]*$/ || (v ~ /^[a-z][a-z0-9,.-]*$/ && length(v) <= 30) || n == "WINMAC_REVISION" && v ~ /^[0-9a-f]+$/ { print n "=" v }
    ' | sort -u | tr '\n' ' ' | fold -s -w 150
}

# Last net under everything: this user's folder, name and computer name.
scrub() {
    HOME_IS="$HOME" USER_IS="$(id -un)" HOST_IS="$(hostname -s 2>/dev/null)" awk '
        function out(s, what, with, whole,   i, r, a, z) {
            if (length(what) < 3) return s
            r = ""
            while ((i = index(tolower(s), tolower(what))) > 0) {
                a = i > 1 ? substr(s, i - 1, 1) : " "; z = substr(s, i + length(what), 1)
                r = r substr(s, 1, i - 1) ((whole && (a ~ /[A-Za-z0-9]/ || z ~ /[A-Za-z0-9]/)) ? substr(s, i, length(what)) : with)
                s = substr(s, i + length(what))
            }
            return r s
        }
        { s = out($0, ENVIRON["HOME_IS"], "~", 0); gsub(/\/(Users|Volumes)\/[^\/ ]+/, "/<private>", s)
          s = out(s, ENVIRON["HOST_IS"], "<mac>", 1); print out(s, ENVIRON["USER_IS"], "<user>", 1) }'
}

mac_line() {
    local mem power
    mem=$(sysctl -n hw.memsize 2>/dev/null || echo 0)
    power=$(pmset -g ps 2>/dev/null | sed -n "s/.*drawing from '\([A-Za-z ]*\)'.*/\1/p" | head -1)
    printf '%s, %s, %s GB, cores %s + %s, macOS %s, %s, low power mode %s\n' \
        "$(sysctl -n machdep.cpu.brand_string 2>/dev/null)" "$(sysctl -n hw.model 2>/dev/null)" "$((mem / 1073741824))" \
        "$(sysctl -n hw.perflevel0.physicalcpu 2>/dev/null)" "$(sysctl -n hw.perflevel1.physicalcpu 2>/dev/null)" \
        "$(sw_vers -productVersion 2>/dev/null)" "${power:-power unknown}" \
        "$(pmset -g 2>/dev/null | awk '$1 == "lowpowermode" || $1 == "powermode" { v = $2 } END { print (v == "" ? "unknown" : v) }')"
}

# /usr/bin/sample for $2 seconds, 100 looks a second, stopped if its own work afterwards takes more than 90 s.
look_inside() {
    sample "$1" "$2" 10 -file "$3" >"$3.said" 2>&1 &
    local job=$! i=0
    while kill -0 "$job" 2>/dev/null; do
        i=$((i + 1))
        [ "$i" -lt $((($2 + 90) * 2)) ] || { kill "$job" 2>/dev/null; break; }
        sleep 0.5
    done
    wait "$job" 2>/dev/null
}

main() {
    local wait_s=${CPU_SAMPLE_WAIT:-10} clock_s=${CPU_SAMPLE_CLOCK:-10} inside_s=${CPU_SAMPLE_INSIDE:-8} server_s=${CPU_SAMPLE_SERVER:-3}
    local spot game server t0 t1 elapsed out job used server_used code given
    [ "$(uname -s)" = Darwin ] || { say "cpu-sample.sh runs on a Mac only"; return 1; }
    spot=$(printf '%s' "${1:-spot}" | tr -cd 'A-Za-z0-9-' | cut -c1-20)
    tmp=$(mktemp -d "${TMPDIR:-/tmp}/winmac-cpu.XXXXXX") || return 1
    trap 'rm -rf "$tmp"' EXIT
    processes > "$tmp/p0"
    game=$(find_game "$tmp/p0")
    [ -n "$game" ] || { say "The game isn't running. Start it, load your save, then run this again."; return 1; }
    say "Go back to the game now. In $wait_s seconds you hear a sound: keep doing the same thing until the second sound, about $((clock_s + inside_s + server_s + 3)) seconds later."
    sleep "$wait_s"
    sound Ping

    processes > "$tmp/p1"
    server=$(awk -F'\t' '$3 ~ /wineserver/ && $3 !~ /(sh|grep|awk) / { if (!f || $2 > b) { f = 1; b = $2; p = $1 } } END { if (f) print p }' "$tmp/p1")
    t0=$(now); processes > "$tmp/p1"; threads_of "$game" > "$tmp/t1"
    top -l 2 -s "$clock_s" -pid "$game" ${server:+-pid "$server"} -stats pid,csw,idlew,sysbsd,sysmach,th > "$tmp/top" 2>/dev/null
    t1=$(now); processes > "$tmp/p2"; threads_of "$game" > "$tmp/t2"
    elapsed=$(awk -v a="$t0" -v b="$t1" 'BEGIN { d = b - a; printf "%.2f", (d < 1 ? 1 : d) }')
    kill -0 "$game" 2>/dev/null || { say "The game closed while this ran. Please start again."; return 1; }
    share() { awk -F'\t' -v p="$1" -v e="$elapsed" 'FNR == NR { if ($1 == p) a = $2; next } $1 == p { b = $2 } END { printf "%.1f", 100 * (b - a) / e }' "$tmp/p1" "$tmp/p2"; }
    used=$(share "$game"); server_used=0; [ -z "$server" ] || server_used=$(share "$server")

    look_inside "$game" "$inside_s" "$tmp/game" & job=$!
    sleep "$((inside_s + 1))"
    if [ -n "$server" ] && awk -v s="$server_used" 'BEGIN { exit !(s >= 3) }'; then look_inside "$server" "$server_s" "$tmp/server"; fi
    sound Glass
    say "Done with the game. Writing the file (this can take a minute)..."
    wait "$job" 2>/dev/null

    out="${CPU_SAMPLE_OUT:-$HOME}/winmac-cpu-$spot-$(date +%H%M%S).txt"
    {
        echo "WinMac processor report 1, spot: $spot, $(date +%Y-%m-%d)"
        mac_line
        echo "100 % is one processor core kept busy."
        echo
        echo "== 1. Programs, over $elapsed s"
        process_table "$tmp/p1" "$tmp/p2" "$elapsed" "$game"
        echo
        echo "== 2. The game's threads by the clock of macOS, over the same time (names from part 3, by order)"
        names_in "$tmp/game" > "$tmp/names"
        clock_table "$tmp/t1" "$tmp/t2" "$elapsed" "$tmp/names"
        echo "The game:"; rates "$tmp/top" "$game" "$clock_s"
        if [ -n "$server" ]; then echo "wineserver, $server_used % of a core:"; rates "$tmp/top" "$server" "$clock_s"; else echo "wineserver: not found"; fi
        echo
        echo "== 3. Inside the game, 100 looks a second for $inside_s s"
        if grep -q '^Call graph:' "$tmp/game" 2>/dev/null; then
            code=$(sed -n 's/^Code Type: *//p' "$tmp/game" | head -1); echo "  code: ${code:-unknown}"
            inside_table "$tmp/game" "$used"
        elif grep -qiE 'privilege|permission|not permitted|sudo' "$tmp/game.said" 2>/dev/null; then
            echo "  macOS did not allow a look inside this Wine. Parts 1 and 2 still count."
        else
            echo "  sample gave no report. Parts 1 and 2 still count."
        fi
        if grep -q '^Call graph:' "$tmp/server" 2>/dev/null; then
            echo; echo "== 4. Inside wineserver, 100 looks a second for $server_s s"
            inside_table "$tmp/server" "$server_used"
        fi
        echo
        echo "== Switches the game was started with (paths left out)"
        given=$(switches "$game"); echo "${given:-could not be read}"
    } | scrub > "$out" || { say "Could not write $out"; return 1; }
    say "The file is $out"
    [ -n "${CPU_SAMPLE_QUIET:-}" ] || open -R "$out" 2>/dev/null
    return 0
}
main "$@"
