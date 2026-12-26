"""Synthetic tests for tools/macos/benchmark.py (no game or Wine needed)."""
from pathlib import Path
import importlib.util
import unittest

spec = importlib.util.spec_from_file_location("winmac_benchmark", Path(__file__).resolve().parent / "benchmark.py")
benchmark = importlib.util.module_from_spec(spec)
spec.loader.exec_module(benchmark)

SETTINGS = {"console": "series-s", "output": "1920x1080", "rays": "1", "render": "balanced",
            "upscaler": "metalfx", "framegen": False, "frame_rate": 120, "duration_s": 150, "clock": "12:00"}


def ts(second: float) -> str:
    minute, sec = divmod(second, 60)
    return f"2026-12-21T12:{int(minute):02d}:{sec:09.6f}Z"


def log(complete: bool = True, errors: int = 0, disturbance: bool = False, windows: int = 30, paused: bool = False,
        gap: bool = False) -> str:
    lines = []
    for i in range(windows):
        at = 2.5 + i * 5
        frame = 100 + i * 60
        lines.append(f"{ts(at)}  INFO winmac_gpu::metal: metal frame summary frame={frame} fps=30.00 frame_ms=33.3 gpu_ms=12.5 upload_ms=1.2 present_ms=0.25 worst_ms=50 hitches={1 if i == 5 else 0} gpu_errors={errors}")
        lines.append(f"{ts(at)}  INFO winmac_gpu::metal: metal cpu breakdown frame={frame} exec=2.0 p50_ms=31.0 p95_ms=40.0 p99_ms=48.0 max_ms=50.0 over_100ms=0")
    lines = [
        f"{ts(0)}  INFO winmac_loader::scene::player: benchmark scene: verified 1 script handlers",
        f"benchmark      on: scene example version 1, 150 s",
        f"{ts(2.5)}  INFO winmac_hle::modules::gameinput_benchmark: benchmark begin 2500000",
        f"{ts(2.5)}  INFO winmac_hle::modules::gameinput_benchmark: benchmark frame start 100",
    ] + lines + [
        f"{ts(150)}  INFO winmac_hle::modules::gameinput_benchmark: benchmark frame end {100 + 30 * 60}",
        f"{ts(150)}  INFO winmac_hle::modules::gameinput_benchmark: benchmark measured 150000000",
        f"{ts(152)}  INFO winmac_hle::modules::gameinput_benchmark: benchmark end {'complete' if complete else 'scene interrupted'}",
    ]
    if disturbance:
        lines.insert(5, f"{ts(50)}  WARN winmac_loader::scene: benchmark scene: route disturbance t=50.0 distance_m=12.5")
    if paused:
        lines.insert(5, f"{ts(60)}  WARN winmac_hle::modules::gameinput_benchmark: benchmark scene: gameplay paused")
    if gap:
        lines.insert(5, f"{ts(70)}  INFO winmac_loader::scene: benchmark scene: gap between script ticks t=70.0 dt=0.3")
    return "\n".join(lines)


