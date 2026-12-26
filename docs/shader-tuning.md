# Shader tuning

WinMac translates the title's shaders for Metal, and several switches change how: `WINMAC_SHADER_CLEAN_PASSES`,
`WINMAC_DXIL_FAST_MATH` and others. Each holds for every program at once, yet what helps one program can slow another,
and differently on each Apple family. The shader tuner times the ways of translating one compute program against each
other on your Mac and keeps the fastest for each program. It is off unless you use it.

**Applies to:** native Metal (`WINMAC_GPU=metal`). Not yet run on any Apple family: no gain is measured.

## Use it

```bash
RAYS=1 WINMAC_GAME_EXE="/path/to/game.exe" tools/macos/tune-shaders.sh city1
```

The title starts twice. Each time, load the same save and stay in one place until the counter's `Pipelines` row shows
nothing pending. Then stay as long again as the script says, and quit the title. Close other programs, and keep a laptop
on its charger. The second run is slower and prepares more shaders than usual.

At the end it prints what it found and writes `bench-logs/city1-forms.txt`. To play with it, add
`WINMAC_SHADER_FORMS=<that file>` to the settings you tuned with. Without the switch everything is as before.

To try switches of your choice, at most five: `TUNE_FORMS="SHADER_CLEAN_PASSES=31;SHADER_OPT=0"`.

## Read the outcome

```
SHADER_CLEAN_PASSES=31: faster in 6, slower in 41, no difference in 60, too few reports in 13; all of them together 1.8 % more time
0123456789abcdef      4.1 % less of its  2.3 %: SHADER_CLEAN_PASSES=31
```

- **All of them together** says what the switch would do if every program tried took it. Each program and its other form
  ran in the same seconds, so this can show a difference that two launches cannot, as those differ by milliseconds on their
  own. "(not clear)" means that chance does as well.
- **The lines below** are the programs that go into the file: how much less time each takes, and its share of the GPU's
  time.
- "Seems to differ from itself" means that something disturbed the run. No file is written.

The numbers hold for the view you stood in. Splitting the encoders by program costs time of its own, so compare within a
run and check the frame rate with and without the file.

## What it may choose

Only the picture's speed may change. Switches whose two values give the same bits go either way:
`SHADER_CLEAN_PASSES`, `FAST_MATH`, `FAST_FLUSH`, `F16_LEAN`, `HALVES_FAST_FIRST`, `TEXTURE_WIDTH_WATERFALL`,
`GUARDED_TEXTURE_WATERFALL`, `LDS_BOUNDS_ELISION`, `WAVE64_BALLOT_REUSE`. The ones that relax results can only be turned
off for a program, never on: `SHADER_OPT`, `HALVES_GROUP_SKIP`, `DXIL_FAST_MATH`, `FAST_MINMAX`, `FAST_LEGACY_MUL`,
`NATIVE_F16`, `F16_HOST`.

## When a file stops counting

- On another Apple family it is not used, and the log says so.
- A line counts only while both translations of its program, the usual one and the chosen one, are the ones that were
  timed. After an update of WinMac or other switches, lines drop out one by one and those programs are translated as usual.
- A file with an error in it is not used at all.

Programs drawn by your own replacement shaders, ray tracing builders and render programs are never tuned.
