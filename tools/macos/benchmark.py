#!/usr/bin/env python3
"""Run and compare WinMac's benchmark scenes (docs/scenes.md).

    benchmark.py scene <scene.json> --exe <game.exe> [--name baseline] [--from-env]

A scene file describes a route. The game plays it by itself with a private copy of the saves folder, closes after the
measured time, and a report is written outside the repository, under
~/Library/Application Support/WinMac Test/Benchmarks/<scene id>/runs/.

While it runs it prints "PHASE preparing|loading|measuring|done" and "PROGRESS <seconds> <of>" for WinMac.app.
"""
from __future__ import annotations

import argparse
import csv
import datetime as dt
import json
import os
import re
import shutil
import signal
import statistics
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SUPPORT = Path.home() / "Library" / "Application Support" / "WinMac Test"
DEFAULT_DIR = SUPPORT / "Benchmarks"
SIGNERS = ROOT / "tools" / "macos" / "launcher" / "release-signers.txt"
# What the run itself sets, so that nobody has to be at the keyboard. It is not part of the player's settings.
OWN = {
    "WINMAC_KEYS": "menu:Enter", "WINMAC_HOST_PADS": "0", "WINMAC_HOST_KEYS": "0", "WINMAC_DUALSENSE": "0",
    "WINMAC_PAD_RUMBLE": "0", "WINMAC_KEYMAP": "pc", "WINMAC_METAL_STATS": "1", "WINMAC_METAL_HITCH_MS": "100",
    "WINMAC_BENCHMARK": "1", "WINMAC_SAVES_FOLDER": "0",
}
PATHS = re.compile(r"_(DIR|PATH|FILE|ROOT|LOG|URL|EXE)$")
NOT_SETTINGS = set(OWN) | {"WINMAC_SCENE", "WINMAC_SCENE_SIGNERS", "WINMAC_TITLE_PROFILE", "WINMAC_GPU", "WINMAC_CONFIG",
                           "WINMAC_BENCHMARK_DIR", "WINMAC_FRAME_RATE"}
ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
FIELD = re.compile(r"\b([A-Za-z_][A-Za-z0-9_]*)=([^\s]+)")
STAMP = re.compile(r"^(\d{4}-\d{2}-\d{2}T\S+)")


def plain(line: str) -> str:
    return ANSI.sub("", line).rstrip("\r\n")


def line_time(line: str) -> float | None:
    m = STAMP.match(line)
    if not m:
        return None
    try:
        return dt.datetime.fromisoformat(m.group(1).replace("Z", "+00:00")).timestamp()
    except ValueError:
        return None


def windows_path(path: Path) -> str:
    return "Z:" + str(path.resolve()).replace("/", "\\")


def mac_path(value: str) -> Path:
    if len(value) >= 3 and value[1] == ":" and value[2] in "\\/":
        if value[0].lower() == "z":
            return Path(value[2:].replace("\\", "/"))
    return Path(value)


def default_data_dir(env: dict[str, str]) -> Path | None:
    if env.get("WINMAC_DATA_DIR"):
        return mac_path(env["WINMAC_DATA_DIR"])
    config = Path(env.get("WINMAC_CONFIG") or ROOT / "winmac.toml")
    if config.is_file():
        try:
            import tomllib
            with config.open("rb") as stream:
                paths = tomllib.load(stream).get("paths", {})
            if isinstance(paths.get("data_dir"), str) and paths["data_dir"]:
                return mac_path(paths["data_dir"])
        except Exception:
            pass
    saves = ROOT / "tools" / "macos" / "saves-folder.sh"
    if saves.is_file():
        try:
            out = subprocess.check_output(["sh", str(saves), "path"], text=True, stderr=subprocess.DEVNULL).strip()
            return Path(out) if out else None
        except Exception:
            pass
    return SUPPORT / "Saves"