class BenchmarkTests(unittest.TestCase):
    def test_parses_a_complete_measured_window(self):
        result, windows = benchmark.inspect_log(log(), SETTINGS)
        self.assertTrue(result["valid"], result["reasons"])
        self.assertTrue(result["comparable"])
        self.assertEqual(result["frames"], 30 * 60)
        self.assertEqual(result["fps"], 12.0)
        self.assertEqual(len(windows), 30)
        self.assertEqual(result["windows"]["hitches"], 1)
        self.assertEqual(result["windows"]["p95_ms_median"], 40.0)
        self.assertEqual(result["windows"]["fps_min"], 30.0)

    def test_rejects_incomplete_runs_and_gpu_errors(self):
        result, _ = benchmark.inspect_log(log(complete=False), SETTINGS)
        self.assertFalse(result["valid"])
        self.assertTrue(any("incomplete" in reason.lower() for reason in result["reasons"]))

        result, _ = benchmark.inspect_log(log(errors=2), SETTINGS)
        self.assertFalse(result["valid"])
        self.assertTrue(any("GPU errors" in reason for reason in result["reasons"]))

    def test_a_disturbed_route_or_a_pause_gives_no_score(self):
        result, _ = benchmark.inspect_log(log(disturbance=True), SETTINGS)
        self.assertFalse(result["valid"])
        self.assertFalse(result["comparable"])
        self.assertEqual(result["reasons"], ["The route was disturbed 1 time, first at 50 s"])
        self.assertEqual(result["disturbances"][0]["kind"], "route")
        self.assertEqual(result["disturbances"][0]["distance_m"], 12.5)

        result, _ = benchmark.inspect_log(log(paused=True), SETTINGS)
        self.assertFalse(result["valid"])
        self.assertEqual(result["reasons"], ["The game was paused"])

        # A gap between script ticks is a slow moment of the game itself, which the score is there to show.
        result, _ = benchmark.inspect_log(log(gap=True), SETTINGS)
        self.assertTrue(result["valid"], result["reasons"])
        self.assertEqual(result["disturbances"][0]["kind"], "script_gap")

    def test_a_refused_or_broken_scene_says_why(self):
        text = log().replace("benchmark      on: scene example version 1, 150 s", "benchmark      not applied: clock must be HH:MM")
        self.assertIn("The scene was refused: clock must be HH:MM", benchmark.inspect_log(text, SETTINGS)[0]["reasons"])
        text = log(complete=False) + f"\n{ts(20)} ERROR winmac_loader::scene: benchmark scene: interrupted: the player jumped at 3.0 s"
        self.assertIn("the player jumped at 3.0 s", benchmark.inspect_log(text, SETTINGS)[0]["reasons"])

    def env(self, *argv: str, **base: str) -> dict:
        args = benchmark.parse_args(["scene", "x.json", *argv])
        return benchmark.build_env(args, Path("/tmp/data"), Path("/tmp/scene.json"), base, benchmark.parse_env_overrides(args.env))

    def test_options_describe_the_run_and_env_wins(self):
        env = self.env("--output", "1280x720", "--env", "WINMAC_FAST_MATH=0", "--env", "RAYS=0", WINMAC_SET="16gb", PATH="/bin")
        self.assertEqual((env["WINMAC_OUTPUT"], env["RAYS"], env["WINMAC_FAST_MATH"]), ("1280x720", "0", "0"))
        self.assertNotIn("WINMAC_SET", env)
        self.assertEqual(env["WINMAC_METALFX_FG"], "0")
        self.assertTrue(env["WINMAC_SCENE"].endswith("scene.json") and env["WINMAC_SCENE"].startswith("Z:"))
        with self.assertRaises(ValueError):
            benchmark.parse_env_overrides(["not-an-assignment"])
        with self.assertRaises(ValueError):
            benchmark.parse_env_overrides(["1BAD=value"])

    def test_from_env_keeps_the_apps_settings_and_reports_them(self):
        given = {"RAYS": "1", "WINMAC_SET": "16gb", "WINMAC_OUTPUT": "2304x1440", "WINMAC_CONSOLE": "series-x", "WINMAC_FSR4": "412",
                 "WINMAC_GAME_DIR": "Z:\\games", "WINMAC_KEYMAP": "xbox", "HOME": "/Users/someone", "WINMAC_SHADERS_DIR": "/x"}
        env = self.env("--from-env", **given)
        for key in ("RAYS", "WINMAC_SET", "WINMAC_OUTPUT", "WINMAC_FSR4", "WINMAC_GAME_DIR"):
            self.assertEqual(env[key], given[key])
        self.assertNotIn("WINMAC_METALFX_FG", env)
        self.assertEqual((env["WINMAC_FRAME_RATE"], env["WINMAC_KEYMAP"], env["WINMAC_BENCHMARK"]), ("120", "pc", "1"))
        self.assertEqual(benchmark.switches(env), {"RAYS": "1", "WINMAC_SET": "16gb", "WINMAC_OUTPUT": "2304x1440",
                                                   "WINMAC_CONSOLE": "series-x", "WINMAC_FSR4": "412"})
        used = benchmark.effective_settings(env, 60, "15:00")
        self.assertEqual((used["console"], used["upscaler"], used["framegen"], used["render"]), ("series-x", "fsr4", True, "balanced"))

    def test_scenes_need_a_trusted_signature(self):
        import subprocess
        import tempfile
        with tempfile.TemporaryDirectory() as d:
            d = Path(d)
            scene = d / "a.json"
            scene.write_text('{"id": "a-b", "version": 2, "name": "A", "seconds": 60}')
            with self.assertRaisesRegex(ValueError, "no signature"):
                benchmark.read_scene(scene, {}, False)
            self.assertEqual(benchmark.read_scene(scene, {}, True), {"id": "a-b", "version": 2, "name": "A", "seconds": 60})
            subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(d / "key")], check=True)
            sign = Path(__file__).resolve().parents[1] / "community" / "sign-scene.sh"
            subprocess.run(["sh", str(sign), str(scene), str(d / "key")], check=True, stdout=subprocess.DEVNULL)
            with self.assertRaisesRegex(ValueError, "not from WinMac"):
                benchmark.read_scene(scene, {}, False)
            signers = d / "signers"
            signers.write_text('release namespaces="winmac-scene" ' + " ".join((d / "key.pub").read_text().split()[:2]))
            env = {"WINMAC_SCENE_SIGNERS": str(signers)}
            self.assertEqual(benchmark.read_scene(scene, env, False)["version"], 2)
            scene.write_text(scene.read_text().replace("60", "61"))
            with self.assertRaisesRegex(ValueError, "not from WinMac"):
                benchmark.read_scene(scene, env, False)
            for bad in ("", "[]", '{"id": "../a", "version": 1, "name": "A", "seconds": 60}', '{"id": "a", "version": 1, "name": "A", "seconds": 5}'):
                scene.write_text(bad)
                with self.assertRaises(ValueError):
                    benchmark.read_scene(scene, {}, True)

    def test_menu_choices_that_win_over_switches_are_named(self):
        import tempfile
        with tempfile.TemporaryDirectory() as d:
            ini = Path(d) / "title" / "settings.ini"
            ini.parent.mkdir()
            ini.write_text("; note = 1\nframe_generation = 1\ntaa = default\ndualsense_grip = 3\n[x]\n")
            self.assertEqual(benchmark.menu_choices(Path(d)), {"frame_generation": "1"})

    def test_only_this_runs_processes_are_stopped(self):
        import subprocess
        import time
        other = subprocess.Popen(["sleep", "30"])
        run = subprocess.Popen(["/bin/sh", "-c", "(set -m; sleep 30 & sleep 30)"], start_new_session=True)
        time.sleep(0.4)
        mine = benchmark.children(run.pid)
        self.assertGreaterEqual(len(mine), 2)
        benchmark.terminate(run)
        self.assertIsNone(other.poll())
        time.sleep(0.2)
        alive = subprocess.run(["ps", "-o", "pid=", "-p", ",".join(map(str, mine))], capture_output=True, text=True).stdout.split()
        self.assertEqual(alive, [])
        other.kill()
        other.wait()

    def test_short_run_is_scored_over_its_own_length(self):
        text = log(windows=11).replace("measured 150000000", "measured 60000000")
        short = dict(SETTINGS, duration_s=60)
        result, _ = benchmark.inspect_log(text, short)
        self.assertTrue(result["valid"], result["reasons"])
        self.assertEqual(result["fps"], 30.0)
        self.assertFalse(benchmark.inspect_log(text, SETTINGS)[0]["valid"])

    def test_saved_cap_is_lifted_only_in_the_copy_it_is_given(self):
        import tempfile
        with tempfile.TemporaryDirectory() as d:
            ini = Path(d) / "title" / "settings.ini"
            ini.parent.mkdir()
            ini.write_bytes(b"; frame_rate = x\r\nframe_rate = 30\r\ntaa = 0\r\n")
            self.assertEqual(benchmark.uncap_copy(Path(d)), 1)
            self.assertEqual(ini.read_bytes(), b"; frame_rate = x\r\nframe_rate = default\r\ntaa = 0\r\n")

    def test_missing_end_or_wrong_duration_is_unscored(self):
        text = log().replace("benchmark measured 150000000", "benchmark measured 120000000")
        result, _ = benchmark.inspect_log(text, SETTINGS)
        self.assertFalse(result["valid"])
        result, _ = benchmark.inspect_log(log() + "\nbenchmark end complete\n", SETTINGS)
        self.assertFalse(result["valid"])

    def test_a_run_may_have_any_name(self):
        """WinMac.app suggests the title of the settings, which has spaces and commas."""
        self.assertEqual(benchmark.folder_name("1080p, Balanced, hardware rays"), "1080p-Balanced-hardware-rays")
        self.assertEqual(benchmark.folder_name("../../etc"), "etc")
        self.assertEqual(benchmark.folder_name("été / ночь"), "t")
        self.assertEqual(benchmark.folder_name("日本"), "run")
        self.assertLessEqual(len(benchmark.folder_name("x" * 200)), 48)


if __name__ == "__main__":
    unittest.main()
