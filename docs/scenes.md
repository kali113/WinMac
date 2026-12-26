# Benchmark scenes

A benchmark scene is a route that WinMac plays by itself, the same way every time, so that two runs can be compared. The
player who runs it needs their own copy of the game and one save in free play.

A scene is one small JSON file with numbers: where to start, the time of day, the weather, a path on foot, a vehicle and
a drive as timed points. **It never holds game files, and no scene is part of this repository.** WinMac.app loads scenes
from the community server, and checks their signature before it plays one.

## Run one

```bash
/usr/bin/python3 tools/macos/benchmark.py scene my-scene.json --exe "/path/to/<title executable>.exe" --name baseline
```

The run uses a private copy of your saves folder; the originals are never written. The game closes by itself. The report
is `~/Library/Application Support/WinMac/Benchmarks/<scene id>/runs/<date>-<name>/result.json`.

- The options for size, lighting and render quality are the ones `benchmark.py --help` lists. `--from-env` takes every
  `WINMAC_*` switch and `RAYS` from the environment as it is instead, and adds only what the benchmark needs.
- A scene file needs `<file>.sig` beside it. `--unsigned` plays one of your own without a signature.
- Compare only results with the same scene **and** version. Two equal runs differ by about 1.5 fps, so run A, B, A, B.
- The run gets no score when the game was paused, the route was missed or disturbed (more than 10 m away from it, or a
  hard crash), or the GPU reported an error. The report says which, and keeps its numbers.

## The file

All times are seconds. The measurement starts at 0; the scene plays from 8 seconds before it to 2 seconds after its end.
Places are x, y, z in metres, headings are radians. This made-up example shows every field; its numbers lead nowhere.

```json
{
  "format": 1,
  "id": "example",
  "version": 1,
  "name": "Example",
  "detail": "A walk and a short drive.",
  "seconds": 30,
  "clock": "12:00",
  "weather": "clear",
  "density": {"people": 1, "vehicles": 0.4},
  "start": {"at": [0, 0, 0], "heading": 0},
  "vehicle": {"model": "0x123456789abcdef0", "at": [0, 20, 0], "heading": 0, "door": [-1, 20, 0]},
  "on_foot": {
    "path": [[-8, 0, 0, 0], [-6, 0, 0, 0], [0, 0, 15, 0], [6, -1, 20, 0]],
    "look": [[-8, 0, 0], [6, -1.5, -0.1]],
    "run": [[-6, 0]],
    "jump": {"at": [0, 5], "direction": [0, 1]}
  },
  "board": {"from": 5, "until": 8, "drive": 11},
  "drive": [[11, 0, 20, 0, 0, 0], [20, 0, 90, 0, 0, 12], [33, 0, 200, 0, 0, 0]],
  "signals": [[20, 0, 95, 0, 80]],
  "leave": []
}
```

| Field | Meaning |
|---|---|
| `id`, `version` | Lower-case letters, digits and `-`. Any change to the route needs a new version: scores of different versions are not compared |
| `name`, `detail` | What the app shows |
| `seconds` | Length of the measurement, 20 to 600 |
| `clock`, `weather` | The start of the day in the game, and one of the game's own weather names |
| `density` | People and moving vehicles, as a share of the game's own number |
| `start` | Where the player begins |
| `vehicle` | The game's number for the model, where it stands, and where the player gets in |
| `on_foot.path` | `[time, x, y, z]`: where the player is. `run` lists the times when they run |
| `on_foot.look` | `[time, heading, pitch]`: where they look |
| `on_foot.jump` | Optional: jump over an obstacle after passing the line through `at` that `direction` crosses |
| `board` | The player gets in between `from` and `until`, and the drive starts at `drive` |
| `drive` | `[time, x, y, z, speed east, speed north]`: a curve goes through these points |
| `signals` | Optional: `[time, x, y, from x, from y]`, a junction that turns green for the vehicle |
| `leave` | Optional: `[time, x, y, z]`, get out at the first time and walk this path |

WinMac refuses a scene whose parts do not fit together, and says why in the log.

## Sign one

The app plays only scenes signed by a key in `tools/macos/launcher/release-signers.txt`:

```bash
sh tools/community/sign-scene.sh my-scene.json ~/.ssh/id_ed25519
```

It writes `my-scene.json.sig`. Then the maintainer adds both to the server (`POST /v1/admin/scenes`).