def copy_tree(src: Path, dst: Path) -> None:
    if not src.is_dir():
        dst.mkdir(parents=True, exist_ok=True)
        return
    dst.parent.mkdir(parents=True, exist_ok=True)
    # APFS clones make the private save copy instant and space sharing.
    for cmd in (["cp", "-cR", str(src), str(dst)], ["cp", "-R", str(src), str(dst)]):
        try:
            subprocess.run(cmd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            return
        except Exception:
            if dst.exists():
                shutil.rmtree(dst, ignore_errors=True)
    shutil.copytree(src, dst, symlinks=True)


def uncap_copy(data: Path) -> int:
    """Set the F10 menu's saved frame-rate cap to default in the private copy: it wins over WINMAC_FRAME_RATE."""
    changed = 0
    for path in data.glob("*/settings.ini"):
        text = path.read_bytes()
        new = re.sub(rb"(?m)^(frame_rate[ \t]*=[ \t]*)[^\r\n]*", rb"\1default", text)
        if new != text:
            path.write_bytes(new)
            changed += 1
    return changed


def menu_choices(data: Path) -> dict[str, str]:
    """The F10 menu's saved choices in the private copy: they win over the switches, so the report names them."""
    found: dict[str, str] = {}
    for path in sorted(data.glob("*/settings.ini")):
        for line in path.read_text(errors="replace").splitlines():
            m = re.match(r"\s*([a-z][a-z0-9_]*)\s*=\s*([^;#\r\n]*)", line)
            if m and m.group(2).strip() not in ("", "default") and not m.group(1).startswith("dualsense"):
                found[m.group(1)] = m.group(2).strip()[:64]
    return found


def summarize_windows(windows: list[dict]) -> dict:
    """Statistics from the 5-second `metal frame summary` lines in the drive."""
    if not windows:
        return {}
    fps = [w["fps"] for w in windows]
    fps_sorted = sorted(fps)
    def pct(p: float) -> float:
        if len(fps_sorted) == 1:
            return fps_sorted[0]
        k = max(0.0, min(1.0, p))
        i = k * (len(fps_sorted) - 1)
        lo = int(i)
        hi = min(lo + 1, len(fps_sorted) - 1)
        return fps_sorted[lo] + (fps_sorted[hi] - fps_sorted[lo]) * (i - lo)
    def mean(key: str) -> float:
        return statistics.fmean(w[key] for w in windows if isinstance(w.get(key), (int, float)))
    def median(key: str) -> float | None:
        vals = [w[key] for w in windows if isinstance(w.get(key), (int, float))]
        return statistics.median(vals) if vals else None
    out = {
        "count": len(windows),
        "fps_min": round(min(fps), 3),
        "fps_p5": round(pct(0.05), 3),
        "fps_p10": round(pct(0.10), 3),
        "fps_median": round(statistics.median(fps), 3),
        "fps_mean": round(statistics.fmean(fps), 3),
        "gpu_ms_mean": round(mean("gpu_ms"), 3),
        "frame_ms_mean": round(mean("frame_ms"), 3),
        "upload_ms_mean": round(mean("upload_ms"), 3),
        "present_ms_mean": round(mean("present_ms"), 3),
        "worst_ms_max": max(w.get("worst_ms", 0.0) for w in windows),
        "hitches": int(sum(w.get("hitches", 0) for w in windows)),
        "gpu_errors": int(max(w.get("gpu_errors", 0) for w in windows)),
        "over_100ms": int(sum(w.get("over_100ms", 0) for w in windows)),
    }
    for key in ("p50_ms", "p95_ms", "p99_ms", "max_ms"):
        v = median(key)
        if v is not None:
            out[f"{key}_median"] = round(v, 3)
    return out


def inspect_log(text_or_lines, settings: dict) -> tuple[dict, list[dict]]:
    """Parse a complete log of a scene. Returns (result core, survivors/windows)."""
    lines = [plain(line) for line in text_or_lines] if isinstance(text_or_lines, list) else [plain(x) for x in text_or_lines.splitlines()]
    reasons: list[str] = []
    duration = float(settings["duration_s"])
    begins = [i for i, l in enumerate(lines) if "benchmark begin " in l]
    ends = [i for i, l in enumerate(lines) if "benchmark end " in l]
    end_lines = [l for l in lines if "benchmark end " in l]
    starts = [l for l in lines if "benchmark frame start " in l]
    frame_ends = [l for l in lines if "benchmark frame end " in l]
    measured = [l for l in lines if "benchmark measured " in l]
    if len(begins) != 1:
        reasons.append(f"Expected one benchmark start, saw {len(begins)}")
    if len(ends) != 1:
        reasons.append(f"Expected one benchmark end, saw {len(ends)}")
    end_why = end_lines[-1].partition("benchmark end ")[2].strip() if end_lines else ""
    if end_lines and end_why != "complete":
        reasons.append(f"Benchmark incomplete ({end_why or 'game closed'})")
    refused = [l for l in lines if "benchmark      not applied: " in l]
    if refused:
        reasons.append("The scene was refused: " + refused[-1].partition("not applied: ")[2].strip())
    elif not any("benchmark      on: scene" in l for l in lines):
        reasons.append("The scene did not start")
    broken = [l for l in lines if "benchmark scene: interrupted: " in l]
    if broken:
        reasons.append(broken[-1].partition("interrupted: ")[2].strip())
    if not starts or not frame_ends:
        reasons.append("Missing measured frame counts")
    if not measured or measured[-1].strip().split()[-1] != str(int(duration) * 1_000_000):
        reasons.append(f"Missing {duration:.0f}-second measurement marker")
    start_ts = line_time(lines[begins[0]]) if len(begins) == 1 else None
    end_ts = line_time(lines[ends[0]]) if len(ends) == 1 else None
    if start_ts is None or end_ts is None:
        reasons.append("Missing benchmark timestamps")
    elif end_ts - start_ts < duration - 1.0:
        reasons.append(f"Measured window too short ({end_ts - start_ts:.1f} s)")

    try:
        frame_start = int(starts[0].strip().split()[-1]) if starts else 0
        frame_end = int(frame_ends[0].strip().split()[-1]) if frame_ends else 0
    except ValueError:
        frame_start = frame_end = 0
        reasons.append("Invalid measured frame counts")
    frames = frame_end - frame_start
    if frames <= 0:
        reasons.append("No measured frames")
    fps = round(frames / duration, 3) if frames > 0 else 0.0
    frame_ms = round(duration * 1000.0 / frames, 3) if frames > 0 else 0.0

    # Matter over the measured window.
    windows: list[dict] = []
    breakdown: dict[str, dict] = {}
    for line in lines:
        if "metal frame summary" in line:
            fields = dict((k, v.strip('"')) for k, v in FIELD.findall(line))
            ts = line_time(line)
            if ts is None or (start_ts is not None and not (start_ts <= ts <= start_ts + duration + 0.01)):
                continue
            try:
                item = {
                    "frame": int(fields["frame"]),
                    "at_s": round((ts - start_ts), 3) if start_ts is not None else None,
                    "fps": float(fields["fps"]),
                    "frame_ms": float(fields["frame_ms"]),
                    "gpu_ms": float(fields["gpu_ms"]),
                    "upload_ms": float(fields.get("upload_ms", 0)),
                    "present_ms": float(fields.get("present_ms", 0)),
                    "worst_ms": float(fields.get("worst_ms", 0)),
                    "hitches": int(float(fields.get("hitches", 0))),
                    "gpu_errors": int(float(fields.get("gpu_errors", 0))),
                }
            except (KeyError, ValueError):
                continue
            windows.append(item)
        elif "metal cpu breakdown" in line:
            fields = dict((k, v.strip('"')) for k, v in FIELD.findall(line))
            if "frame" not in fields:
                continue
            ts = line_time(line)
            if ts is None or (start_ts is not None and not (start_ts <= ts <= start_ts + duration + 0.01)):
                continue
            try:
                breakdown[fields["frame"]] = {
                    "p50_ms": float(fields.get("p50_ms", 0)),
                    "p95_ms": float(fields.get("p95_ms", 0)),
                    "p99_ms": float(fields.get("p99_ms", 0)),
                    "max_ms": float(fields.get("max_ms", 0)),
                    "over_100ms": int(float(fields.get("over_100ms", 0))),
                }
            except ValueError:
                pass
    for w in windows:
        b = breakdown.get(str(w["frame"]))
        if b:
            w.update(b)
    if len(windows) < max(1, min(10, int(duration // 5) - 2)):
        reasons.append(f"Too few frame summary windows ({len(windows)})")
    stats = summarize_windows(windows)
    if stats.get("gpu_errors", 0):
        reasons.append(f"GPU errors during the measured drive ({stats['gpu_errors']})")

    disturbances: list[dict] = []
    pause_lines = 0
    for line in lines:
        kind = None
        if "benchmark scene: route disturbance" in line:
            kind = "route"
        elif "benchmark scene: gap between script ticks" in line:
            kind = "script_gap"
        elif "benchmark scene: gameplay paused" in line:
            kind = "pause"
            pause_lines += 1
        else:
            continue
        event: dict = {"kind": kind}
        for k, v in FIELD.findall(line):
            if k in ("t", "dt", "distance_m", "lost_kmh"):
                event[k] = _number(v)
        disturbances.append(event)
    if pause_lines:
        # One line per pause; the count is kept with the event itself.
        if disturbances and disturbances[-1].get("kind") == "pause":
            disturbances[-1]["count"] = pause_lines
    # Neither run was the same drive as the others, so its score would say nothing (docs/scenes.md).
    route = [e for e in disturbances if e["kind"] == "route"]
    if route:
        reasons.append(f"The route was disturbed {len(route)} time{'s' if len(route) > 1 else ''}, "
                       f"first at {float(route[0].get('t', 0)):.0f} s")
    if pause_lines:
        reasons.append("The game was paused")

    result = {
        "duration_s": duration,
        "frames": frames,
        "fps": fps,
        "frame_ms": frame_ms,
        "valid": not reasons,
        "comparable": not reasons,
        "reasons": reasons,
        "windows": stats,
        "disturbances": disturbances,
        "window_rows": windows,
    }
    return result, windows


def _number(value: str) -> float | int:
    try:
        f = float(value)
    except ValueError:
        return 0
    return int(f) if f.is_integer() and "." not in value else f


def benchmark_dir(env: dict[str, str]) -> Path:
    return Path(env.get("WINMAC_BENCHMARK_DIR") or DEFAULT_DIR)


def history_summary(base: Path) -> int:
    rows = []
    for path in base.glob("*/runs/*/result.json"):
        try:
            rows.append(json.loads(path.read_text()))
        except Exception:
            continue
    if not rows:
        print("No saved benchmarks yet.")
    for r in sorted(rows, key=lambda r: r.get("utc", ""), reverse=True):
        cfg, scene = r.get("settings", {}), r.get("scene", {})
        comment = f" - {r.get('comment')}" if r.get("comment") else ""
        print(f"{r.get('name', '?'):16} {r.get('utc', '')}  {r.get('fps', 0):6.2f} fps  "
              f"{scene.get('id', '?')} v{scene.get('version', '?')}  {cfg.get('console')} {cfg.get('output')} "
              f"rays={cfg.get('rays')} fg={'on' if cfg.get('framegen') else 'off'}  valid={r.get('valid')}{comment}")
    return 0


def read_scene(path: Path, env: dict[str, str], unsigned: bool) -> dict:
    """The scene's name, version and length. Refuses a file that no trusted key signed (docs/scenes.md)."""
    if path.stat().st_size > 256 * 1024:
        raise ValueError("a scene file has at most 256 KB")
    text = path.read_bytes()
    if not unsigned:
        signature = Path(str(path) + ".sig")
        if not signature.is_file():
            raise ValueError(f"{path.name} has no signature beside it. For a scene of your own, add --unsigned")
        signers = Path(env.get("WINMAC_SCENE_SIGNERS") or SIGNERS)
        done = subprocess.run(["/usr/bin/ssh-keygen", "-Y", "verify", "-f", str(signers), "-I", "release",
                               "-n", "winmac-scene", "-s", str(signature)], input=text, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL)
        if done.returncode != 0:
            raise ValueError(f"the signature of {path.name} is not from WinMac's maintainer")
    try:
        scene = json.loads(text.decode("utf-8"))
        info = {"id": str(scene["id"]), "version": int(scene["version"]), "name": str(scene["name"]),
                "seconds": int(scene["seconds"])}
    except (KeyError, TypeError, ValueError) as exc:
        raise ValueError(f"{path.name} is not a scene file") from exc
    if not re.fullmatch(r"[a-z0-9-]{1,40}", info["id"]) or not 20 <= info["seconds"] <= 600:
        raise ValueError(f"{path.name} is not a scene file")
    return info


def hardware() -> dict:
    """The Mac, without anything that identifies it."""
    def out(*cmd: str) -> str:
        try:
            return subprocess.check_output(cmd, text=True, stderr=subprocess.DEVNULL).strip()
        except Exception:
            return ""
    chip = out("/usr/sbin/sysctl", "-n", "machdep.cpu.brand_string").replace("Apple ", "")
    ram = out("/usr/sbin/sysctl", "-n", "hw.memsize")
    cores = re.search(r'"gpu-core-count" = (\d+)', out("/usr/sbin/ioreg", "-rc", "AGXAccelerator", "-d1", "-w0"))
    model = re.search(r'"product-name" = <"([^"(]+)', out("/usr/sbin/ioreg", "-p", "IODeviceTree", "-n", "product", "-r", "-d1", "-w0"))
    return {"chip": chip, "ram_gb": int(ram) >> 30 if ram.isdigit() else None,
            "gpu_cores": int(cores.group(1)) if cores else None, "model": model.group(1).strip() if model else None,
            "macos": out("/usr/bin/sw_vers", "-productVersion")}


def app_version() -> str:
    try:
        return re.search(r'^version = "([^"]+)"', (ROOT / "Cargo.toml").read_text(), re.M).group(1)
    except (OSError, AttributeError):
        return ""


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(description="Run one of WinMac's benchmark scenes (docs/scenes.md).")
    p.add_argument("command", nargs="?", choices=["scene"], help="play a scene file")
    p.add_argument("scene", nargs="?", help="the scene file; its signature is <file>.sig")
    p.add_argument("--unsigned", action="store_true", help="play a scene of your own that has no signature")
    p.add_argument("--exe", help="path to the user's title executable (or set WINMAC_GAME_EXE)")
    p.add_argument("--name", "--label", dest="name", default="run", help="name for this run (default: run)")
    p.add_argument("--comment", default="", help="free-form comment stored with the result")
    p.add_argument("--from-env", action="store_true",
                   help="use the WINMAC_* switches and RAYS of the environment as they are, instead of the options below")
    p.add_argument("--env", action="append", default=[], metavar="KEY=VALUE",
                   help="pass an environment variable to the launch; repeatable (later entries win)")
    p.add_argument("--output", default="1920x1080", help="native output size (default: 1920x1080)")
    p.add_argument("--console", choices=["series-s", "series-x"], default="series-s",
                   help="console profile (default: series-s)")
    p.add_argument("--rays", choices=["0", "1", "compute"], default="1",
                   help="lighting mode: 0 stand-in, 1 hardware rays, compute (default: 1)")
    p.add_argument("--render", default="balanced", help="MetalFX render scale mode (default: balanced = 58%%)")
    p.add_argument("--frame-rate", type=int, default=120,
                   help="title frame-rate limit (default: 120, uncapped for comparison)")
    p.add_argument("--framegen", action="store_true", help="enable MetalFX 2x frame generation (off by default)")
    p.add_argument("--timeout", type=int, default=1800, help="seconds before stopping a stuck run (default: 1800)")
    p.add_argument("--keep-data", action="store_true", help="keep the private saves copy after the run")
    p.add_argument("--list", action="store_true", help="list saved benchmarks and exit")
    p.add_argument("--json", action="store_true", help="print the result JSON after the human report")
    return p.parse_args(argv)


def parse_env_overrides(values: list[str]) -> dict[str, str]:
    out: dict[str, str] = {}
    for item in values:
        if "=" not in item:
            raise ValueError(f"--env wants KEY=VALUE, got {item!r}")
        key, value = item.split("=", 1)
        if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", key):
            raise ValueError(f"invalid environment variable name {key!r}")
        out[key] = value
    return out


def build_env(args: argparse.Namespace, private_data: Path, scene_file: Path, base: dict[str, str],
              overrides: dict[str, str]) -> dict[str, str]:
    env = base.copy()
    if not args.from_env:
        for key in ("WINMAC_UPSCALER", "WINMAC_FSR4", "WINMAC_FSR4_MODE", "WINMAC_FSR4_ROOT",
                    "WINMAC_SHADERS_DIR", "WINMAC_SHADER_REPLACE_DIR", "WINMAC_SHADER_REPLACE",
                    "WINMAC_TITLE_PROFILE", "WINMAC_CONTROLS_FILE", "WINMAC_AB", "WINMAC_AB_SIDE", "WINMAC_SET"):
            env.pop(key, None)
        env.update({
            "WINMAC_GPU": "metal",
            "WINMAC_CONSOLE": args.console,
            "WINMAC_OUTPUT": args.output,
            "RAYS": args.rays,
            "WINMAC_UPSCALER_MODE": args.render,
            "WINMAC_FIDELITYFX_METALFX": "temporal",
            "WINMAC_METALFX_FG": "1" if args.framegen else "0",
            "WINMAC_PREWARM": "auto",
        })
        if args.console == "series-x":
            env["WINMAC_UPSCALER"] = "metalfx"
    env.update(OWN)
    env.update({
        "WINMAC_FRAME_RATE": str(args.frame_rate),
        "WINMAC_SCENE": windows_path(scene_file),
        "WINMAC_DATA_DIR": windows_path(private_data),
    })
    # Explicit --env entries are applied last so a user can test any switch.
    env.update(overrides)
    return env


def switches(env: dict[str, str]) -> dict[str, str]:
    """The settings this run was given: every switch but paths and what the benchmark sets by itself."""
    return {k: v for k, v in sorted(env.items())
            if (k.startswith("WINMAC_") or k in ("RAYS", "RAYS_PLUS", "WINEMSYNC"))
            and k not in NOT_SETTINGS and not PATHS.search(k) and "/" not in v and "\\" not in v and len(v) <= 64}


def effective_settings(env: dict[str, str], seconds: int, clock: str) -> dict:
    rate = env.get("WINMAC_FRAME_RATE", "")
    own = env.get("WINMAC_UPSCALER", "").lower() == "own"
    return {
        "console": "series-x" if env.get("WINMAC_CONSOLE", "").lower() == "series-x" else "series-s",
        "output": env.get("WINMAC_OUTPUT") or "1920x1080",
        "rays": env.get("RAYS") or "0",
        "render": env.get("WINMAC_UPSCALER_MODE") or "balanced",
        "upscaler": "own" if own else "fsr4" if env.get("WINMAC_FSR4") in ("1", "412") else "metalfx",
        # play-main-mac.sh turns it on where macOS has it, unless told otherwise.
        "framegen": env.get("WINMAC_METALFX_FG", "1") != "0",
        "frame_rate": int(rate) if rate.isdigit() else 0,
        "duration_s": seconds,
        "clock": clock,
    }


def environment_header(env: dict[str, str], settings: dict, scene: dict, name: str, comment: str) -> str:
    lines = [
        "=== WinMac benchmark ===",
        f"scene: {scene['id']} version {scene['version']}",
        f"name: {name}",
        f"comment: {comment}",
        f"settings: {json.dumps(settings, sort_keys=True)}",
        "=== effective environment ===",
    ]
    for key in sorted(env):
        value = env[key]
        if any(word in key.upper() for word in ("SECRET", "TOKEN", "PASSW", "CREDENTIAL", "API_KEY", "APIKEY", "PRIVATE_KEY", "ACCESS_KEY")):
            value = "<redacted>"
        value = value.replace(chr(10), "\\n").replace(chr(13), "")
        lines.append(f"{key}={value}")
    lines.append("=== end environment ===")
    return "\n".join(lines) + "\n"


def children(pid: int) -> list[int]:
    """Every process below this one: Wine starts its programs in groups of their own."""
    try:
        table = subprocess.check_output(["/bin/ps", "-axo", "pid=,ppid="], text=True)
    except Exception:
        return []
    below: dict[int, list[int]] = {}
    for line in table.splitlines():
        a, b = line.split()
        below.setdefault(int(b), []).append(int(a))
    found, queue = [], [pid]
    while queue:
        for child in below.get(queue.pop(), []):
            found.append(child)
            queue.append(child)
    return found


def terminate(proc: subprocess.Popen) -> None:
    """Stops what this run started, and nothing else."""
    pids = children(proc.pid)
    for sig, wait in ((signal.SIGTERM, 8), (signal.SIGKILL, 5)):
        for pid in pids + [proc.pid]:
            try:
                os.kill(pid, sig)
            except ProcessLookupError:
                pass
        try:
            proc.wait(timeout=wait)
            return
        except subprocess.TimeoutExpired:
            continue


class Cancelled(Exception):
    pass


def follow(proc: subprocess.Popen, log_path: Path, seconds: int, timeout: float) -> bool:
    """Waits for the game and tells how far it is. Returns False when it took too long."""
    start, begun, told, phase, at, rest = time.monotonic(), None, -1, "preparing", 0, b""
    while proc.poll() is None:
        if time.monotonic() - start > timeout:
            return False
        with log_path.open("rb") as log:
            log.seek(at)
            data = log.read()
        at += len(data)
        *lines, rest = (rest + data).split(b"\n")
        for line in lines:
            if phase == "preparing" and b"metal frame summary" in line:
                phase = "loading"
                print("PHASE loading", flush=True)
            if begun is None and b"benchmark begin " in line:
                phase, begun = "measuring", time.monotonic()
                print("PHASE measuring", flush=True)
        if begun is not None:
            done = min(seconds, int(time.monotonic() - begun))
            if done != told:
                told = done
                print(f"PROGRESS {done} {seconds}", flush=True)
        time.sleep(0.5)
    return True


def folder_name(name: str) -> str:
    """The part of a run's folder that shows its name. The name itself, as given, is in result.json."""
    return re.sub(r"[^A-Za-z0-9_.]+", "-", name).strip("-.")[:48] or "run"


def write_windows_csv(path: Path, windows: list[dict]) -> None:
    keys = ["frame", "at_s", "fps", "frame_ms", "gpu_ms", "upload_ms", "present_ms",
            "p50_ms", "p95_ms", "p99_ms", "max_ms", "over_100ms", "worst_ms", "hitches", "gpu_errors"]
    with path.open("w", newline="") as f:
        out = csv.DictWriter(f, fieldnames=keys, extrasaction="ignore")
        out.writeheader()
        for w in windows:
            out.writerow(w)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    env_base = dict(os.environ)
    base_dir = benchmark_dir(env_base)
    if args.list:
        return history_summary(base_dir)

    def refuse(why: str) -> int:
        print(why, file=sys.stderr)
        return 2

    if args.command != "scene" or not args.scene:
        return refuse("Give a scene: benchmark.py scene <scene.json> --exe <game.exe>")
    args.name = " ".join(args.name.split())
    if not args.name or len(args.name) > 80 or not args.name.isprintable():
        return refuse("Give the run a name of up to 80 characters.")
    if not re.fullmatch(r"[1-9][0-9]{2,3}x[1-9][0-9]{2,3}", args.output):
        return refuse("Output size must be WIDTHxHEIGHT, for example 1920x1080.")
    if args.frame_rate != 0 and not 10 <= args.frame_rate <= 240:
        return refuse("Frame rate must be 0 (title setting) or 10 to 240.")
    scene_file = Path(args.scene).expanduser().resolve()
    try:
        overrides = parse_env_overrides(args.env)
        scene = read_scene(scene_file, env_base, args.unsigned)
    except (OSError, ValueError) as exc:
        return refuse(str(exc))
    exe_arg = args.exe or env_base.get("WINMAC_GAME_EXE")
    if not exe_arg:
        return refuse("Give the title executable with --exe or WINMAC_GAME_EXE (use your own game files outside the repository).")
    exe = mac_path(exe_arg).expanduser().resolve()
    if not exe.is_file() or exe.suffix.lower() != ".exe":
        return refuse(f"Not the title's .exe file: {exe}")

    print("PHASE preparing", flush=True)
    stamp = dt.datetime.now(dt.timezone.utc).strftime("%Y%m%d-%H%M%S")
    run_dir = base_dir / scene["id"] / "runs" / f"{stamp}-{folder_name(args.name)}"
    run_dir.mkdir(parents=True, exist_ok=False)
    # The very file that was checked: the one given could change while the game starts.
    played = run_dir / "scene.json"
    shutil.copyfile(scene_file, played)
    private_data = run_dir / "data"
    source_data = default_data_dir(env_base) or SUPPORT / "Saves"
    copy_tree(source_data, private_data)
    menu = menu_choices(private_data)
    uncap_copy(private_data)
    menu.pop("frame_rate", None)
    env = build_env(args, private_data, played, env_base, overrides)
    settings = effective_settings(env, scene["seconds"], json.loads(played.read_text())["clock"])
    given = switches(env)
    runtime = {k: env[k] for k in ("WINMAC_WINE_ARM64", "WINMAC_ARM64_TRANSLATOR", "WINEPREFIX", "WINE") if k in env}

    print(f"{scene['name']}: {settings['output']}, {settings['console']}, rays {settings['rays']}, "
          f"{settings['upscaler']} {settings['render']}, frame generation {'on' if settings['framegen'] else 'off'}, "
          f"{scene['seconds']} s from {settings['clock']}")
    if menu:
        print("Your F10 choices win over the switches: " + " ".join(f"{k}={v}" for k, v in menu.items()))
    log_path = run_dir / "log.txt"
    started = time.monotonic()
    ended = cancelled = False

    def cancel(*_: object) -> None:
        raise Cancelled

    for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(sig, cancel)
    with log_path.open("wb") as log:
        log.write(environment_header(env, settings, scene, args.name, args.comment).encode())
        log.flush()
        proc = subprocess.Popen([str(ROOT / "tools" / "macos" / "repro-native.sh"), str(exe)],
                                cwd=ROOT, env=env, stdin=subprocess.DEVNULL,
                                stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            ended = follow(proc, log_path, scene["seconds"], args.timeout)
        except Cancelled:
            cancelled = True
        if not ended:
            terminate(proc)
        code = proc.returncode if proc.returncode is not None else -1
    if cancelled:
        shutil.rmtree(run_dir, ignore_errors=True)
        print("PHASE done\nCancelled.", flush=True)
        return 130
    elapsed = time.monotonic() - started
    result, windows = inspect_log(log_path.read_text(errors="replace"), settings)
    if not ended:
        result["reasons"].append(f"Timed out after {args.timeout} s")
    if ended and code != 0:
        result["reasons"].append(f"Launcher exited with code {code}")
    if result["reasons"]:
        result["valid"] = result["comparable"] = False
    result.update({
        "format": 2,
        "scene": scene,
        "name": args.name,
        "comment": args.comment,
        "utc": dt.datetime.now(dt.timezone.utc).isoformat(timespec="seconds"),
        "settings": settings,
        "switches": given,
        "menu": menu,
        "hardware": hardware(),
        "app_version": app_version(),
        "p99_ms": result["windows"].get("p99_ms_median"),
        "series": [[w["at_s"], w["fps"]] for w in windows],
        "runtime": runtime,
        "elapsed_s": round(elapsed, 2),
        "exit_code": code,
        "log": str(log_path),
        "run_dir": str(run_dir),
    })
    write_windows_csv(run_dir / "windows.csv", windows)
    (run_dir / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    if not args.keep_data:
        shutil.rmtree(private_data, ignore_errors=True)
    print("PHASE done", flush=True)

    w = result["windows"]
    print(f"Measured {result['duration_s']:.1f} s ({elapsed:.1f} s wall), {result['frames']} real frames, "
          f"{result['fps']:.2f} FPS, {result['frame_ms']:.1f} ms/frame")
    if w:
        print(f"5 s windows: min {w['fps_min']:.2f}, p10 {w['fps_p10']:.2f}, median {w['fps_median']:.2f}, "
              f"mean {w['fps_mean']:.2f} fps, GPU {w['gpu_ms_mean']:.1f} ms")
        p95 = w.get("p95_ms_median")
        if p95 is not None:
            print(f"Frame times: p50 {w.get('p50_ms_median', 0):.1f}, p95 {p95:.1f}, "
                  f"p99 {w.get('p99_ms_median', 0):.1f}, max {w.get('max_ms_median', 0):.1f} ms")
        print(f"Hitches >100 ms: {w['hitches']}, GPU errors: {w['gpu_errors']}")
    if result["disturbances"]:
        for event in result["disturbances"]:
            details = " ".join(f"{k}={_format(v)}" for k, v in event.items() if k != "kind")
            print(f"Disturbance, {event['kind']}, {details}")
    else:
        print("Disturbances: none")
    print(f"Result saved: {run_dir / 'result.json'}")
    if result["comment"]:
        print(f"Comment: {result['comment']}")
    if not result["valid"]:
        print("Unscored benchmark: " + "; ".join(result["reasons"] or ["incomplete"]), file=sys.stderr)
    if args.json:
        print(json.dumps(result, indent=2))
    return 0 if result["valid"] else 1


def _format(value) -> str:
    if isinstance(value, float):
        return f"{value:.2f}"
    return str(value)


if __name__ == "__main__":
    sys.exit(main())
