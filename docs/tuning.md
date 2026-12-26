# Tuning guide

How to set WinMac up for your Mac before the first start, and what to change while you play. Every setting has a working default; this page says what each one trades.

For general settings, the higher source wins. [DualSense launch defaults](#dualsense-launch-defaults) have separate live overrides.

1. **Environment variables** you put in front of a launcher (`WINMAC_*`, `RAYS`). They win over everything.
2. **The F10 menu** and its file, **`settings.ini`**, beside your saves.
3. **The launcher's defaults** (`tools/macos/play-main-mac.sh`, `tools/macos/rays.sh`, `tools/macos/repro-native.sh`).

```bash
# A variable before the launcher applies to that run only:
WINMAC_METAL_PRESENT_FILTER=linear tools/macos/repro-native.sh "/path/to/<title executable>.exe"
```

---

## 1. Pick a launcher

| Launcher | Use it for |
|---|---|
| `tools/macos/repro-native.sh <exe>` | **Recommended.** Native Metal backend, Series S profile, the title's own output size (the stand-in lighting unless `RAYS` says otherwise, see section 3) |
| `WINMAC_GAME_EXE=<exe> tools/macos/play-logged.sh <name>` | The same, with the session's log kept in `bench-logs/<name>.log` (frames over 100 ms are noted) |
| `tools/macos/play-main-mac.sh <exe>` | Apple's D3DMetal path. No Metal ray tracing |

`WINMAC_CONSOLE=series-x` plays the Series X profile (more memory and GPU load; Series S is the measured one).
`WINMAC_PRO_LOOK=1` is Series X with the title's own picture settings turned up further, for Macs with 24 GB or more (**PS5 Pro look** in the app's Console profile; see [below](#the-ps5-pro-look)).
In the launcher’s **All switches** page, search for `WINMAC_SKIP_CPU_CHECK`, enable it and enter `1` only if your environment can execute AVX2 instructions despite failing the startup check. This skips the check alone. Without AVX2 support or emulation, the game can still crash with an illegal instruction. Leave it disabled by default.


The launchers press Enter on the first screens (20, 30 and 40 s in) so a start reaches the menu by itself. `WINMAC_KEYS=` (empty) turns that off.

Intro movies: `WINMAC_SKIP_MOVIES=all` tells the game its Bink movies are not there, so it goes on without them. A list of file names picks some (`WINMAC_SKIP_MOVIES=intro*.bk2,logo.bk2`; `*` is any run of letters, case is ignored). Each movie the game opens is logged once with its name (`a Bink movie opened`), so a `play-logged.sh` log shows which to list. Off by default: a game may wait for a movie it cannot open. If a start hangs at a black screen with it on, unset it.

---

## 2. The F10 settings menu

Press **F10** (fn+F10 on a Mac keyboard), or a pad's **View and Menu buttons together**. Arrows or the d-pad move, Enter or A changes a value, Esc or B goes back, Tab or the shoulders change the page. While the menu is open the game gets no input.

Each change takes effect at once and is written at once to `settings.ini`. `default` leaves what the launcher sets. The menu holds WinMac's own options only; the title's own settings stay the title's.

### Picture page

| Option | Values | Notes |
|---|---|---|
| Upscaler (MetalFX) | temporal, spatial, bilinear | What stands in for the title's FidelityFX upscaler; temporal is the sharpest |
| Frame generation | off, on | MetalFX frame interpolation, macOS 26 or newer. Doubles the frames shown; fast pans show streaks at the edges |
| FG motion clean-up | off, on | Mended motion vectors for frame generation: less flicker behind fast-moving things |
| Window scaling | nearest, linear, metalfx | How the picture is scaled to the window |
| Frame-rate counter | off, on | The counter at the top: fps, frame time, CPU, memory, Metal pipeline progress, `FG` when frame generation runs |

What frame generation costs: on a 24 GB M5 Pro standing in the city (1920x1080 output, a 3008x1632 window,
one 100 s run each), frame generation took about 2.4 ms of GPU time for each real frame (32.7 ms with it off,
35.0 to 35.1 ms with it on), and with the GPU already busy the whole time the real frame rate went from 29.8 to
27.9 to 28.0 while the window showed twice that. The motion clean-up and the guard were not measurable in it:
35.0 ms with both off, 35.1 ms with both on. The time is MetalFX's interpolation and the second picture drawn
to the window. When frame generation is on and makes no frame, the log says why once, in a line starting
`winmac_metal: frame generation makes no frame:`.

### Controls page

| Option | Values | Notes |
|---|---|---|
| Mouse look speed | 0.5x to 3x | Camera speed for the mouse and trackpad |

### DualSense page

See [USB and Bluetooth support](dualsense.md) before enabling wired playback or the speaker trial.

This page appears with a connected native DualSense and feedback enabled. Xbox and other Wine controllers
keep their existing controls. Press **F10** or click the touchpad and Options together. Use **L1/R1** to
change pages, **Cross** to edit, the D-pad to choose, and **Cross** again to apply. **Circle** cancels
an edit. Disconnecting the pad hides the page and cancels any unfinished change.
After closing the panel with a native DualSense, release any held button, stick or trigger
before using that control again. Other controls work immediately. Wine input retains the
usual wait for all keys and pads to return to rest. Sticks and triggers within 25% of
neutral count as released.
The menu drops queued button taps, trigger peaks and steering left over from before it opened.
The first gameplay poll also discards the menu's buffered neutral input.

| Option | Choices | What changes |
|---|---|---|
| Grip vibration | off, 1 through 10 | Overall grip strength. 10 keeps the original level. |
| Soft vibration boost | off, light, medium, high | Raises quiet effects while keeping silence and full impacts unchanged. |
| Short grip pulses | off, on | Keeps brief vibrations that finish between polls. |
| Grip routing | combined, split | Split sends low tones to the left and high tones to the right when the pad supports both. |
| Trigger vibration | off, 1 through 10 | Vibration on L2 and R2 independently of the grips. |
| Vehicle resistance | off, 10% through 40% in steps of 5% | Strength of active vehicle stops at about 70% travel. The [vehicle observers](macos.md#optional-vehicle-resistance-on-r2) must be enabled at launch. |
| Adaptive resistance | off, 1 through 10 | Strength of game resistance effects outside vehicles. Defaults to 5 with the effects observer enabled. |
| Light bar | system, game, custom, off, blue, red, amber, white | Game follows the title. System restores the previous color. Custom uses the launch RGB value. |
| USB haptics | off, trace, USB | Trace measures the stereo haptics mix without playback. USB sends it to a compatible wired controller. Requires the audio observer. |
| USB strength | off, 1 through 10 | Linear gain for USB haptics. Defaults to 10. Off closes the shared USB output. |
| Controller speaker | off, on | Copy supported controller sounds to the wired speaker. Off mutes both the title and scanner copies. |
| Police scanner | off, Dispatch, Environmental radio, Automatic | Dispatch follows the game's scanner audio by default. Off mutes only the scanner. Environmental radio plays nearby chatter instead. Automatic adds nearby chatter when dispatch is quiet. |
| Test speaker | Cross or Enter | Play two notes on a ready wired speaker at the selected volume. Works with Police scanner off. Requires Controller speaker on and USB playback. |
| Speaker volume | off, 1 through 10 | Software gain for the speaker copy and test notes. Start at 3. Quiet radio gets a gentle boost. Peaks are limited to 50% of full scale. |
| Touchpad | click, map, swipes, both | One-finger map drag, two-finger map zoom and optional gameplay D-pad swipes. Physical click always sends View. |

Each choice is saved under `[dualsense]`. Select `default` to restore the value shown in parentheses.
The optional [controller observers](macos.md#experimental-controller-observers) are set up at launch.
With them installed, changes apply in play, including switching USB haptics between trace and playback.
The two routing and pulse defaults come from `WINMAC_DUALSENSE_SPLIT` and `WINMAC_DUALSENSE_PULSES`.
Grip and trigger vibration default to 10, boost to off and vehicle resistance to 20%.
Turning resistance off lets trigger vibration through even during an active vehicle effect.

Highlight **USB haptics** or **USB strength** to see the current output status below the list.
A muted or unreadable controller output falls back to ordinary grip vibration.
The output level is checked again during playback. An open output can still be silent.
“Sending” means that Core Audio received nonzero samples for the actuator channels.
It cannot tell you whether the motors moved.

With automatic prompts, scripted startup keys do not switch the active device.
The PC layout uses its actual button bindings. With mouse input disabled the camera
directions show I/J/K/L and the stick click shows Z. Unbound triggers keep their pad icons.

---

## 3. Ray-traced lighting (`RAYS`)

On the native Metal backend the title's own lighting can be ray traced: lamps light their own pools, shade is shade, and headlamps throw light where they point. `RAYS` in front of the launcher picks how:

| Setting | Lighting | Needs |
|---|---|---|
| nothing | The stand-ins: the translated shaders with an even fill light in place of the rays, flatter at night | nothing |
| **`RAYS=compute`** | The title's own ray programs, unchanged: its structure builder runs on the Mac and its ray passes walk the structures as translated compute (`tools/macos/rays-compute.sh`). No Metal ray queries | Takes the eight compute helpers of a folder given with `WINMAC_SHADERS_DIR`, where it has them. Set `WINMAC_COMPUTE_PACK=0` to leave them out |
| **`RAYS=1`** | Metal hardware ray tracing: the title's own ray programs, translated as Metal ray queries (`WINMAC_RAY_QUERIES=1`). No shader files are needed | Native Metal backend. Also selected automatically with `WINMAC_SHADERS_DIR` or `WINMAC_SHADER_REPLACE_DIR` |
| **`WINMAC_SHADERS_DIR=<folder>`** | A folder of [replacement shaders](../shaders/replace/README.md) of your own (`<hash>.<stage>.hlsl`, with `.views` beside a tracing one; an `rt/` folder inside is read too). The build compiles it and `RAYS=1` takes every tracing replacement in it; a program with one runs it in place of its translation | Build again after changing it (`tools/macos/winmac.sh --version`). `RAYS=hybrid` needs one. `RAYS_PLUS=1` takes every replacement in it |
| **`WINMAC_RAY_QUERIES`** | `1` (set by `RAYS=1`): a ray program whose every walk of a ray-tracing structure the translator explains is a Metal ray query. A list of 16-digit program hashes: those programs only. `0`: off, tracing is left to replacements | A program `WINMAC_SHADER_REPLACE` names keeps its replacement. The log says `ray queries:` once per program, with the reason where one is not translated |
| `WINMAC_RAY_OWN_LANES` | Off. `1`, with `WINMAC_RAY_QUERIES`: each lane of a ray query reads its own candidate and hit. The title's walk keeps a whole wave in one instance and reads that instance's data once, from the first lane; a query's lanes have candidates of different instances, so a leaf or a fence could be tested against another object's texture, and a hit could take another instance's material. A structure's root pointer that each lane loads is answered as the shared one already is | Changes the translated ray programs, so they are translated again. Correctness, not speed: not measured and not seen in the title on any Apple family |
| **`RAYS=0`** | The stand-ins even with local tracing replacements installed | |
| `RAYS_PLUS=1` | With hardware ray tracing: takes all replacements in the folder `WINMAC_SHADERS_DIR` names and its `rt/` | as above |

```bash
RAYS=compute tools/macos/repro-native.sh "/path/to/<title executable>.exe"
RAYS=compute WINMAC_GAME_EXE="/path/to/<title executable>.exe" tools/macos/play-logged.sh compute1
```

**`RAYS=compute`** sets `WINMAC_BVH_BUILDER=1` (the builder's own programs run), `WINMAC_STRUCTURE_VIEWS=1` (a structure's view gives the ray programs its address; without it every ray misses), `WINMAC_BVH_BRANCH=3` (branch by node kind and box layout with compact parallel ray tests), `WINMAC_RAY_SKIP=0`, and `WINMAC_AMBIENT` and `WINMAC_ALPHA_LIGHT` empty (the stand-ins off). The launcher warns if `WINMAC_METAL_RT` is also set. The title keeps its own quality settings and output size, and the F10 menu is there as in the other modes. The first starts translate every shader again (its switches are part of the translation): about 4,900 programs over two starts of 2.5 minutes here. Measured on a 24 GB M5 Pro (night, standing, 1280x720 rendered for 1920x1080, frame generation off, three runs each): 18.5 fps (lowest 5 s window 16.2) with the GPU at 53 ms a frame, where the stand-ins give 22.7 fps (lowest 21.0) at 42 ms. The README's "Which to choose" says which mode suits what.

Mode 3 reuses direction signs across four child boxes and simplifies parallel ray tests. Use `WINMAC_BVH_BRANCH=2` for the previous implementation. Experimental `WINMAC_BVH_BRANCH=4` builds on mode 3. When a 32-bit box node straddles two 64 KiB pages, it fetches the remaining 48 bytes only through the second page's view. Each mode warms a separate shader cache.

To compare the compute pack, build with `tools/macos/winmac.sh --version` and run the same save with `RAYS=compute` and `WINMAC_COMPUTE_PACK=0` or `1`. Keep the BVH mode fixed. The pack changes auxiliary passes, leaving ray traversal in compute. The log reports `shader replaced hash=` for each active replacement. A custom `WINMAC_SHADER_REPLACE` list overrides the pack.

On native Metal, `WINMAC_METAL_F16_RNE=1` opts into [native half conversion](metal/FP16.md) when the shader requests nearest-even rounding. The switch defaults off. It uses a separate shader cache, so let translation finish before comparing frame rates.

On native Metal, `WINMAC_METALFX_TEMPORAL_CLAMP=1` (off unless set, #364) clamps negative and non-finite colour to zero before temporal upscaling: MetalFX temporal, and FSR 4 on either command queue. It targets green and magenta speckles on edges and lights in dark scenes, mostly near water (#356). One compute pass a frame at render size, on half-float colour only. Reported to help on Apple family 10 (M5 Air, M5 Pro, M5 Max) with MetalFX temporal; with FSR 4 it runs without errors on an M5 Pro but the effect on the speckles is not confirmed yet. Other families are not measured.

On native Metal, `WINMAC_METALFX_EXPOSURE=0.03` (1 unless set, 0.01 to 100) steadies far bright signs at night that pulse behind moving leaves. The title asks the scaler to find the exposure itself; WinMac holds it at a constant instead, because the scaler's own turns the whole picture black at one infinite pixel. The scaler weighs bright against dark by that constant. In a synthetic picture (a sign of brightness 50 behind swaying leaves) 1 keeps 8 % of the sign's light, which swings by 7 % between frames, and 0.03 keeps 65 % and swings by 2 %; small lamps are no worse, and very bright edges get harder. No cost. Applies to every Apple family with MetalFX temporal; played on Apple family 10 (M5 Pro) only. With FSR 4 neither this nor `WINMAC_METALFX_AUTO_EXPOSURE` acts: it always finds the exposure itself when the title asks for that, and the title does.

On native Metal, `WINMAC_METAL_LIGHTING_OPT=1` (default) enables compiler cleanup for two classified lighting gather shaders. Each gets a separate cache entry on first use. Set `WINMAC_METAL_LIGHTING_OPT=0` to restore the original translations. Ray counts, shadow resolution and MetalFX settings stay the same.

Set `WINMAC_METAL_REFLECTION_OPT=1` to test the same compiler cleanup on 16 reflection material shaders. Each selected shader compiles once into a separate cache entry. This switch is independent of `WINMAC_METAL_LIGHTING_OPT`. Set `WINMAC_METAL_REFLECTION_OPT=0` (default) to use the original translations.

On native Metal, a pipeline the title made for one colour format that draws into an attachment of another (the phone camera's copy shader is made for R10G10B10A2 and draws into an R11G11B10 target) is made again for the attachment's format, once for each set of formats; without it the camera picture is covered in saturated per-pixel colour noise. `WINMAC_METAL_RT_VARIANTS=0` keeps the title's pipeline, for comparing or troubleshooting.

Hardware rays use `WINMAC_METAL_RT_OVERLAP=1` by default. Metal can run consecutive geometry preparation jobs together when they use the same pipeline and write disjoint ranges in the same private buffer. Set `WINMAC_METAL_RT_OVERLAP=0` to restore a barrier between jobs when comparing performance or troubleshooting rendering issues.

To profile the ray passes, set `WINMAC_METAL_GPU_TIMES=2 WINMAC_METAL_GPU_TIMES_ROWS=600 WINMAC_PROGRAM_NAMES=1` for both logged launches. Use a warm cache and the same view. Pick a program that runs once per rendered frame from the output of `tools/macos/score-compute.py --details` and pass its exact name as the marker.

```bash
tools/macos/score-compute.py --details --frame-marker "<program name>" bench-logs/branch2.log bench-logs/branch3.log
```

The first column estimates GPU milliseconds per rendered frame, counting all dispatches of each program. The marker must appear in every report in a single row with no mixed encoders. Check the dispatch counts against the frame summaries. A report boundary can fall partway through a frame.

**Default resolution** is the title's own unless `WINMAC_OUTPUT` sets it (below): 1920x1080 output in the Series S profile, 1120×624 internal rendering at Balanced (58%) on the supported build, scaled up by MetalFX temporal on native Metal. A smaller size set in the title's own saved settings leaves the output at 1920x1080.

### Compute ray measurements on the M5 Pro

The following runs used a 24 GB M5 Pro, the same nighttime save, 1280×720 rendering, 1920×1080 output and frame generation off. Eight compute helper replacements, since removed from the repository, were active throughout. `tools/macos/score-window.py 76 105` selected about 25 seconds of gameplay per log. The camera angle matched, traffic varied and all four runs reported zero GPU errors.

| Run | Rendered FPS | GPU ms/frame |
|---|---:|---:|
| Mode 3, earlier run | 19.15 | 51.38 |
| Mode 4 | 19.05 | 51.62 |
| Mode 3, repeat | 18.69 | 52.68 |
| Mode 3 with an additional volumetric lighting shader | 19.29 | 50.96 |

Mode 4 fell within the observed range for mode 3. The default stays at 3. The last run used a local build of a 16-stride volumetric lighting shader (`6697dff15287e544.compute.hlsl`). Its pass took 0.183 ms per frame versus 0.209 ms in the mode 3 repeat, measured over the last five GPU reports. Other passes varied by more than this difference. The extra shader remains outside the pack pending broader visual and performance tests.

### Balanced rendering

```bash
RAYS=1 WINMAC_UPSCALER_MODE=balanced tools/macos/repro-native.sh "/path/to/<title executable>.exe"
```

At 1920×1080 output this asks the game for 1120×624 internal rendering instead of 1280×720, about 24% fewer pixels. The window, UI output resolution and lighting selection stay the same. Fine details may look softer. Balanced (58%) is the default for all lighting modes. Choose **Settings → Render quality → Quality** or set `WINMAC_UPSCALER_MODE=quality` for the game’s original render dimensions.

This startup option uses the FidelityFX render-size function on the supported executable. It checks the executable hash and function entry before installing the hook. Other builds keep their own dimensions. The balanced size is 58% per side rounded to 16 pixels, capped at the game's own size. Check `MetalFX upscaling first dispatch` in the log to verify input and output dimensions.

For experiments, `WINMAC_UPSCALER_MODE` also accepts whole percentages from `44%` through `66%`. Below Balanced the game runs faster where the GPU is the limit and looks softer: `52%` requests 992×560 and `50%` 960×544 at 1080p output (FSR 4 Lite's GPU check passes at 960×544). `44%` is meant for `WINMAC_OUTPUT=2304x1440`: 1008×624, about the pixels Balanced renders at 1728×1080 (1008×624). For a little more detail, `RAYS=1 WINMAC_UPSCALER_MODE=60%` requests 1152×656 at 1080p output. Include the percent sign. `balanced` is equivalent to `58%`. `quality` keeps the original size, which is slightly higher than `66%`.

### Screen-probe reflections on Metal

If reflective surfaces show colored speckles or bright flashes, try
`WINMAC_METAL_INIT_PROBE_RAYS=1` (off by default). When the BVH builder
is inactive and `WINMAC_RAY_SKIP` omits ray activation, this initializes
the reused direction buffer before the screen probes evaluate ray requests.
Both reflection outputs remain enabled. Look for `Metal initialized probe
ray directions` in the log. Omit the switch for a control run.

### M4 Max Series X ray-tracing preset (`WINMAC_SET=m4max-seriesx`)

**Applies to:** Apple family 9 (measured on M4 Max, 36 GB, macOS 27.2.1 only). Other Apple Silicon families are unchanged unless opted in; `WINMAC_METAL_BOUNDS=0` and `WINMAC_METAL_IR_YIELD=0` are gated on Apple GPU families 9 and 10 (`1009`/`1010`) while keeping Apple 9's LOD-bias and sample-NaN-to-zero compatibility flags (`0x6be`), leaving bounds checks and default IR flags/yield on for families 7 and 8 (M1/M2).

```sh
tools/macos/play-seriesx-rt.sh "/path/to/<title executable>.exe"
```

Or equivalently `RAYS=1 WINMAC_SET=m4max-seriesx tools/macos/repro-native.sh "/path/to/<title executable>.exe"` (also selectable in **WinMac.app** under **Performance & memory preset → M4 Max Series X RT**). It pairs the Series X profile with hardware ray tracing (`RAYS=1`), MetalFX temporal upscaling (`WINMAC_UPSCALER=metalfx`, `WINMAC_UPSCALER_MODE=balanced`), `WINMAC_OUTPUT=2560x1440` + `WINMAC_VIRTUAL_4K_UI=1`, the Metal 4 live command queue + blit coalescing + hoisted indirect draw clamping + read-only depth/stencil `DontCare` + inline `MTL4FX` + Metal 4 pipeline compiler (`WINMAC_METAL4_CMD=1`, `WINMAC_MTL4_BLIT_COALESCE=2`, `WINMAC_MTL4_FX=1`, `WINMAC_METAL_MTL4_COMPILER=1`, `WINMAC_METAL_FWD_PROGRESS=2`, `WINMAC_METAL_CONTENTION_RELIEF=1`), native binary16 + fast math/minmax/legacy-mul/DXIL fast-math + wave64 group skips + DXIL cleanup (`WINMAC_NATIVE_F16=1`, `WINMAC_F16_HOST=1`, `WINMAC_METAL_F16_RNE=0`, `WINMAC_FAST_LEGACY_MUL=1`, `WINMAC_DXIL_FAST_MATH=1`), targeted compute barriers + stage/access-scoped enhanced barrier filtering + direct uncounted indirect compute (`WINMAC_METAL_SERIAL_COMPUTE=0`, `WINMAC_METAL_BARRIER_AFTER_PIPES=d511f57ab09c0a90`, `WINMAC_METAL_BARRIER_FILTER=1`, `WINMAC_METAL_SCOPED_BARRIERS=1`, `WINMAC_METAL_DIRECT_INDIRECT_COMPUTE=1`), and 1 GiB DirectStorage decode caching. The first launch warms a separate shader and Metal 4 pipeline cache (`WINMAC_PREWARM_JOBS=10`, translated DXIL cache 695 MB vs 1,700 MB baseline).

Measured on an M4 Max (36 GB, macOS 27.2.1, warm cache, 0 GPU errors, 0 hitches):

| Mode | Render → Output | Real FPS (FG off) | Displayed FPS (MetalFX 4 FG on) | GPU ms |
|---|---|---:|---:|---:|
| Baseline Series X 4K (`RAYS=1`, Metal 3) | 2226×1252 → 3840×2160 | 13.8–14.5 | — | 67–77 ms |
| `m4max-seriesx` at 4K (`WINMAC_OUTPUT=3840x2160 WINMAC_VIRTUAL_4K_UI=0`) | 2226×1252 → 3840×2160 | 21.4–23.3 (19–21 driving) | — (FG off measured) | 45–53 ms |
| `m4max-seriesx` default (1440p + Virtual 4K UI) | 1484×834 → 2560×1440 | 25.8–30.0 | 48.0–57.4 | 29–39 ms |
| `m4max-seriesx` at 1080p unlocked (`WINMAC_OUTPUT=1920x1080 WINMAC_FRAME_RATE=60`) | 1120×624 → 1920×1080 | 31.3–39.2 | 60+ | 25–32 ms |

If distant trees or buildings blink for a frame on Apple family 9 (M3/M4), put `WINMAC_WAIT_FOR_CULL=1` in front of the command.

### Experimental M1 and M2 profile

Rebuild the Metal bridge, then start with

```sh
WINMAC_APPLE78=1 tools/macos/repro-native.sh "/path/to/<title executable>.exe"
```

On Apple GPU families 7 and 8 this sets 1280×720 output and disables Retina
drawing. Explicit `WINMAC_OUTPUT` and `WINMAC_METAL_RETINA` values win.
Render quality, frame generation and memory settings keep their usual
defaults. A new output size may need several starts to warm the shader cache.
The profile is off by default. Other families and unavailable probes leave
the launcher defaults unchanged. Omit `WINMAC_APPLE78` to turn it off.

For single uncounted dispatches, `WINMAC_METAL_DIRECT_INDIRECT_COMPUTE=3` fences after explicit barriers only. Use mode 2 if the producer can write arguments without a barrier.

`WINMAC_METAL_DIRECT_INDIRECT_COMPUTE=5` is mode 1, but the first indirect dispatch behind a `WINMAC_DRAIN_BEFORE` commit (by default the meshlet cull, whose stale arguments make far scenery blink) still goes through the clamp. For the GPU time the clamp of every dispatch costs (`0`, the launcher's default). In play on Apple family 9 (base M4, 16 GB, one tester, one run each: on, off, on): 23.1, 23.2 and 23.5 fps, so no clear gain; the GPU time of one scene fell by 1 to 2 ms at most, which is within the noise. Blinking was not checked. In a test on Apple family 10 (M5 Pro) 400 small dispatches in a test took 0.7 to 1.1 ms with it and 5.4 to 7.0 ms with `0`. The dispatches it runs directly are not capped: a record the title filled with garbage is the GPU's to run.

On M2 the profile sets `WINMAC_METAL_DIRECT_INDIRECT_COMPUTE=4`.
It keeps the mode 2 fence after a barrier. On a pipeline change it skips
the fence only when consecutive single-record indirect dispatches read
the same argument buffer. This assumes the title marks any intervening
write to that buffer with a barrier. Return to `2` if objects disappear,
lighting flickers or the GPU reports an error.

With `WINMAC_METAL_CPU_TIMES=1`, the five-second indirect dispatch report
includes the number of encoder splits caused solely by a pipeline switch.
A split after an explicit barrier counts toward the total only, even if
the pipeline also changed.

### Single-record indirect arguments

Set `WINMAC_METAL_SINGLE_CLAMP=1` to let one lane clamp a single indirect record without
the shared cost array and two threadgroup barriers. The default is off. Counted jobs
with a zero count still write an empty record. Jobs with multiple records keep the
original path. Only commands that go through the clamp kernel benefit.

### Output size (`WINMAC_OUTPUT`)

The bridge keeps the temporal scaler the upscale last had made (sizes, formats and flags) beside
the shader cache, in `temporal-scaler.key`, and the next start makes the same one in the background
at its first present, while the menus show. The first upscale in the world then takes it (the log says
`reusing prewarmed MetalFX temporal scaler`) and does not wait for its making with the submit lock held.
A first use that comes while it is still being made waits for the rest of it. A key that no longer fits
(another output or render size) is not used: the upscale makes its own, as before, and that one is kept
for the next start. A first start, and a start with `WINMAC_METAL_CACHE=0`, have no key.

`WINMAC_METALFX_PREWARM=1120x624,1920x1080` (render size, output size) makes that scaler instead of the
remembered one, for the usual fixed-size RGBA16Float, Depth32Float_Stencil8 and RG16Float inputs with no
extra flags. `WINMAC_METALFX_PREWARM=0` makes none in the background. Compare the first temporal frame and
earlier menu frames with `WINMAC_METAL_HITCH_MS=1` on repeated warm-cache starts.

`WINMAC_OUTPUT=<width>x<height>` makes the title's output that size, one of its display modes; on the Series S profile at most 1920x1080 (its back buffers hold no more). Sizes that are not 16:9 go another way (below) and are not held to that: 2304x1440 runs on Series S. At 1280×720 output, Balanced renders at 736×416 on the supported build. It is the way to run `RAYS=compute` faster:

```bash
RAYS=compute WINMAC_OUTPUT=1280x720 tools/macos/repro-native.sh "/path/to/<title executable>.exe"
```

| `RAYS=compute WINMAC_UPSCALER_MODE=quality`, 24 GB M5 Pro, night, standing, frame generation off | fps (lowest 5 s window) | GPU ms |
|---|---|---|
| 1280x720 output, 853x480 rendered (two warm runs) | 24.6 (24.4), 24.4 (24.1) | 40 |
| 1920x1080 output, 1280x720 rendered (the title's own; three runs) | 18.5 on average (16.2) | 53 |

A size that is not 16:9 (640..=7680 by 360..=4320, `crates/winmac-ultrawide`) suits Mac screens. Full screen on a MacBook with a camera notch keeps to the area below it, which is 16:10 on every notched model, and the M1 MacBook Air and the 13-inch MacBook Pro have 16:10 panels, so a 16:10 output such as `WINMAC_OUTPUT=1920x1200` fills each of them with the picture fit on (`WINMAC_METAL_ASPECT_16_9`, below), where 1920x1080 leaves bars above and below. The full-screen drawable is the size in points with `WINMAC_METAL_RETINA=0`, in pixels with `1`:

| Mac (M1 to M5) | Panel | Default "looks like" | Full screen below the camera, points (pixels) | Output that fills it |
|---|---|---|---|---|
| MacBook Air 13" (M1), MacBook Pro 13" (M1, M2) | 2560x1600 | 1440x900 | 1440x900 (2880x1800), no notch | 1920x1200, 1440x900 |
| MacBook Air 13" (M2 to M5) | 2560x1664 | 1470x956 | 1470x918 (2940x1836) | 1920x1200, 1470x918 |
| MacBook Air 15" (M2 to M5) | 2880x1864 | 1710x1107 | about 1710x1069 | 1920x1200, 1710x1068 |
| MacBook Pro 14" (M1 Pro and later) | 3024x1964 | 1512x982 | 1512x945 (3024x1890) | 1920x1200, 1512x945 |
| MacBook Pro 16" (M1 Pro and later) | 3456x2234 | 1728x1117 | 1728x1080 (3456x2160) | 1920x1200, 1728x1080 |
| iMac 24" (M1, M3, M4) | 4480x2520 | 2240x1260 | 2240x1260, no notch | the title's own 1920x1080 |

Another "looks like" size moves the drawable with it (1710x1112 on the 13-inch Air gives 1710x1074 below the camera); a 16:10 output then leaves at most a few pixels of bar. Measured on a 16 GB M5 MacBook Air 13" at 1710x1112: `WINMAC_OUTPUT=1470x918`, full screen, `WINMAC_METAL_RETINA=0`, drew 1710x1074 with 3-pixel bars above and below (`tools/macos/tests/picture-viewport.sh` holds every row). An external display is fitted the same way, in the output's shape.

**`WINMAC_SERIES_S_POOLS=fit`** *(default off; Series S profile)*: at a size the title does not have itself, the Series S profile gets the Series X profile's two render pools, 2199 MB for render targets and 710 MB of pages, instead of its own 1277 and 297. That is about 1.3 GB more, also at 1728x1080 or 1470x918, whose output is smaller than 1920x1080. `fit` grows Series S's own pools with the output or with the menus' picture, whichever grows more, and an eighth on top: 1597 and 371 MB at 16:10 up to 1920x1200, about 0.9 GB less than without. At 2560x1440 and up almost nothing changes, and with `WINMAC_RENDER_SCALE` or `WINMAC_RENDER_SIZE` set nothing does. The sizes are worked out, not tried on any Apple family: a pool that is too small stops the title at the start or in its first minutes (`0x80000003`); then leave the switch off.

The first starts at a new size translate shaders again (about 4,200 programs over two starts at 1280x720 here). The first of them stopped by itself about a minute into play: the title's own hang check, which ends the title when frames stall that long while shaders are translated. Start it again; `WINMAC_NO_HANG_WATCHDOG=1` turns that check off.

It changes the title's code at load (`crates/winmac-loader/src/resolution.rs`), at places built in for the supported build, or named by a **title profile**'s `[resolution]` in their place (`docs/asset-policy.md`). Every place is compared before anything is written: on another build the run says `resolution not applied` and the title keeps its own size. The section, every offset an RVA in the executable and every `bytes` what is there in your copy:

```toml
[resolution]
# The block that hands the saved output size to the screen size: 61 bytes of
# mov ecx,[rip+d] / mov eax,[rsi+w] / cmp / jne / mov edx,[rsi+h] / call setter / jmp /
# mov edi,[rsi+h] / mov ebp,[rip+d] / mov ecx,eax / mov edx,edi / call setter /
# cmp ebp,edi / je / mov cl,1 / call (the height changed).
output = { rva = 0x..., bytes = [...] }
pool_check = { rva = 0x..., bytes = [0x48, 0x3d, ..., 0x76, 0x01, 0xcc] }  # cmp rax, imm32 ; jbe +1 ; int3
divide = { rva = 0x..., bytes = [0xf7, 0xb7, ...] }                        # div dword [rdi + disp32]
padding = { rva = 0x..., bytes = [0xcc, ...] }                             # 15 or more int3 of padding
modes = [[1280, 720], [1664, 936], [1920, 1080]]                           # the title's display modes
```

The run checks that each place holds those instructions and compares every byte before it writes any; one that differs leaves the title as it is (`resolution not applied`, with the reason). The start-up lines say which profile was read (`title profile`) and what came of it (`resolution on: the title's output is 1280x720`).

### Upscaler routing and render scale (`WINMAC_UPSCALER`, `WINMAC_RENDER_SCALE`, `WINMAC_RENDER_SIZE`)

All three switches are off by default and apply pure in-place x86-64 guest patches at load time (`crates/winmac-loader/src/upscaler.rs`), so they work identically under both Rosetta and native ARM64/ARM64EC Wine:

- **`WINMAC_UPSCALER=fsr|metalfx|ffx|fidelityfx|own|title`** *(numeric aliases `7|6`; default off)*: Forces both copies of the title's upscaler picker to return type `6` (`own`/`title`, the title's own upscaler) or type `7` (`fsr`/`metalfx`/`ffx`/`fidelityfx`). The Series X profile takes `WINMAC_UPSCALER=metalfx` by default from `play-main-mac.sh` and WinMac.app (played on Apple family 10 at 2560×1440; `WINMAC_UPSCALER=own` gives the title's own upscaler back, and with it no FSR 4 or frame generation). There `metalfx` (or `fsr` / `7`) routes upscaling through WinMac's FidelityFX / MetalFX path (`WINMAC_FIDELITYFX_METALFX`); if neither `WINMAC_RENDER_SCALE` nor `WINMAC_RENDER_SIZE` is set, a render scale is automatically derived from `WINMAC_UPSCALER_MODE` (`quality` = `0.67`, `balanced` = `0.58`, `performance` = `0.50`, or `44%..99%`, defaulting to `0.67`) so the title does not assert at `1.0x` on init. With a 16:10 or ultrawide `WINMAC_OUTPUT` (such as `1728x1080`) the title takes its own upscaler, and MetalFX frame generation, which starts from the FidelityFX path, stays off; `metalfx` brings both back (Series S profile, `1728x1080`, Apple family 10). Not measured on other Apple families.
- **`WINMAC_RENDER_SCALE=<0.2..2.0>`** *(default off)*: Sets an explicit render-scale multiplier for both the title's own upscaler and the FidelityFX path (scales above `1.0` lift the 1.0 upper clamp on the title's own path; render dimensions are capped at 3840×2160). When active, it takes precedence over `WINMAC_UPSCALER_MODE`. Not measured on any Apple family yet.
- **`WINMAC_RENDER_SIZE=<w>x<h>`** *(default off)*: Computes the exact scale for `<w>x<h>` relative to `WINMAC_OUTPUT` (requires `WINMAC_OUTPUT` and wins if both `WINMAC_RENDER_SIZE` and `WINMAC_RENDER_SCALE` are set). Not measured on any Apple family yet.

When `WINMAC_UPSCALER` or a custom render scale is applied without `WINMAC_OUTPUT`, the upscaler's divide-by-zero guard from `[resolution]` is installed automatically so lower render scales (such as `0.5` at 4K) cannot trap. Site offsets can be overridden via an optional `[upscaler]` section in a title profile (`picker`, `picker_copy`, `own_scale`, `own_scale_max`, `own_scale_clamp`, `ffx_scale`).

### Virtual-4K UI scaling (`WINMAC_VIRTUAL_4K_UI`)

- **`WINMAC_VIRTUAL_4K_UI=1`** *(default: on with the Series X profile, off with Series S; `0` turns it off)*: When `WINMAC_OUTPUT` sets a non-4K display mode (such as `2560x1440` or `1920x1080`), applies an atomic 14-site in-place x86-64 guest patch (`crates/winmac-loader/src/virtual_ui.rs`) that keeps Scaleform UI layout in virtual 3840×2160, rescales `Movie::SetViewport` into the physical output size (`Viewport::Scale = 3840.0 / width`), and converts pause-map cursor, hit-testing, world-unproject, and GPU picking coordinates between virtual 4K and physical output pixels. Works identically under both Rosetta and native ARM64/ARM64EC Wine. Site offsets can be overridden via an optional `[virtual_ui]` section in a title profile. Checked on Apple family 10 (M5 Pro) with Series X at 2560×1440; not checked on other families.

**After adding replacement shaders, build WinMac again.** Shader sources (`<hash>.<stage>.hlsl`) in the folder `WINMAC_SHADERS_DIR` names are compiled only when WinMac is built, into `target/shader-replace`. Run `./setup.sh` again (finished steps are skipped) or `tools/macos/winmac.sh --version`, then start the game. A folder of compiled replacements (`.dxil` with their `.views` files) named by `WINMAC_SHADER_REPLACE_DIR` needs no build; give it as a `Z:\...` path, and name the programs to replace with `WINMAC_SHADER_REPLACE=<hash>,<hash>,...` (the launcher lists them by itself only from `shaders/replace`).

---

## 4. Mouse and keyboard

| Variable | Default | Effect |
|---|---|---|
| `WINMAC_KEYMAP` | `pc` | `legacy` brings back the older keyboard table |
| `WINMAC_MOUSE_PAD` | on | `0` turns mouse look off |
| `WINMAC_MOUSE_SENS`, `WINMAC_MOUSE_DEADZONE` | | Mouse look speed and dead zone |
| `WINMAC_STEER_RAMP` | on | A / D steering ramps to full lock in about 110 ms; `0` is instant |
| `WINMAC_STICK_DEADZONE` | `0.15` | A pad's stick dead zone |
| `WINMAC_PAD_RUMBLE` | `0` | `1` turns XInput rumble on |
| `WINMAC_PROMPTS` | `auto` with native DualSense input on Metal unless using Xbox layout | `playstation` for fixed symbols or `auto` for live keyboard, PlayStation and Xbox prompts on the supported build. Legacy `switch` selects Nintendo and `0` follows the keyboard fallback. Use `xbox` for original icons |
| `WINMAC_DUALSENSE` | `0` | `1` reads one DualSense via Apple GameController while present (native Metal only) |
| `WINMAC_DUALSENSE_FEEDBACK` | `1` | With native DualSense, `0` disables grip vibration and all trigger effects |
| `WINMAC_DUALSENSE_SPLIT` | `0` | Send low-frequency rumble to the left grip and high-frequency rumble to the right when both are available |
| `WINMAC_DUALSENSE_PULSES` | `0` | Preserve short grip vibrations between polls and during player startup. See [DualSense diagnostics](macos.md#dualsense-diagnostics) |
| `WINMAC_DUALSENSE_NOTCH` | `0` | `1` enables [experimental vehicle resistance on R2](macos.md#optional-vehicle-resistance-on-r2) with native DualSense feedback on the supported Series build |
| `WINMAC_DUALSENSE_SPEED_LIMITER` | `0` | With the notch enabled, `1` permits the [adaptive speed limiter](macos.md#optional-adaptive-speed-limiter) and its F10 switch. Changes driving controls. |
| `WINMAC_DUALSENSE_BRAKE` | `0` | With `WINMAC_DUALSENSE_NOTCH=1`, `1` enables the same stop on L2 for the [known heavy-brake effect](macos.md#optional-brake-resistance-on-l2) |
| `WINMAC_DUALSENSE_EFFECTS` | `0` | With the notch observer, enable game light and both triggers. With brake support, also recognize the second brake pattern. |
| `WINMAC_DUALSENSE_EARLY_BRAKE` | `0` | With notch, brake and effects enabled, [prepare L2 during the transition from throttle to braking](macos.md#optional-brake-resistance-on-l2). Experimental. |
| `WINMAC_DUALSENSE_BRAKE_RETRY` | `1` with early braking | Allows repeated short L2 pulls, a longer coast after sustained throttle and a second pair of brake curves. Set `0` for the original timing. Has no effect without early braking. [Check reverse transitions](macos.md#optional-brake-resistance-on-l2). |
| `WINMAC_DUALSENSE_USB_VOLUME` | `0` | `1` allows [temporary volume adjustment](macos.md#temporary-usb-volume) on a single compatible wired controller. |
| `WINMAC_DUALSENSE_USB_DETAIL` | `2` | `0` leaves samples unchanged. `1` (Standard) lifts quiet USB effects by up to 2.5×. `2` (Strong) raises this to 6× and rejoins Standard at 25% peak. Both grips share a peak follower with immediate attack and 40 ms decay. USB strength applies afterward. Ordinary rumble and triggers are independent. |
| `WINMAC_DUALSENSE_AUDIO` | `0` | Install the PadHaptics observer and default to USB playback. Muted or unavailable output falls back to ordinary vibration. |
| `WINMAC_DUALSENSE_MAP` | `0` | Enable the map camera callback and default to map gestures. |
| `WINMAC_DUALSENSE_TRACE` | `0` | Log per-second request counts and peak motor levels during feedback. See [DualSense diagnostics](macos.md#dualsense-diagnostics) |
| `WINMAC_DUALSENSE_LIGHT` | unset | With native DualSense, an optional six-digit RGB color, e.g. `2864ff` |
| `WINMAC_DUALSENSE_SWIPES` | `0` | With native DualSense, `1` sends D-pad presses for directional swipes |
| `WINMAC_DUALSENSE_GRIP` | `10` | Grip strength from 0 to 10 |
| `WINMAC_DUALSENSE_TRIGGER` | `10` | Trigger vibration from 0 to 10 |
| `WINMAC_DUALSENSE_BOOST` | `0` | Soft grip boost, 0 off, 1 light, 2 medium, 3 high |
| `WINMAC_DUALSENSE_RESISTANCE` | `20` | Vehicle stop strength, 0 off or 10 through 40 in steps of 5 percent |
| `WINMAC_DUALSENSE_ADAPTIVE` | `5` with effects, otherwise `0` | Outside-vehicle resistance from 0 to 10 |
| `WINMAC_DUALSENSE_LIGHT_MODE` | see below | 0 system, 1 game, 2 custom RGB, 3 off, 4 blue, 5 red, 6 amber, 7 white |
| `WINMAC_DUALSENSE_TOUCHPAD` | see below | 0 click, 1 map, 2 D-pad swipes, 3 both. Click always works. |
| `WINMAC_DUALSENSE_AUDIO_MODE` | `2` with audio | 0 off, 1 trace, 2 USB playback. Requires the audio observer. Invalid values select trace only. |
| `WINMAC_DUALSENSE_GAIN` | `10` | USB strength from 0 to 10 |
| `WINMAC_DUALSENSE_SPEAKER` | `0` | Enable the [wired trial](macos.md#wired-controller-speaker-trial) and its F10 controls. Trace reports controller sends and separate levels for the controller mix and scanner. |
| `WINMAC_DUALSENSE_CONTROLLER_SPEAKER` | `1` in the trial | Master switch for the wired speaker copy and test notes. |
| `WINMAC_DUALSENSE_SCANNER` | `1` in the trial | 0 disables only the scanner, 1 selects dispatch, 2 selects environmental radio and 3 selects automatic switching. |
| `WINMAC_DUALSENSE_SPEAKER_LEVEL` | `3` | Speaker copy gain from 0 to 10. Independent of haptic enhancement. |

Left click is the right trigger and right click the left trigger, each a full press.

---

## 5. Memory

| Mac | What to do |
|---|---|
| 16 GB | `WINMAC_SET=16gb` (reads `tools/macos/sets/16gb.txt`: unused textures given up near the device's working set with `WINMAC_METAL_GOVERNOR=1`, shader containers kept on disk) |
| 24 GB | Nothing; the launcher sets a Metal budget of 45 % of memory and logs memory every 5 s |
| 32 GB | Nothing; as 24 GB |
| 48 GB and more | Nothing. If runs slow down partway, see [SLOW-RUNS.md](SLOW-RUNS.md) for the wire limit |

If memory is tight or textures turn to coloured noise:

| Variable | Effect |
|---|---|
| `WINMAC_METAL_TEX_MIP_DROP=0..3` | Leaves out the finest levels of large textures (saves memory, less sharp). Default 0 |
| `WINMAC_METAL_BLIT_SCRATCH=1` | Experimental, off by default. Skip the CPU clear between allocation and paired GPU copies for block-compressed formats and depth planes. Set to 0 if those copies show artifacts. |
| `WINMAC_METAL_ALIAS_MOST=1` | Off by default. For 16-pixel coloured squares on glass: render targets share memory only where the game has nine tenths of the smaller one inside the other; without it one common page is enough. An earlier project's layout took about 200 MiB more with this rule. Not measured here on any Apple family. If the squares stay, `WINMAC_METAL_ALIAS_SHARE=0` (about 1 GiB more) shows whether sharing is the cause |
| `WINMAC_METAL_BUDGET_GB=<n>` | Above this the device gives empty heaps back at once |
| `WINMAC_METAL_GOVERNOR=1` | Frees unused textures and trims idle upload/readback/rect staging buffer pools down to warm floors when the device nears its working set, and refuses a settings change that resets the frame with less than 1.5 GiB of room. The `16gb` set turns it on (`0` turns it off). Its line once a minute says how much of the use is outside the residency set: that part is counted, and no pass can free it |
| `WINMAC_IDLE_TEXTURE_MEMORY=<seconds>` | Off by default; try `60`. Gives back texture memory that nothing has used for that long, a little at a time: entries of the unpacked-read cache (`WINMAC_DSTORAGE_MEMCACHE`), which otherwise stay until the cache is full, and free staging chunks of texture uploads (up to 272 MiB after a burst) down to 18 MiB, and textures no resource slot names, which otherwise stay up to 256 MiB. What is needed again is made again. A line a minute (`idle texture memory`) says what went. Not measured on any Mac |
| `WINMAC_STAGE_CLASSES=1` | Off by default. Uploads of streamed textures between 64 KiB and 8 MiB go through memory that is used again (power-of-two sizes, at most 16 MiB kept of each of six), in place of a new, cleared Metal buffer each. Less processor work while textures stream in; with `WINMAC_METAL_MEMLOG=1` a line says how many were used again and made. Not measured on any Mac |
| `WINMAC_ELASTIC_CUT_MB=<n>` | With the governor on and the device over its target, the title's streaming pool is made smaller by at most this much (default 512 MiB), and after each 256 MiB the device's use is read again: when it fell by less than a quarter of that, the pool grows back and is left alone for 1,800 frames. Before, it was cut down to what the title was using, and on 16 GB Macs that freed next to nothing and starved the title (missing textures, frames of seconds, #331). `WINMAC_ELASTIC_STREAM_BUDGET=0` turns the cuts off. Every Apple family; not measured on a 16 GB Mac yet |
| `WINMAC_METAL_BUF_HEAP_MB=<32..256>` | Size of each shared Metal buffer heap in MiB (launcher: 32, and 256 on Apple family 9, M3 and M4, as before v0.1.16, see `WINMAC_MTL4_ALIAS_VISIBILITY`; `16gb` set: 64; 256 without either). A frame waits while macOS wires a new heap, about 46 ms for 256 MiB and 4 ms for 32 on an M5 Pro. Smaller heaps empty and return to macOS sooner when pager steps or idle staging chunks are released |
| `WINMAC_TRIM_DEFER=1` | Experimental, off by default. With mip handles on the card, defer the submission-time cache check if the store is busy. After three consecutive deferrals the next check waits for the lock. Releasing a texture still enforces the cache limit. |

---

## 6. Picture and speed

| Variable | Default | Effect |
|---|---|---|
| `WINMAC_FIDELITYFX_METALFX` | `temporal` | `spatial`, `bilinear`, or `0` for the title's own upscaler |
| `WINMAC_FSR4` | off; WinMac.app: on once installed (M1 to M4 too, where it costs more GPU time) | `1`: AMD's FSR 4 upscales in MetalFX temporal's place, which keeps thin things such as wires whole in motion. Optional: WinMac.app's **Setup → FSR 4 upscaler → Install FSR 4**, or `sh tools/macos/fsr4/install.sh`, sets it up once ([tools/macos/fsr4/README.md](../tools/macos/fsr4/README.md)). Frame generation works with it as with MetalFX temporal. Needs 1920×1080 output |
| `WINMAC_FSR4_MODE` | `lite` | The FSR 4 model: `lite` (4.1.2 INT8 Lite), `lite-pixfix` (Lite with the port's pixelization fix), `full` (the 4.1.1 model), `full-exact` (the same with exact math), `full-lossy` (the 4.1.1 model on fewer frames), and with the port's v4.7 release `lite-rg` and `full-rg` (Lite and the 4.1.1 model on the port's reduced grid, which is lossy and not yet played here). The full models cost more GPU time |
| `WINMAC_FSR4_KERNELS` | (empty) | On M3 and M4 (Apple family 9) FSR 4 runs WinMac's version of the port's simdgroup kernels: the same output byte for byte in less GPU time (`full` 5.89 to 5.05 ms, measured on an M4 Pro with 16 GPU cores only). `port` runs the port's own; `winmac` runs these on M1 and M2 (families 7 and 8) too, where they are not measured. M5 uses neither |
| `WINMAC_METALFX_FG` | `1` | MetalFX frame generation; `0` off |
| `WINMAC_METALFX_FG_SPACING` | `1` on Apple family 10 (M5), `0` on other GPUs | Targets half the smoothed render interval, with feedback from actual drawable presentation times. Feedback starts at 46 ms per rendered frame and stops below 42 ms. When the GPU needs less than 85% of the interval, spacing is left out for 30 frames, about once a minute, and stays off if the frames then come faster: before, its own delay could hold 35 ms frames at 50 ms. Requests stay within 4–35 ms. A longer delay may increase latency or expose interpolation artifacts. `0` goes back to the fixed delay. On an M4 Max (#250) it held pacing at 50 ms / 20 fps, so other GPUs keep it off unless it is set to `1`. |
| `WINMAC_METAL_DRAWABLE` | the window's size | `game`: the window's drawable has no more pixels than the game's picture, and macOS scales it to the window. For full screen on a 4K display with a smaller output size (#453, reported on Apple family 10; not measured here). The picture and the frame-rate display may look softer. `<W>x<H>` forces a size. |
| `WINMAC_METALFX_FG_FALLBACK` | off | Set `1` to use the first drawable for the rendered frame when the second request fails during frame generation. This skips interpolation for that pair and lets the normal single-frame path refresh history. It does not shorten the wait for the second drawable. |
| `WINMAC_METALFX_FG_PASS_CAPTURE` | off | Set `1` to track render passes (`>= 640×360`) writing `Depth32Float[_Stencil8]` and `RG16Float` motion-vector targets so MetalFX Frame Generation (`WINMAC_METALFX_FG=1`) can run even when the title does not invoke FidelityFX (`K_TEMPORAL_UPSCALE`), such as RAGE `type 6`. Snapshots targets ahead of any overwriting pass (or during `present()` when intact). Distinct from `WINMAC_METALFX_FG_FALLBACK`. Not measured on any Apple family yet. |
| `WINMAC_METALFX_FG_REVERSE_Z` | auto | Optional `0` or `1` override for the reverse-Z depth convention inferred by `WINMAC_METALFX_FG_PASS_CAPTURE=1`. Pairs with `WINMAC_METALFX_FG_MV_SCALE` (`sx,sy`) if motion-vector scaling needs tuning. Not measured on any Apple family yet. |
| `WINMAC_METALFX_FG_PROJECT` | `1` | [Motion projection](#projected-frames) for the frame between two rendered pictures. Apple family 10 GPUs only: other GPUs keep MetalFX interpolation whatever this is set to. Requires frame generation. `0` goes back to MetalFX interpolation. |
| `WINMAC_METALFX_FG_SCENE` | `1` with `WINMAC_HDR=1`, else `0` | Projected HDR10 frames with a [separate HUD](#hdr10-with-a-separate-hud), so the HUD does not flicker. Requires Apple family 10 and the Metal 4 presenter; played on an M5 Pro only. `0` turns it off. |
| `WINMAC_METALFX_FG_SHADOWS` | off | The checks for shadows that stay with a car, which HDR10 frames with a [separate HUD](#hdr10-with-a-separate-hud) always get, in other generated frames of `WINMAC_METALFX_FG_SETTLE`. `1`: in HDR10 frames that have the HUD in them, where the shadow otherwise moves with the road in every generated frame. `all`: in SDR too. In drawn test scenes `all` cut the wrong pixels at a shadow by half or more and made far road markings slightly softer. It adds GPU time to those frames. Not measured or played on any Apple family. |
| `WINMAC_METALFX_FG_SETTLE` | `1` | Apple family 10 only, with `WINMAC_METALFX_FG_PROJECT=1` on the Metal 4 presenter; other GPUs keep MetalFX. Every generated frame is made by one step that checks each motion against both rendered frames, in place of MetalFX interpolation, projection and the colour guard: far less tearing in the shadow under the car, at poles and at overhead wires. The road behind the car is taken from the picture that shows it, in the light of its place, so the pale outline of the car's shadow at the bottom edge is gone lane lines reach the bumper, and no ring in the shape of the car stands on the road. The title darkens the picture towards its edges, more so at speed; that is measured in every frame and evened out. GPU time a generated frame, in one drive on an M5 Pro: about 2.2 ms against 3.3 of MetalFX (and 0.45 of projection, which made a quarter of the frames, the slow ones). The car's shadow on dirt can still break up, and at very high speed a faint cut can show near the bottom edge. `0` goes back; `swap`: 8 s with it, marked by a green dot at the top middle, and 8 s without, to compare. |
| `WINMAC_METALFX_FG_BEHIND` | `0` | With `WINMAC_METALFX_FG_SETTLE=1`: `1` takes what a passing person, pole or car covers in one of the two rendered pictures from the other one, as it is. Without it the strips right behind and before something that moves are a mix of the two. The road around the player's car hardly changes. Compared as ordinary code on drawn scenes; not tried in the title and not measured on any Apple family. |
| `WINMAC_METALFX_FG_FLOW_DIV` | `2` | With `WINMAC_METALFX_FG_SETTLE=1`: `4` looks for the optical flow in pictures a quarter of the output's width in place of half, and in three sizes of them, not six. The flow speaks where next to nothing moves and the two rendered pictures still disagree (smoke, wires), for reflections in frames whose HUD is apart, and for hard cuts. It took 1.07 ms a generated frame at 2304x1440 on an M5 Pro, 0.35 with `4`. |
| `WINMAC_METALFX_FG_KEEP_FLOW` | off | `1` keeps what the motion search of `WINMAC_METALFX_FG_SETTLE` made for the newer picture (its small grey copies and brightness counts), because that picture is the older one of the next generated frame. The result is the same. Only straight after a generated frame; after a gap, a cut or a new size both are made again. Not measured on any Apple family. |
| `WINMAC_METALFX_FG_UI_SPLIT` | off (on with `WINMAC_METALFX_FG_PROJECT=1`) | Opt-in, macOS 26+. Not measured per Apple family: on M5 (family 10) an FG-on run with it on by default was 0.8 fps slower, and each frame the HUD pass is not found restarts the interpolator's history. Decouples single-plane HUD composite splitting from `WINMAC_METALFX_FG_PROJECT` so native `MTLFXFrameInterpolator` receives a clean pre-UI `colorTexture` and post-UI `uiTexture` (`uiTextureComposited = YES`) on all Apple Silicon GPUs when the title blends its HUD onto the backbuffer in a final single-quad pass. Set `1` to enable (always on when `WINMAC_METALFX_FG_PROJECT=1`). |
| `WINMAC_METALFX_FG_CLEAN` | `1` | Motion-vector clean-up for frame generation |
| `WINMAC_METALFX_FG_TILED` | off | Set to `1` to share depth and motion validity across each 16×16 frame generation group. Helps when many vectors need repair. Can cost more when all are valid. Compare both paths with `swift tools/macos/tests/FrameMotion.swift --benchmark`. |
| `WINMAC_METALFX_FG_SAFE_MATH` | off | `1` preserves non-finite checks in the frame generation depth and motion snapshot shaders. Motion cleanup still follows `WINMAC_METALFX_FG_CLEAN`. |
| `WINMAC_METALFX_FG_PRESERVE` | `1` | With motion clean-up on, keep valid motion at vehicle edges and repair invalid vectors. Set `0` to widen foreground motion by one pixel. |
| `WINMAC_METALFX_FG_EDGE` | `1` | With projection and the colour guard enabled, repairs the slow side of a depth and motion boundary during fast-motion MetalFX fallback. Checks that the two motion-adjusted samples agree before replacing a generated pixel. |
| `WINMAC_METALFX_FG_GUARD` | `1` | Reduce seams and duplicate outlines in generated frames when both rendered frames agree. It compares the strongest colour channel and leaves alone what the motion explains, so the light of tail lamps on the road is no longer torn while driving, and passing lamps, windows and signs are not broken up. Checked on saved frames of a night drive on Apple family 10 (M5 Pro): 0.34 ms of GPU time a frame against 0.16 before. `old`: the guard before, by brightness only. `0` disables it, if fast-moving detail looks soft. |
| `WINMAC_METALFX_FG_HITCH_SKIP` | off | `1` bails out of real-frame pacing hold on moderate hitches (`>1.35×` EMA and `>50 ms`) and skips interpolation on severe hitches (`>2×` EMA and `>80 ms`) so slow frames do not compound into multi-frame stalls |
| `WINMAC_METAL_AMBIENT_RECIP` | on for estimated lighting | `1` computes the estimated lighting weights with reciprocals. Keeps all samples, with small rounding changes. Applies only to `WINMAC_AMBIENT=estimate`. |
| `WINMAC_METAL_AMBIENT_SHADE` | on for estimated lighting | `1` reuses reciprocals in the full-resolution estimated light pass. Keeps all 12 occlusion samples. Can be combined with `WINMAC_METAL_AMBIENT_RECIP`. |
| `WINMAC_METAL_AMBIENT_UNROLL_AO` | off | `1` unrolls all 12 occlusion samples using runtime spiral parameters (takes precedence over WINMAC_METAL_AMBIENT_OCCLUSION_UNROLL) to preserve texel selection. Compare output and timing with `sh tools/metal/ambient/run.sh ao-cached` or `ao` without cached depth. |
| `WINMAC_METAL_AMBIENT_LARGE_GROUPS` | on for estimated lighting | `0` restores 8×8 groups. The launcher uses 32×32 groups for native estimated shading when the pipeline supports 1,024 threads. Falls back to 8×8. |
| `WINMAC_METAL_AMBIENT_DEPTH_CACHE` | on for estimated lighting on native Metal | Set `0` to disable. Saves the 160×90 gather depths in a 56.25 KiB GPU buffer for the immediately following estimated lighting pass. Reuse requires the same depth texture and constants. Compiles two additional pipelines on first use and falls back to the original paths if unavailable. |
| `WINMAC_METAL_AMBIENT_CACHED_GROUPS` | off | With `WINMAC_METAL_AMBIENT_DEPTH_CACHE=1`, set to `1` to use 16×48 groups for cached shading only, falling back to 8×8 if unsupported. Overrides `WINMAC_METAL_AMBIENT_LARGE_GROUPS` only for that pass. |
| `WINMAC_METAL_AMBIENT_OCCLUSION_UNROLL` | on for M2 Pro | Unroll the 12 occlusion samples in cached estimated lighting with `WINMAC_METAL_AMBIENT_SHADE=1`. Set `0` for the original loop or `1` to try it on other GPUs. Compare with `sh tools/metal/ambient/run.sh occlusion`. On M5 Pro this changed four packed pixels in one synthetic scene and slowed two of the four scenes. Leave it off there. |
| `WINMAC_METAL_AMBIENT_UNROLL` | on for estimated lighting | `0` restores the compiler default. The launcher asks Metal to unroll the estimated lighting gather loop six iterations at a time. Keeps all 2,304 cells per point. |
| `WINMAC_AMBIENT_NOISE_MOVES` | off | `1` gives the noise of the estimated light another pattern in every frame, so that the upscaler blends it away. Held still it shows as a fine pattern of dots in rooms and around what stands before a wall (seen at 864x540) |
| `WINMAC_METAL_AMBIENT_SMOOTH` | off | `1`, Metal 4 path: the shade of the estimated light is worked out first and smoothed over 5x5 points of the same surface. Its noise is otherwise blended away over the frames only, so the shade behind and under cars that move is grainy |
| `WINMAC_AUDIO_STEADY` | on for native Metal | Retry a full spatial audio buffer at 1 ms intervals for up to 40 ms. Set `0` to return the error immediately. |
| `WINMAC_AUDIO_PRIORITY` | on for native Metal | The title's mixer thread on macOS's real-time policy and the audio decoder threads at high priority. With `WINMAC_PROCESS_PRIORITY` it keeps the mixer at its 187.5 blocks a second while other programs load every core. `0` turns it off; `WINMAC_AUDIO_RT=0` keeps the mixer off the real-time policy. |
| `WINMAC_PROCESS_PRIORITY` | on for native Metal | The process above normal priority and out of the efficiency mode, so other programs' work does not hold its threads back. `0` turns it off. |
| `WINMAC_FAULT_PRIORITY` | off | Rosetta hands every page fault of the process to one thread of its own, which macOS ranks below the title's job threads: a write to memory WinMac guards can then wait until one of those gives its core up. `1`: that thread runs ahead of them. Measured on a MacBook Air M5 only, beside 14 busy threads and not in the title: most such writes take 25 µs either way, but at the ranks the title asks for one in a hundred waited 35 to 54 ms, 216 ms at most; with the switch the longest was 0.3 ms. Unset or `0` leaves the thread as macOS ranks it. Without Rosetta it does nothing. `tools/macos/tests/fault-priority.sh` shows the difference on your Mac. |
| `WINMAC_THREAD_ORDER` | off | `1`: the title's job threads (13, which it asks to run ahead of nearly everything) and its recording threads run below its main and render threads and WinMac's submit thread, and the streaming and pipeline workers with them. For Macs with few fast cores, where the job threads otherwise take those and every frame waits. Keep `WINMAC_PROCESS_PRIORITY` on with it. Offline, in a stand-in for a busy frame (`a_busy_frame_takes` in `crates/winmac-gpu/src/metal/frame_cost.rs`) on a MacBook Air M5 (4 fast cores), frames took 73 ms instead of 81; not measured in the title yet. |
| `WINMAC_AUDIO_DIAG` | off | `1` logs mixer timing, opened spatial streams, full buffers, failures and maximum retry time. `mixer_hz` under 187 in an `audio diag` line means the title's mixer made fewer blocks than play in that time (heard as stutter). With the Wine built by `setup.sh`, a `winmac_coreaudio: stream ... ran dry` line says how often the output buffer had less than CoreAudio asked for. Run `python3 tools/macos/underrun-summary.py < run.log` to count reported underruns. Wine omits quiet intervals, so the report count cannot tell you how long the run lasted. |
| `WINMAC_XMA_CARRY` | off | For sounds that click in the middle or where they repeat. `1`: when an XMA context with an overlap buffer runs out of input, the title's next context of that sound goes on from it without a break, instead of starting from nothing after a stray 5.3 ms tail. It does something only if the title hands the buffer on: with `WINMAC_XMA_JOINS=1`, `went_on` in `XMA joins so far` counts it. Costs the last 5.3 ms (at 48 kHz) of a sound that is not gone on with. A new sound over a buffer that the title did not clear would start with up to 10.7 ms of the old one. Tested with a made sound only, not in the title or on any Apple family |
| `WINMAC_XMA_JOINS` | off | For sounds that click in the middle or where they repeat. `1` logs an `XMA join` line for the first 40 times the title goes on with a sound in another XMA context, or in the same one after stopping it, and `XMA joins so far` with the totals at most every 10 s. `handed_on` and `resumed` with `skipped_subframes=0` are joins that WinMac decodes from nothing: the sound drops out for up to 10.7 ms at 48 kHz, and `level` (of 32768) says how loud it was. `from_nothing` counts them, also with `WINMAC_XMA_CARRY=1`, where `went_on` counts those that were joined. `left_over` is a new sound over an old buffer, or a next piece with new input. Changes no sound; writes 40 bytes to the buffer that the console's decoder writes to. Tested with a made sound only, not in the title |
| `WINMAC_SLEEP_DIRECT` | on for native Metal | For sound that stutters while the CPU is busy. Wine yields before every `Sleep`, and on macOS a yield with every core busy can hold a thread back for a 10 ms scheduler quantum: the title's mixer paces its 5.33 ms blocks with `Sleep(2)`, which then took exactly 10 ms again and again. `1`: a timed `Sleep` of any of the title's threads waits without the yield, and `Sleep(0)` on its audio threads returns at once. `0`: Wine's own `Sleep`. `audio`: its audio threads only (the mixer's pacing thread is not one of them, so this was not enough). With 12 busy processes beside the game on an M5 Pro the mixer made 178 blocks a second on average (101.8 at worst) without it and 187.5 (186.0 at worst) with `1`. `WINMAC_FRAME_WAITS=1` shows the sleeps: `asked` and `latest ... over` |
| `WINMAC_SLEEP_PLAIN` | off | `1`: WinMac's own threads that look at something every few milliseconds (the pads, the hold on the world's detail) sleep without making a timer each time, and a frame that is already late does not give up its core on the way. Each timer was four requests to Wine's server a sleep; under Wine on Linux the four usual loops made about 1,800 requests a second without the switch and none with it, and Wine's server went from 3 % of a core to nothing. Meant to save processor time and heat. Not measured on a Mac yet |
| `WINMAC_COPY_DIRECT` | off | `1`: the title's `memcpy` and `memmove` calls of up to 2,048 bytes are done by WinMac instead of Wine's C runtime, which is slow for short ones. Same bytes. Longer copies stay Wine's. Meant to save processor time, and with it heat. No effect with the ARM64 Wine. The log's `title copies` line says that it is on. Not measured and not run on a Mac yet |
| `WINMAC_MATH_DIRECT` | off | `1`: the title's `sinf`, `cosf`, `atan2f` and `fmodf` are answered by WinMac instead of Wine's C library, with the same results to the bit. Meant to save processor time, and with it heat. Each is compared with Wine's on more than 40,000 numbers at the start (a few milliseconds), and one that differs stays Wine's; the log's `WINMAC_MATH_DIRECT` line says how many are used. Rosetta only. On a Linux PC a call took 6 to 8 ns instead of 12 to 21; not measured under Rosetta yet |
| `WINMAC_CLOCK_DIRECT` | off | `1`: the title's `QueryPerformanceCounter` reads the processor's time stamp counter, which Rosetta gives as the Mac's own clock, instead of calling into Wine. Meant to save processor time, and with it heat. At the start both clocks are compared, and where they don't go in step the title keeps Wine's (the log's `WINMAC_CLOCK_DIRECT` line says which). They are compared again every second, so the title's clock is right after the Mac slept. Rosetta only. Not measured and not run on a Mac yet |
| `WINMAC_AUDIO_OUTPUT_RT` | off | `1`: the thread that writes each 10 ms period to the output device goes on macOS's real-time policy, as the mixer is. Not measured to help yet |
| `WINMAC_AUDIO_CUSHION_MS` | off | `1` to `100`: playback of the title's output stream waits at its start, and after it ran dry, until that many milliseconds are held, and the buffer is that much longer. Adds that much latency. For Macs whose log shows `ran dry` lines again and again: try `10`, then `20`. In a test program on an M5 Pro 10 did as well as 20 (docs/macos.md, `coreaudio-z-level.patch`); not measured in the game yet. Needs the Wine built by `setup.sh`. |
| `WINMAC_FAR_SHADOW_CULL` | off | `1` to `100`: things that are small in the sun's two farthest shadow maps are left out of them. The title's limit is of the squared size: it is raised that many times for the third map and twice that for the fourth. `48` leaves out what is less than about 7 and 10 times as large as the title asks. Fewer draws in the shadow passes; far away, small things lose their shadow. Shadows near the player stay. The supported build only; not measured yet, any Apple family |
| `WINMAC_AUDIO_WORKERS_RT` | off | `1`: the threads that decode sound and compute reverb go on macOS's real-time policy too, as the mixer that waits for them is. For sound that drops out while the CPU is busy; needs `WINMAC_AUDIO_PRIORITY`. Up to seven threads then go before the game's own, so watch the frame rate. Not measured on any Apple family |
| `WINMAC_PATH_TABLE` | off | `1`: before each path search the title empties a hash table by walking its 52,021 slots; this empties the entries in use only. On an M5 under Rosetta that took 0.1 to 1.4 µs instead of 9 to 30 for 1 to 1,000 entries, for each search. The supported build only: the title's function is compared whole first. |
| `WINMAC_MIXER_FILTER` | off | `1`: three of the title's mixer functions, a quarter to two fifths of its mixer's time, computed four samples at a time, which suits Rosetta better than the eight at a time or the one by one they are written for. For a block of 256 samples on an M5: the tone filter takes 250 ns instead of 970 and the resampler 85 instead of 550, both with the same samples bit for bit, and the tone filter that runs twice in a row 300 instead of 810, its samples nearer the exact ones than the title's. The supported build only: each function is compared whole first. |
| `WINMAC_AUDIO_TIMER_RT` | on with the ARM64 Wine | The timer thread of an event-driven output stream on macOS's real-time policy, so it keeps its period while every core is busy. `0` turns it off. Needs the Wine built by `setup-arm64.sh`. |
| `WINMAC_AUDIO_LEVEL` | on, with `WINMAC_AUDIO_CUSHION_MS` | Leaves out one timer tick when the output buffer has held more than one callback, the cushion and one period for four ticks in a row, so that a buffer filled while the Mac was overloaded comes down again. `0` turns it off. Needs the Wine built by `setup.sh` or `setup-arm64.sh`. |
| `WINMAC_METAL_ERROR_ENCODERS` | `0` | Set to `1` to log faulted encoders. Compute notes show depth copy modes and direct or indirect pipeline handle changes followed by @ and a command stream word offset. Notes are length limited. An encoder can contain several programs. |
| `WINMAC_METAL_RETINA` | `1` | Draws at the display's own pixels. `0` if you get a black window |
| `WINMAC_METAL_PRESENT_DIRECT` | off | `1` lets the MetalFX window scaler of the Metal 4 presenter read the finished picture itself. Otherwise each picture shown is copied first, two a frame with frame generation. The Metal 3 presenter keeps its copy, because its scaler cannot wait on a fence. The result is the same. Not measured on any Apple family. |
| `WINMAC_METAL_PRESENT_FILTER` | `metalfx` on the M5 chips, `linear` elsewhere | How the finished picture is scaled to the window: `metalfx` (MetalFX spatial, where the window is larger than the picture; `linear` where it is smaller), `linear` or `nearest` (uneven edges unless the scale is a whole number). `metalfx` cost 0.5 to 0.6 ms a frame on a 16-core M5 Pro, 0.5 to 1.1 ms with frame generation; its cost on families 7 to 9 is not measured. On an M6 (family 10 too) with FSR 4 it came with freezes of 4 s, so `linear` is the default there (#517, one 16 GB M6). `edge` (measured on M4 Pro only, never a default): our own edge-following scaler, less sharpened than MetalFX; 0.7 ms a frame less than `metalfx` with frame generation at 1920x1080 to 3477x1956. Metal 4 path and SDR output only, `metalfx` otherwise. |
| `WINMAC_METAL_DEPTH_BOUNDS` | off | `1` on Apple family 10 (M5) with macOS 26: the depth range the title sets for a draw goes to the GPU's own depth bounds test, which skips pixels outside it. Without it, and on every other Mac, such pixels are drawn. Not measured and not compared in the title yet, on any Mac |
| `WINMAC_MIP_BIAS` | off | More detailed texture levels, for sharper roads and walls behind an upscaler: `auto` follows how much smaller the picture is rendered, `auto-soft` goes one level less far, a number such as `-1` sets it by hand. Costs GPU time and can shimmer; neither has been measured. The second of the two biases that a sampler of the title carries counts with and without this switch, as on the console |
| `WINMAC_METAL_ANISOTROPY` | off | `2` to `16`: the least anisotropic filtering of textures the game already filters that way, for roads, floors and walls that stay sharper at low angles. Costs GPU time that nobody has measured, on any Apple family; `16` is the most. Samplers written into a shader keep their own value |
| `WINMAC_METAL_ASPECT_16_9` | `1` | **Settings → Aspect ratio** applies on the next launch. **Fit** keeps the picture centered in windowed and fullscreen modes in its own shape (16:9, or the 16:10 or ultrawide `WINMAC_OUTPUT` asked for), with black bars only where the window's shape differs. **Stretch to fill** (`0`) uses the entire window, which can distort the picture. |
| `WINMAC_METAL_FPS_OVERLAY` | on | `0` hides the counter; `WINMAC_METAL_HUD_SCALE=1..6` sizes it. Row 1 shows CPU %, RAM footprint, and macOS thermal pressure `HEAT 0–4` (`0` nominal, `1` moderate, `2` heavy where GPU clocks may throttle, `3` trapping, `4` sleeping; transitions are logged as `winmac_metal: thermal pressure level N (<name>)`) |
| `WINMAC_METAL_NO_APP_NAP` | `1` | Keeps macOS App Nap away from the game's process only |
| `WINMAC_METAL_PROCESS_QOS` | off | `1`: asks macOS for its fastest latency and throughput tiers for the game's process. For a Mac whose processor stays at low clocks while the game waits for the GPU: compare the clocks of the performance cores in `sudo powermetrics --samplers cpu_power` with and without it. An earlier project reported 1.8 against 3.6 to 4.1 GHz on an M4 Max (Apple family 9); not measured here on any family. Uses more power |
| `WINMAC_METAL_CPU_TIMES` | unset | Set to `1` for five-second bridge reports. GPU intervals include MetalFX and presentation. “Before commit” is the part of idle time before the CPU submitted the next buffer. Pacing and loading can contribute. Scratch savings count cumulative requests, not resident memory. Unset to disable. |
| `WINMAC_METAL_PIPELINE_STATS` | unset | A number of programs, such as `20`, with `WINMAC_METAL_GPU_TIMES=2` or `1`. For each program among that many at the top of a GPU time report, logs once how many registers it uses, how many bytes it spills to memory because they ran out, and its instructions, as Apple's compiler counts them. Metal has no documented call for this, so a macOS version may give nothing; the line then says so. Each listed program is compiled a second time in the background, and every compute program is kept in memory until then, so leave it off for frame rates. `tools/macos/score-compute.py --stats` prints the figures beside each program's time. Not run on any Apple family yet. |
| `WINMAC_METAL_STATS` | unset | Set to `1` for five-second Rust-side `metal cpu breakdown` lines alongside `metal frame summary` (leaving `metal frame summary` unchanged): per-frame queue CPU phases (`exec`, `bitmap_ms`, `sync_ms`, `sub_ms`, `shadow_ms`, `up_full_ms`, `up_un_ms`, `resolve_ms`, `comp_ms`, `reap_ms`, `sub_wait_ms`, `present_wait_ms`) and per-window frame-time percentiles (`p50_ms`, `p95_ms`, `p99_ms`, `max_ms`, `over_100ms`), plus write-watch `take_many` and placed-view cache sweep timing. Summarized by `BUCKETS=1 tools/macos/score-bench.sh` (or `--buckets`). Zero overhead when unset. |
| `WINMAC_METAL_BUFFER_CACHE` | `1` | Keeps buffer view entries per recording thread while nothing moves; `0` off |
| `WINMAC_METAL_FAST_SLOTS` | `0` | `1`: view heap slots given a constant, raw or structured buffer view are written straight from the title's record, and those given a texture view from the recording thread's own copy of its kept entry (`WINMAC_METAL_VIEW_CACHE`); typed buffer views, depth textures and samplers go the other way. In the benchmark `title_draws` (eight threads, 13 new views a draw) recording a draw takes 4.8 us instead of 7.4, and 8.1 instead of 14.5 with many pipelines, buffers and textures. Measured on M5 only, not in the title. The log says how many slots go which way (`metal fast slots`) |
| `WINMAC_METAL_CANONICAL_SPANS` | off (the launcher turned it on from 16 to 18 Dec 2026) | `1` routes buffer lookups and GPU page-table entries inside owned multi-wrap spans through the canonical owned `MTLBuffer`, meant to fix disappearing and reappearing geometry. With it on and `WINMAC_METAL_LAZY_RESIDENCY` on (whose 32 MiB steps make those spans), the water showed sharp black squares for a frame at a time, 64x64 render pixels each; they went away with this off alone |
| `WINMAC_HANDLE_FIX` | off | `1` enables the supported build's instance handle-table guard and bounded-lookup fix (adapted from earlier GPL-3.0-or-later projects, see NOTICE) to prevent multi-core frame freezes where the emptier loses finish-job counts or a view lookup probes forever. Not measured on any Apple family yet. |
| `WINMAC_WAIT_EVENTS` | off | `1` replaces the four functions with which the supported build hands out its 40 wait events (batches of jobs wait on them) and its 16 table locks (adapted from earlier GPL-3.0-or-later projects, see NOTICE). Taking event 31 also marked 32 to 39 as taken for the rest of the run, and with none free the title handed out memory that is no event: a wait without end, or a crash later. With the switch a place is taken by its own bit, and more are made when none is free. The start's line is `wait events    on`; each doubling of the extra ones is logged. Not tried in the title yet, on any Apple family. |
| `WINMAC_TEXTURE_ROOM` | off | `1` has the supported build make its pool of texture records with room for 60,000 instead of 40,000 (adapted from earlier GPL-3.0-or-later projects, see NOTICE). The title stops itself with 0x80000003 when a take finds the pool empty, after a long session or as a mission changes the area. The log says how much memory the 20,000 more take. The start's line is `texture room   on`. Not tried in the title yet, on any Apple family. |
| `WINMAC_STALE_JOB_GUARD` | off | `1` has the supported build's job worker look at a job's object before it takes the object's lock (after an idea from earlier GPL-3.0-or-later projects, see NOTICE). An object destroyed while its job was queued has had its memory used again, and the call through its table ends the game at `title+0x27EFBE`. Such a job is left out and logged. An object destroyed right after the look is not noticed. The start's line is `stale jobs     guarded`. Not tried in the title yet, on any Apple family. |
| `WINMAC_EMPTY_READS` | off | `1` answers 49 reads of the supported build's script interpreter, and three of its searches, when they go through a null address (adapted from earlier GPL-3.0-or-later projects, see NOTICE). A script that starts while a save or a mission loads can hold the address of something that is not there yet, and the read ends the game (`title+0x3DE5030`, `+0x3DE527D` and `+0x3DE915C` in crash reports). The script gets 0, as from empty memory, and the searches take their own end for nothing found. Writes, and reads the engine itself goes on with, still end the game. No code of the title changes; the start's line is `empty reads    on`, and the log names each place. Not tried in the title yet, on any Apple family. |
| `WINMAC_MIP_GUARDS` | off | `1` guards the supported build's texture streaming in two places (adapted from earlier GPL-3.0-or-later projects, see NOTICE). With `WINMAC_MIPS_ON_CARD=1` (the launcher's default) a streaming job's small textures can come to more than the pages it set aside; the difference went to the title as a huge number, and the title stops itself with 0x80000003 at `title+0x221C150`. The missing bytes are now owed, and the next textures given back pay for them. And the title's own function that adds a texture to a job read 8 GB past its table for a first level (`title+0xFD193`); that read is left out. The start's line is `mip guards     on`. Not tried in the title yet, on any Apple family. |
| `WINMAC_IMAGE_PAGES` | off | `1` lays the prepared copy of the title's image out in whole pages of its file (adapted from earlier GPL-3.0-or-later projects, see NOTICE). Wine maps a section only when it stands at a multiple of 4096 bytes in the file, and copies any other into private memory at each start; the title's code and constants are such copies today. In memory the image is the same. An earlier project measured 74 MB of private memory instead of 177 for the same image with a probe on one Mac; nothing was measured with WinMac. The start's line is `image pages    on`. The file in the cache is written anew once after each change of the switch. |
| `WINMAC_METAL_LOOKUP_ARCHIVES` | off | `1` hands the saved pipeline files to Metal 4's compiler too when a pipeline is in none of them, as before. They were already searched, and the compiler is no faster with them, also not for a pipeline whose programs are there with other blending. But its first use opens every file. Measured alone on an M5 Pro (family 10, macOS 27): 0.2 to 0.3 s with 87 files, 0.9 to 1.7 s with 266 (3.8 GB); without it the same compile takes 7 to 10 ms. In play this held the picture for 1.2 to 1.4 s, for example when the pause menu first opened. Other families not measured. |
| `WINMAC_METAL_MTL4_MACOS26` | off | macOS 26: `1` lets the game start with the Metal 4 pipeline compiler, and turns that compiler on. A Metal 4 render pipeline has no depth format, Metal puts in its own "any depth" (651) whose size is 0, and divides by it (#391, #484, #516). An arm64 process gets 0 and goes on; WinMac's bridge is x86_64 on macOS 26, where the same divide faults. A handler now gives the arm64 answer for an unsigned divide by zero in Metal's own code, and passes every other fault on to Wine; the log says once that Metal divided by zero and went on. `1` also makes one compiler for every kind of pipeline, because several at work at once can damage memory on macOS 26 (fixed by Apple in 27); saving pipelines then holds new ones up for a moment. `2` keeps the usual compilers, to compare. Nothing changes on macOS 27, or with `WINMAC_METAL_MTL4_COMPILER=0`. Not tried in the game yet. |
| `WINMAC_MTL4_PRESENT_WHEN_DONE` | off | Metal 4 path: `1` gives a present to the GPU only once the frame it shows is done, instead of at once behind a wait; with frame generation both presents, the made picture's first. For stalls of 4 s: in 15 of 15 (five logs, M5 Pro, Apple family 10, macOS 27) a waiting present and MetalFX's temporal scaler stood still together until the present's wait ran out after 4.0 s. The order is the same, and no fence or event is left out. Costs the time from the event to the commit on the CPU (about 0.1 ms alone). Measured on that Mac only. |
| `WINMAC_METAL_TEX_PLAIN` | off | Apple family 10 (M5) only, for tests. That GPU also compresses textures compute programs write, and Apple advises against it where texels are read or written in a scattered order. A sum of: `1` volumes that programs write (fog, irradiance), `2` volumes that programs only read (noise), `4` flat textures that compute programs write and nothing draws into. These are then made with `allowGPUOptimizedContents` off, which can raise memory traffic where neighbours are read together. The picture must be the same. Not measured: it may help, do nothing or cost speed |
| `WINMAC_METAL_BARRIER_AFTER_PIPES` | off | Comma-separated compute shader hashes after which Metal emits a targeted compute memory barrier. Pairing `WINMAC_METAL_SERIAL_COMPUTE=0` with `WINMAC_METAL_BARRIER_AFTER_PIPES=d511f57ab09c0a90` (the exposure histogram clear) replaces whole-frame direct-dispatch pipeline barriers with one targeted barrier per frame. Not measured on any Apple family yet. |
| `WINMAC_METAL_TEX_HEAP_CACHE` | off | `1` caches full private texture heaps so `alloc_private_texture` skips redundant `maxAvailableSizeWithAlignment:` scans until a heap texture is released, and allocates new heaps outside `tex_heap_lock` |
| `WINMAC_METAL_SHADOW_WATCH` | off | `1` saves processor work where `WINMAC_METAL_SHADOW_REFRESH` (`spans` or `shown`) copies typed data again before every submission: a piece of 64 KiB or more that nothing was seen to write is read and compared once a frame, not each time. In four logs one such piece was most of the 0.29 MiB read about 17 times a frame, and hardly ever changed. A piece that changes unseen (a shader wrote it) or that the title keeps writing is read every time from then on. The `metal shadow watch` line counts what was left out. Nothing is measured in a game yet |
| `WINMAC_METAL_VIEW_POOL` | off | `1`: views of textures and typed views of buffers that only shaders read become places in Metal's texture view pools (macOS 26 or newer, a GPU with Metal 4) instead of an object each, so making and giving back a view costs less processor work and memory. Views that lists draw into or copy from stay objects, and so does everything where macOS makes no pool (the log says so). The picture must be the same. Not measured in the title on any Apple family yet. `WINMAC_METAL_MEMLOG=1` adds how many views are in the pools |
| `WINMAC_METAL_SYNC_SCRATCH` | off | `1` reuses empty descriptor vectors on each recording thread, up to 640 KiB per thread |
| `WINMAC_PACKET_REUSE` | off | `1` borrows large single Metal command segments and defers assembly of multi-segment batches to the submit thread. Single segments up to 640 bytes keep the copy path. Retains up to 1 MiB of scratch space. |
| `WINMAC_PACKET_WINDOW` | on for native Metal | Set `0` to disable. `1` raises the Metal batch merge threshold from 56,000 to 88,000 words when at least two jobs remain queued and the next is a nonempty batch. Does not wait for more work. |
| `WINMAC_BIND_REUSE` | on for native Metal | Set `0` to disable. `1` skips redundant bindings within a Metal encoder. Compares up to 1,024 bytes of compute arguments or 256 bytes per render stage, and reuses vertex and geometry bindings where possible. |
| `WINMAC_METAL_RASTER_DIFF` | off | `1`: when a draw changes the raster state, only the settings that changed are set on Metal's encoder, instead of all five (cull, winding, fill, depth bias, depth clip). The picture is the same. Meant to save processor time on the thread that hands the frame to Metal. Not measured yet |
| `WINMAC_METAL_HEAP_ASSIST` | off | `1` keeps Metal descriptor passes of up to 4,096 slots on the caller. Larger parallel passes use the existing heap workers with the caller (`WINMAC_HEAP_LOCKS=1`, `WINMAC_HEAP_SYNC_THREADS=4`), falling back to Rayon if unavailable. |
| `WINMAC_HEAP_KEEP` | off | `1`: the allocator of WinMac's own code keeps the memory of freed blocks for a second and uses it for the next ones. The cross build drops the callbacks that tell mimalloc of the process start and of ending threads, so without this every large block is fresh memory from the system and goes straight back. Meant to save processor time, and with it heat; it may hold a little more memory. `MIMALLOC_PURGE_DELAY` sets how long, in ms. The log's `our heap` line says whether it is in use. Not measured and not run on a Mac yet |
| `WINMAC_GLASS_LIMIT` | off | Experimental highlight control for one static glass mesh/pixel pair. Try `0.25`. RGB peaks above half the limit roll off toward it, with alpha unchanged. Values outside `0.0001` to `64` disable it. Other glass, including vehicle windows, is unaffected. |
| `WINMAC_SHADOW_26` | off | Set to `1` to share samples between adjacent pixels of the supported density shadow blur (a 256×256 or 512×512 source into a 256×256 target). After three consecutive texture size or mip mismatches, that axis uses the original shader directly for 60 eligible dispatches before retrying. |
| `WINMAC_EXCHANGE_28` | off | On macOS 26+, set to `1` with `WINMAC_EXCHANGE_DXIL` pointing to the [locally generated HairOnly variant](frame-replay.md#haironly-simd-exchange). The bridge verifies both shader digests and falls back to the original on incompatible inputs. |
| `WINMAC_MIP_BANDS` | off | `1` splits large streamed 2D mip levels across the storage thread and up to three helpers. |
| `WINMAC_DEPTH_TWIN_POOL` | off | `1` pools up to 64 released writable depth twin planes for reuse across matching shapes/formats, draining the pool under memory pressure in `evict_unused`. Applies to Apple families 7–10; measured together with `WINMAC_METAL_EVICT_IDLE_WRAPS=1` in isolated interleaved A/B vs `main` (Metal 3, ARM64): on Apple family 9 (M4 Max 64 GB), `>100 ms` 3.5 → 0.0, `worst_max` 246 → 100 ms, `p95/p99` 28.1/29.3 → 27.8/28.6 ms, FPS 39.0 → 39.2; on Apple family 10 (M5 Air 16 GB, thermally soaked), neutral median FPS (15.1 → 15.1; `r2` 14.0 → 14.9, `r1` noisy after retry). Apple families 7 and 8 untested. |
| `WINMAC_METAL_IR_KEEP` | `0` | How many converted programs (Metal library, entry point and reflection text) the bridge holds in memory, `16` to `4096`; `0` holds every one made or read since the start, though a finished pipeline needs none of it. The longest unused go first, and one needed again is read from the IR folder of the shader cache. `256` is a good first try. Shader preparation goes through the same list. Not measured on any Apple family: compare the RAM footprint of row 1 of the counter, after the same drive |
| `WINMAC_METAL_EVICT_IDLE_WRAPS` | off | `1` unwires cold, untouched, unexposed owned Metal wraps under governor pressure and re-wraps them transparently on demand via `UNWIRED_WRAPS`. Applies to Apple families 7–10; measured together with `WINMAC_DEPTH_TWIN_POOL=1` on Apple family 9 (M4 Max 64 GB) and Apple family 10 (M5 Air 16 GB); Apple families 7 and 8 untested. |
| `WINMAC_METAL_TARGET_EVICT_ANY` | on (launcher) | With `WINMAC_METAL_TARGET_EVICT`, releases a render target the title gave up at any time, not only at a frame reset, once unused for 300 frames and held by nothing else. Stops render targets piling up across cutscenes and new areas. Measured on Apple family 10 (M5 Pro) only. `0` turns it off. |
| `WINMAC_RAY_EMPTY_PROGRAMS` | off | Comma-separated program hashes whose ray queries get the empty top level, so their rays miss at once and see the sky. For experiments. `b58eb3ca6ee46427`, the world radiance cache's second tier, was the default with `RAYS=1` on 22 Dec 2026: about 0.9 fps faster on Series X, but indoors by day people glowed white and rooms went dark. Seen and measured on Apple family 10 (M5 Pro) only. |
| `WINMAC_RAY_TILE_SORT` | off | `1`: with `RAYS=1`, sorts the tiles of the hardware-traced light before they are lit. The title sorts the screen's 8×4 tiles into 32 classes and lights each class with a program of its own, in the order an atomic counter took the tiles, so neighbouring thread groups work far apart. Right before the first of these programs a Metal pass copies the lists column by column into a buffer of ours, and the programs read that one; the title's own lists stay as they are. Lists of fewer than 512 tiles are left alone; another number sets that length. The first three sorted lists are only read back and checked, then the programs get them; one in 64 is checked after that, and a wrong one ends it for the session. Whatever is not as expected keeps the title's own order, and the log says why once. A line now and then says how long the lists are. The program alone, on made-up lists on an M5 Pro (Apple family 10), took 44 to 56% less GPU time for 1,024 tiles, the sorting included, 31% less for a mixed 560, and nothing less for 256 or fewer. The switch itself has not been run on any Mac yet |
| `WINMAC_CHARACTER_GRAPH` | off | `1`: runs the small neural network of the main characters as two GPU jobs in place of well over a hundred (native Metal, supported build). Once a frame and character the title turns some 160 numbers into some 15,000; by these numbers it seems to correct the body's shape for the pose it is in, which is not proven. It does so in 133 small steps with 23 waits between them. The sums are the title's own, in the same order. Nothing is taken on trust: at first the title's own steps run as always, ours beside them into memory of ours, and both results are compared; after three good comparisons in a row a model runs as our two jobs alone, and one job in 1,024 is compared again. A model that is another network, a bad comparison or a buffer that is missing leaves the title's own steps running, and the log says so. The log also counts now and then what became of the jobs. Not measured on any Mac yet, and not run in the title |
| `WINMAC_CONES_SMOOTH` | off | `1`: with `RAYS=1`, smooths the title's contact darkening (its screen-space bent cones) over neighbours on the same surface, right after its pass. It looks in two directions a pixel and leaves the noise to averaging over frames, so road a moving car has just left showed dark specks around the tyres and the bumper. Measured on Apple family 10 (M5 Pro) only: 73% less scatter around contacts on the same frames, the darkening as strong as before, no measurable cost (25.4 and 25.5 fps with it, 25.6 and 24.8 without). `swap`: 8 s with it, 8 s without, to compare. `WINMAC_CONES_SMOOTH_ROUNDS` (`1`; `2` is softer) and `WINMAC_CONES_SMOOTH_TOLERANCE` (`0.03` of the depth) are for tests |
| `WINMAC_WIRE_OVERLAY` | on (launcher) | Draws overhead wires again at output resolution (MetalFX or FSR 4): the title draws them with conservative rasterization, which Apple GPUs lack, so at render resolution they lose most of their pixels. Right after the title's own pass its wires are drawn again into a coverage target at 9 sub-pixel offsets, and after the upscale the image is darkened by that coverage where the wire is not behind the scene. `WINMAC_WIRE_OVERLAY_COLOR` (`0.05`), `_DARK` (`0.2`: a wire is at most this part as bright as what is behind it, so it is seen against a sky at dawn or by night too; `0`: the colour alone), `_SAMPLES` (`1`, `4`, `9`), `_GAIN` (`0.85`), `_BIAS` (`0.01`), `_FADE` (metres, `140`), `_JITTER` (`1`, `0`, `-1`), `_OPACITY` (`4`: how strongly the title's own opacity of a wire counts, so a wire the title fades out is not drawn as a dark shape; `0`: not at all) tune it. `_ONCE=1` (off) leaves the title's own wires out where the overlay draws them: they stay under it as broken lines and trail dark dots in motion, the more the smaller the render size; the fade is 250 metres then. `_SPREAD=1` (off) puts the 9 draws of a wire at 9 heights of the pixel instead of 3. The wires are drawn without the upscaler's jitter, which is told from the frames before; `_STEADY=0` draws them with it and shifts them back afterwards, as before 22 Dec 2026, when they flickered in the jitter's rhythm. Played on Apple family 10 (M5 Pro) only. `0` turns it off. |
| `WINMAC_FRAME_BUDGET` | off | Experimental, 1920×1080 output at Balanced on the supported build: the render size follows sustained GPU load. `adaptive`: 1120×624 or 960×544 (Apple family 10, M5 Pro only). `steps`: five sizes from 1120×624 to 960×544, fewer changes, held until a cut or a pause when one comes soon (not run on any Mac yet). Each change is one long frame, about 0.25 s. `observe` only measures. See [metal-frame-budget.md](metal-frame-budget.md). |
| `WINMAC_RAIN_LAYER` | off | `1`: raindrops and splashes go over the picture after the upscale (MetalFX or FSR 4) instead of through it. The upscaler takes them for noise and averages them away, so a storm looks nearly dry. The title's own draws, arguments and depth test are used, once, into a layer of the render size. Needs rain: `WINMAC_RAIN_FIX=1`. `WINMAC_RAIN_SPREAD=2` (1 to 4) draws each drop that many times within its pixel, so thin streaks do not break into dashes. `WINMAC_RAIN_LAYER_LOOK="<shine> <dark>"` (`1 1`): how much of what drops make brighter and darker counts, 0 to 1. `WINMAC_RAIN_LAYER_EDGE=<metres>` (20): splashes grow faint toward where the title stops making them, a straight line across the road; 0: not. Seen on Apple family 10 (M5 Pro) with MetalFX only. |
| `WINMAC_HDR` | off | `1` turns on native HDR10 output with the native Metal backend when a screen has extended dynamic range (EDR) headroom: the title is told HDR is available, with the screen's peak in nits, and renders its scene plane in HDR10 (BT.2020 PQ), which a 10-bit PQ layer shows as it is. The title's UI plane is composited over it (`WINMAC_PRESENT_COMPOSITE` defaults on), and SDR pictures (UI, the FPS counter, panels) are shown with white at the paper white. `WINMAC_HDR_MAX_NITS` (200 to 10000) replaces the peak told to the title; `WINMAC_HDR_PAPER_WHITE` (80 to 500, `203`) sets the paper white. Without headroom the game stays SDR and the log says why. With frame generation, frames are interpolated in PQ values and the opt-in FG colour and edge guards are off. Not yet played. |
| `WINMAC_HDR_CAP` | off | `1` with `WINMAC_HDR=1`: no light of the title's HDR10 picture goes over what the window's screen can show now. That is macOS' EDR headroom, asked at most four times a second and eased over about a quarter of a second, times 203 nits. A brighter colour is scaled down as a whole, so it keeps its hue where a clip by channel would turn it. Everything under the cap is left as it is. Detail over it is lost, as macOS' own clip loses it: `WINMAC_HDR_TONE_MAP=1` keeps it. Metal 4 presenter only (the launcher's default from macOS 26). The log's `HDR picture` line has the headroom and the cap. Not yet played |
| `WINMAC_HDR_TONE_MAP` | off | `1` with `WINMAC_HDR=1`: the title's highlights are rolled off into what the screen can show now, by the curve of ITU-R BT.2390, on the brightest channel with one factor for all three. Its top is the peak the title was told, 1000 nits at least, because the title's own curve ends there. On a screen that shows 508 nits now, light under about 395 nits is as the title drew it. On a screen with room for the whole picture it changes nothing. Off, the title's HDR10 is shown as before. Metal 4 presenter only. Not yet played |
| `WINMAC_HDR_HUD` | off | `1` (200 nits) or 40 to 500, with `WINMAC_HDR=1`: the brightness of the title's HUD in its HDR10 picture. The title draws its HUD into a cleared RGBA8 layer and puts that over the scene in one draw; the layer's light is scaled just before that draw, its alpha is not, so panels stay as see-through as they were. The layer's white is the title's paper white (`WINMAC_HDR_TITLE_WHITE`), so the HUD can be made darker, never brighter. The passes are found by their order, formats and sizes, with or without frame generation; where they are not found nothing changes, and the log says how many frames of the first 1800 had them. A HUD plane that the title presents on its own gets the same white. Metal 4 queue and presenter only. Not yet played |
| `WINMAC_HDR_TITLE_WHITE` | 300 | The paper white the title's own HDR curve runs at, in nits, from which `WINMAC_HDR_HUD` and `WINMAC_HDR_SCENE_WHITE` count. 300 is where it stands until the title's own HDR sliders move |
| `WINMAC_HDR_BLACK` | 0 | With `WINMAC_HDR=1`: the darkest the screen shows, in nits, 0 to 1. The darkest parts of the picture are lifted to it so that they stay apart (the black level lift of ITU-R BT.2390). An OLED or a mini-LED screen needs none. Metal 4 presenter only. Not yet played |
| `WINMAC_HDR_PEAK` | what macOS says | With `WINMAC_HDR=1`: the screen's brightest in nits, 200 to 10000, where macOS says more than the screen holds. The cap and the tone mapper use the lower of this and what macOS says now. Setting it also turns the cap on. `WINMAC_HDR_MAX_NITS` is the other end: what the title is told. Metal 4 presenter only. Not yet played |
| `WINMAC_HDR_SATURATION` | 100 | With `WINMAC_HDR=1`: the colour strength of the title's HDR10 picture in per cent, 0 to 200, about its BT.2020 luminance. More than 100 stops for each colour where its weakest channel reaches 0, because past that the hue would turn. Metal 4 presenter only. Not yet played |
| `WINMAC_HDR_SCENE_WHITE` | the title's own | With `WINMAC_HDR=1`: plain white of the title's HDR10 picture in nits, 80 to 500. All its light is scaled by this over `WINMAC_HDR_TITLE_WHITE`, before the tone mapper and the cap. `WINMAC_HDR_PAPER_WHITE` is the white of SDR pictures only (panels, the FPS counter, a title still in SDR). Metal 4 presenter only. Not yet played |
| `WINMAC_HDR_PRESET` | unset | With `WINMAC_HDR=1`, a start for a kind of screen. `xdr` (MacBook Pro, Apple's XDR displays): the cap at what macOS says now and the HUD at 200 nits. `oled`: those, the tone mapper and a peak of 800 nits. `hdr400`: those, the tone mapper, a peak of 400 nits and a black level of 0.1 nits. Any of the switches set as well wins over the preset. Not yet played |
| `WINMAC_HDR_SPLIT` | off | `1` with any of the HDR10 picture's switches: the left half of the picture is the title's own, the right half has the switches, with a thin line between them. Without another of them it does nothing. Metal 4 presenter only |
| `WINMAC_LAMP_SHADOWS` | off | `<least>[/<ms>]`, for example `3`: how many lamps get a new shadow map in a frame follows the GPU's time, between `least` and the title's own limit (12 on Series S). Three times a second: over 92 % of the time a frame has (the frame-rate limit's, or `ms`) two lamps less, under 85 % one more. The title takes its most important lamps first, and the shadow of one that gets no new map fades out over two seconds. By night downtown that limit is always full; 6 in place of 12 took 1.0 ms off a frame and 3 took 1.9 (Apple family 10, M5 Pro, 1152x720, full crowds, one start, the limit changed every 4 s on the same road). Other families not measured. |
| `WINMAC_CONSERVATIVE_GRID` | off | `1` gives every cell of the title's light and fog grids the volumes that touch it. The title draws a box per volume into a grid of 32x32-pixel cells with conservative rasterization, which Apple GPUs lack: a cell whose centre the box missed lost the light, so lamps went black in square tiles, small and distant ones altogether, coming and going with the camera. With it such draws go through a geometry stage that covers every cell the box touches; the title's pixel program still tests each cell itself. Of 300 point lights drawn with the title's own programs outside the game 154 were missing without it and none with it. Played on Apple family 10 (M5 Pro) only: the black squares at lamps are gone, for about 1 fps on one drive by day (35.1 to 34.0, one start each). |
| `WINMAC_CONSERVATIVE_GRID_LAYERS` | 8 | With `WINMAC_CONSERVATIVE_GRID=1`: how many layers a grid is drawn in, a power of two up to 64; `1` is one, as the title has it. An Apple GPU hands a target to its cores in tiles of 32x32 pixels, and a grid of 36x23 cells is one tile and a strip: one or two cores do the whole pass. The geometry stage spreads the volumes over the layers, which makes more tiles of it; the pixel program does the same in each, and the same cells are covered. Measured on Apple family 10 (M5 Pro) only. The draw alone, outside the game, with the title's own programs: 160 lights around the camera 1.59 -> 0.25 ms, 300 small ones in a street 0.44 -> 0.10. In the game, paused, 1152x720: a living room by night 26.70 -> 25.52 ms of GPU time a frame, by day 26.71 -> 26.09, an empty street by night 22.97 -> 22.84 (one start each). |
| `WINMAC_METAL_TILE16` | off | `1`: a render pass of at most 65,536 pixels is drawn in tiles of 16x16 pixels in place of 32x32 (another number: at most so many pixels). The GPU hands a target to its cores tile by tile, and a small target has fewer tiles than the GPU has cores: 120x68 is 12, with 16x16 40. The picture is the same. For the title's light and fog grids and the smallest steps of glow and exposure; most use without `WINMAC_CONSERVATIVE_GRID=1`, whose layers already spread the grids. Measured outside the game only, one heavy pass on Apple family 7 (M1 Max): 40x23 0.63 -> 0.33 ms, 120x68 0.64 -> 0.18, 240x136 0.65 -> 0.55; not measured in the game or on another family |
| `WINMAC_METAL_RECT_DIRECT` | off | `1` draws the title's rectangle lists (blits, copies, tiled passes) as plain triangles. Metal has no such lists, so a geometry program completes each rectangle's fourth corner, and Apple GPUs run that as a mesh draw with an object program in front. With the switch the vertex program is translated a second time to work out the corners itself: it runs the title's program for the rectangle's three vertices and gives corner n of six, with the geometry program's own arithmetic. Indexed lists, direct draws that do not start at vertex 0 and vertex programs that write memory or read other lanes keep the geometry program; the log says which pipelines changed and why the others did not. An indirect record has to start at a multiple of three vertices. Each changed pipeline is one more vertex program to compile, and three runs of it for six vertices. Not measured on any family yet |
| `WINMAC_METAL_SWEEP_SPREAD` | off | `1` spreads the look for unused textures over 15 frames, a part of them in each, in place of all of them in every 15th. That frame's present came 4 to 8 ms late in four drives on an M5 Pro (family 10, 24 GB, some 50,000 textures kept), and a third of the presents more than 40 ms apart fell on it. The same textures are let go. Every 600 frames the log says how long the longest step took ("texture sweep"). Other families not measured. |
| `WINMAC_METAL_ASYNC_REAP` | off | `1` offloads Metal grave reaping, deferred unmap drains, and periodic texture/typed-view eviction onto a background `winmac-metal-reap` thread so `m.completed()` / `m.release()` / `VirtualFree` do not stall the submit thread. Applies to Apple families 7–10; isolated interleaved A/B (`OFF→ON→OFF→ON`): on Apple family 9 (M4 Max 64 GB), `reap_ms` 0.19 → 0.00 ms, `p95/p99` 30.4/31.9 → 29.0/30.3 ms, FPS neutral (37.9 → 37.8 med); on Apple family 10 (M5 Air 16 GB, thermally soaked), `reap_ms` 0.88 → 0.01 ms, though `sync_ms` (6.57 → 7.13 ms) and `p95/p99` (85.8/98.3 → 90.4/104.5 ms) rose slightly from background-thread contention. Apple families 7 and 8 untested. |
| `WINMAC_METAL_RELEASE_BATCH` | off | `1` releases all expired Metal handles in `reap()` through a single bridge call (`Call::ReleaseBatch`), chunking autorelease pools, batching residency removals, and bumping `tex_heap_free_gen` / pruning empty heaps at most once per batch instead of once per handle. Applies to Apple families 7–10; measured together with `WINMAC_KEPT_MIPS_HEADROOM=1` and `WINMAC_UPLOAD_ASSIST_UNTRIED=1` on Apple family 9 (M3 Pro 18 GB, Rosetta Wine, 1280×720 Balanced, city): `>100 ms` hitches 2.19 → 0.23/win (-90%), `SUB-20` `p95` 102.3 → 73.5 ms, `reap_ms` max 6.00 → 4.08 ms, `0` GPU errors. Apple families 7, 8, and 10 untested. |
| `WINMAC_KEPT_MIPS_HEADROOM` | off | `1` (up to 2048 MiB) or a MiB ceiling (`>= 128`) expands the kept-mip texture cache smoothly when `WINMAC_METAL_GOVERNOR=1` reports spare memory past a 1536 MiB reserve below target, shrinking back under pressure. Applies to Apple families 7–10; measured on Apple family 9 (M3 Pro 18 GB, Rosetta Wine, 1280×720 Balanced, city): kept cache scaled to 2046 MiB with 2.46 GiB free headroom (`0` governor passes), `SUB-20` `grave` 365 → 70 and `upload_ms` 5.70 → 2.40 ms. Apple families 7, 8, and 10 untested. These figures are from before the pacing of its cuts. Needs `WINMAC_METAL_GOVERNOR=1`, which only the 16 GB set turns on by itself |
| `WINMAC_UPLOAD_ASSIST` | off | `1` lets the Metal submission thread share dirty texture preparation with three dedicated helpers. Try it for upload stalls during streaming. The extra threads may compete with other CPU work. Restart to change it. |
| `WINMAC_UPLOAD_HERE_KB` | off | Batches of changed textures that read up to this many KiB are prepared on the thread that asks instead of being shared out to helper threads (`0` to `4096`; `256` is a good first value). Waking the helpers costs more processor time than a few pages do: in a synthetic test under Wine, not on a Mac, batches of 2 to 8 textures up to 256 KiB together took a fifth of the processor time or less and finished sooner. Bigger batches are shared out as before. The log counts both kinds a frame (`texture upload batches a frame`). Not measured in the game. |
| `WINMAC_UPLOAD_ASSIST_UNTRIED` | off | `1` also routes mid-frame untried texture uploads (`refresh_untried`) through LPT pixel-weight bin-packing and the `WINMAC_UPLOAD_ASSIST` helper pool instead of the global rayon pool. Applies to Apple families 7–10; measured together with `WINMAC_KEPT_MIPS_HEADROOM=1` and `WINMAC_METAL_RELEASE_BATCH=1` on Apple family 9 (M3 Pro 18 GB, city): `SUB-20` `up_un_ms` 1.28 → 0.55 ms (max 3.81 → 1.16 ms). Apple families 7, 8, and 10 untested. |
| `WINMAC_DSTORAGE_ZLIB` | off | `1` or `zlib-rs` switches DirectStorage zlib inflation from `miniz_oxide` to `zlib-rs` with SIMD Adler-32 |
| `WINMAC_DSTORAGE_MEMCACHE` | off | `1` caches decoded file-backed BCPack (and zlib+BCPack) DirectStorage results across 16 LRU shards (`WINMAC_DSTORAGE_MEMCACHE_MB`, default `256`, clamped `32..=4096`). `WINMAC_DSTORAGE_MEMCACHE_ZLIB=1` enables an isolated pool for zlib-only file reads (`WINMAC_DSTORAGE_MEMCACHE_ZLIB_MB`, default `256`). `WINMAC_DSTORAGE_MEMCACHE_CHECK=1` verifies hits against fresh decodes |
| `WINMAC_WAKE_FOR_WORK` | off | `1` reads the title's job queues before it wakes a sleeping worker: if every job has been taken already, nobody is woken to find nothing. Only for the title's main pool of workers, and never while all of them sleep. The log counts how many wake-ups were left out. The supported build only, where the original bytes match. The idea is from earlier GPL-3.0-or-later projects (see NOTICE). Not run in the title and not measured on any Apple family yet |
| `WINMAC_DSTORAGE_STORE` | off | Keeps unpacked DirectStorage reads on disk, in `dstorage-store` in the cache folder, for the next session. `bcpack` keeps the BCPack kind alone, the slowest to unpack, and packs an entry with LZ4 where that saves an eighth or more; `play-main-mac.sh` then sets the memory cache to 128 MiB. `1` keeps that kind and plain zlib reads, as they are. It fills from what the title reads while played; the title's files are only read. Every entry is checked (CRC-32) before the title is told of it, and a bad one is unpacked from the title's file as before. **Disk:** up to `WINMAC_DSTORAGE_STORE_BCPACK_MB` (`4096`, 64 to 32768) and, with `1`, `WINMAC_DSTORAGE_STORE_ZLIB_MB` (`4096`) on top. A full store stays as it is, so the disk is written about once over and not all the time; one that answers under a tenth of 4,096 reads (the title was updated) starts over, once a session at most. Nothing is written while under 10 GiB are free. Delete the folder to get the space back. The log says once a minute what it answered and an estimate of the CPU time spared, from times of that run. On a Linux Xeon with made-up streams, one core, a MiB from a store the system still had in memory took 0.2 to 0.6 ms, against 15 to 32 for BCPack without vector code (as on native ARM64) and 4 to 11 with AVX2. Not measured in the game or on a Mac of any Apple family; how well the title's textures pack with LZ4 is not known |
| `WINMAC_DSTORAGE_BATCH` | off | `1` drains DirectStorage status batches shortest-remaining-first (with an aging cap) and stages non-full enqueues in a per-queue mutex off the global scheduler lock |
| `WINMAC_DSTORAGE_CHECK` | on | Looks at a streamed read's destination before it is written: a read-only page is opened for the copy and closed again, memory that is not committed fails that one request. Before, either ended the storage worker, and the world could stop streaming. macOS is asked, and Wine only when macOS says no: ten threads making 4,000 checks take 4 ms that way and 256 ms through Wine (M5 Pro, a synthetic test). `wine` asks Wine alone, `verify` compares both, `0` looks at nothing |
| `WINMAC_FENCE_SLEEP` | off | `1`: at the end of a frame the title's render thread sleeps until the GPU is done, and the fence's Signal wakes it. Without it the thread looks at the fence again and again, which keeps a core awake for much of a frame when the GPU sets the pace. The log counts how the waits ended (`fence sleep`); `timed_out` should stay a small part of `sleeps`. The supported build only, where the original bytes match. Adapted from earlier GPL-3.0-or-later projects (see NOTICE); not run on a Mac yet |
| `WINMAC_METAL_THREAD_PRIORITY` | off | `1` keeps the threads a frame waits for on the performance cores while storage and shader workers are busy; or a list of `submit`, `completion`, `heap`, `upload`. For Macs where the CPU holds the frame back (`gpu_ms` in the log well under `frame_ms`). Adapted from earlier GPL-3.0-or-later projects (see NOTICE); on an M5 Pro (Apple family 10), where the GPU sets the pace, these switches together changed nothing in one session each; not measured on other families |
| `WINMAC_HIDDEN_CHECK` | off | `1` replaces the three functions with which the title enters simple meshes and their triangles in the small depth picture that tells it which objects are hidden (all processor work, every frame). Four corners at a time, no call per triangle, and shared numbers worked out once per triangle. The same result to the last bit in the tests, against the same sums written out one by one. The supported build only, where the original bytes match; x86-64 (Wine) only. Adapted from earlier GPL-3.0-or-later projects (see NOTICE). Not measured on any Apple family yet |
| `WINMAC_HOT_CODE` | off | `1` rewrites four hot loops of the title's code, or a list of `lock`, `jobs`, `stream`, `prefetch`: a waiting lock reads before it exchanges, the job queue pauses between retries, a streaming bit already set is not written again, the pre-render bucket fetches its next record ahead. The supported build only, where the original bytes match. Adapted from earlier GPL-3.0-or-later projects (see NOTICE); on an M5 Pro (Apple family 10), where the GPU sets the pace, these switches together changed nothing in one session each; not measured on other families |
| `WINMAC_QUEUE_TURN` | off | `1`: a thread that waits for its turn to put something into one of the title's queues pauses, yields and then sleeps until the thread ahead is done. Without it such a thread keeps its core fully busy, which is worst when more threads want to run than there are cores. The log says when a turn had to sleep (`queue turn`). The supported build only, where the original bytes match. Adapted from earlier GPL-3.0-or-later projects (see NOTICE); not run on a Mac yet |
| `WINMAC_ARENA_KEEP` | `0` | MB of empty streaming memory kept for the next area rather than given back after 2 s, for hitches while driving fast. `256` is a good first try; it costs that much memory. Adapted from earlier GPL-3.0-or-later projects (see NOTICE); on an M5 Pro (Apple family 10), where the GPU sets the pace, these switches together changed nothing in one session each; not measured on other families |
| `WINMAC_BONE_MATRICES` | off | `1` replaces the function with which the title makes the matrices of everybody and everything that moves with bones (processor work, for every mesh and frame): all bones in one loop, each pose read where it lies, the memory for the bones ahead asked for early. The same matrices to the last bit in the tests, against the same sums written out one by one. The supported build only, where the original bytes match; x86-64 (Wine) only. Adapted from earlier GPL-3.0-or-later projects (see NOTICE). Not measured on any Apple family yet |
| `WINMAC_DIRECT_TEXTURES` | `0` | Not tried in the game and not measured on any Apple family yet. `1` lets the GPU read loaded textures (not the streamed detail levels, which have no copy already) straight from the game's memory: their bytes are put into the order Apple's GPUs use, in place, and the private copy is never made. Only block-compressed 2D textures whose bytes in that order fit where they lie, mostly power-of-two sizes; every other format or size is placed and read by the game's own code, as without the switch. Apple documents no such order, so each start checks it on the Mac's own GPU and leaves the switch off if anything differs, with one line in the log. Needs `WINMAC_MIPS_ON_CARD=1` and `WINMAC_PAGER_ARENA=1`, which the launcher sets, and a bridge built from the same sources. The log line `textures in the game's memory` says how many there are, the MB not copied, how many empty 32 MiB steps they keep from going back to the system, and why others went the ordinary way |
| `WINMAC_MTL4_EARLY_COMMIT` | off | Milliseconds of encoding after which a long submission is committed in parts, so that the GPU starts on the first while the rest is encoded (`2` is a good first try). Needs `WINMAC_METAL4_CMD=1`, the default. Gains nothing where the GPU holds the frame back. Adapted from earlier GPL-3.0-or-later projects (see NOTICE); on an M5 Pro (Apple family 10), where the GPU sets the pace, these switches together changed nothing in one session each; not measured on other families |
| `WINMAC_TITLE_LOOPS` | off | `1` gives three loops of the title's code less to do, or a list of `counter`, `sweep`, `ring`: 44 places count with one locked add in place of a loop that goes round again when another thread was faster, the look through a graphics context's 2,248 mostly empty slots tests 16 at a time, and the job ring finds its next place without a division. The results are the title's. The supported build only, where the original bytes match. Adapted from earlier GPL-3.0-or-later projects (see NOTICE); not run on a Mac yet |
| `WINMAC_AUDIO_PATIENCE_MS` | `0` | For crackling while the world loads: how long the title's sound output may take nothing before the title may close it and open it again (`1000` is a good first try). The title does that after 100 ms, which is heard as a crackle. The supported build only. Adapted from earlier GPL-3.0-or-later projects (see NOTICE); on an M5 Pro (Apple family 10), where the GPU sets the pace, these switches together changed nothing in one session each; not measured on other families |
| `WINMAC_XMA_QUIET` | off | `1` wakes a sound decoder thread for a voice only when the voice has something to decode, and once 500 looks of its own in a row found nothing it looks every 20 ms in place of 2 ms. If such a look does find something three times, the short look stays for the run. If sound drops out, set `0`. Not measured in play on any Apple family |
| `WINMAC_XINPUT_ASYNC` | off | `1` polls XInput controllers and dispatches rumble on background threads so Wine HID stalls do not block the title thread |
| `WINMAC_TASK_YIELDS` | off | `1`: a `Sleep(0)` the title makes once a frame in the middle of a recording task returns at once, instead of giving up its core while the frame waits for that task. `2`: a second one of the same kind too. On macOS such a yield can hold a thread back for up to 10 ms while every core is busy. Every other `Sleep(0)` stays. Works only where the title's code is the supported build's, which the log says at the first one. Not measured on a Mac with WinMac yet |
| `WINMAC_XINPUT_REST` | off | `1` lets the background controller poller (`WINMAC_XINPUT_ASYNC=1`) look 20 times a second in place of 250 while every slot is known to be empty, or while a natively read DualSense has taken over for 2 s. A connected pad is read as often as ever; a new one is found up to 50 ms later than the second it already takes. Not measured in play on any Apple family |
| `WINMAC_KEPT_PIPELINES` | off | `1`: each thread keeps the pipeline objects it asked the title for. The title looks one up for every draw, in a table behind a lock that all recording threads share, and most draws ask for what was asked just before. `verify` still asks the title every time, gives its answer, and writes how many kept objects would have been wrong (`differed`, which must stay 0) to the log every 30 s. The supported build only, where the original bytes match. Adapted from earlier GPL-3.0-or-later projects (see NOTICE); not run on a Mac yet |
| `WINMAC_MSC_SERIAL` | `1` | One shader conversion at a time: D3DMetal's converter gave damaged programs when several ran at once (pipelines refused, a black screen); `0` lets them overlap |
| `WINMAC_EARLY_CACHED` | `1` | Pipelines started early make their programs from the Metal cache only; the others wait for the draw that asks for them. `0` converts them too |
| `WINMAC_CROWD_DENSITY` | `0.5` | How much of the title's own crowd is about, 0 to 1.5 (`0.5` or `50%`). `1` is the title's own |
| `WINMAC_TRAFFIC_DENSITY` | `0.5` | The same for vehicles, on the road and parked |
| `WINMAC_HAIR_ROWS` | off | Native Metal. `1`: the colour rows of each character's hair are read while their copy is recorded. The title copies them from a buffer each frame; a copy reads that buffer when the GPU runs it, and by then the title may have written its next frame's rows there, so the hair flashes in another colour. Only the two textures that the hair's resolve names are changed; until that has run once, and for every other copy, nothing is. The log says when the first copy is read this way. If the title ever wrote the rows after it recorded the copy, or ran one list again without recording it again, the hair would show older rows. Not run on a Mac, on any Apple family |
| `WINMAC_WAIT_FOR_CULL` | off | Set to `1` if distant scenery blinks out for a frame. Waits for the GPU before meshlet culling, which can reduce FPS. An explicit `WINMAC_DRAIN_BEFORE` overrides it, including an empty value. |
| `WINMAC_FRAME_RATE` | the title's own (30) | The most frames a second the title makes, 10 to 240: written into the title's own frame-rate setting, from which it makes both the interval it asks for and the least step of its game clock, so the world keeps its speed (physics, driving, animation) at any limit. Also in F10 (**Frame-rate limit**: 20 to 120) and `settings.ini` (`frame_rate`); an F10 choice wins over this switch. Unlike the test switch `WINMAC_FRAME_HZ`, which only speeds the frame clock up and so makes the world run fast. Checked on Apple family 10 (M5 Pro) only |
| `WINMAC_MTL4_ALIAS_VISIBILITY` | on; launcher: `0` on Apple family 9 (M3, M4) | `0` turns off, on the Metal 4 path, that barriers and new encoders also make writes visible at the other GPU addresses of the same title memory (`MTL4VisibilityOptionResourceAlias`). Without it a program behind a barrier can read what was there before: tree trunks and small props lost their shadows in a quarter of the frames. Measured on Apple family 10 (M5 Pro) only: 25.0 to 25.2 ms GPU instead of 24.6 to 24.8 in a frozen street. Off on family 9 since GPU hangs were reported there with v0.1.16 (#663, #241): an M4 Max had 29 GPU errors in 2.8 minutes with it and none in 3.2 without, one run each, both with `WINMAC_NATIVE_ATOMICS=0 WINMAC_METAL_BUF_HEAP_MB=256`. The cause is not known, and an M3 Max had no error with it on v0.1.15 (#562), where it also stopped far scenery from blinking: `1` turns it on. |
| `WINMAC_CULL_AREA_FIX` | off | `1` works out the far corners of the title's full-detail area in 64-bit floats. In the title's 32-bit ones they move by hundreds of units from frame to frame while the camera stands still, and things at the area's edge, such as flowers beside the player, are gone for single frames. The supported build only. Played for 80 minutes on Apple family 10 (M5 Ultra) by one tester, among other changes: no small things seen to vanish and no GPU errors. Not compared off and on where they did vanish |
| `WINMAC_DRAW_SCALE` | `0.7` | How far the world's detail is drawn, as a part of the title's own, 0.2 to 1.5. Lower is lighter, and far things appear later. `1` leaves it alone. Also in F10 (**Object detail distance**, 0.5 to 1.5, changes at once) and `settings.ini` (`detail_distance`); an F10 choice wins over this switch |
| `WINMAC_F16_CONST` | off | `1` corrects the console's built-in constants 0.5, 1, 2, 4, their negatives and 1/2π in the 16-bit sources of `v_pack_b32_f16`, `v_fma_mix_f32`, `v_fma_mixlo_f16` and `v_fma_mixhi_f16`: there 1.0 is `0x3C00`, but the translation gives the 32-bit number, whose low half is 0 (separate shader cache key, so the first launch translates every shader again). It can change the picture, above all the level of light and the edges of leaves and fences, and light settings such as `WINMAC_AMBIENT_FLOOR` were chosen without it. Off until the picture has been compared; not measured and not seen in the title on any Apple family. |
| `WINMAC_DETAIL_WITH_INPUT` | off | `1` holds the draw distance (`WINMAC_DRAW_SCALE`) from the input poll, which wakes 125 times a second anyway; the thread that did it sixty times a second then wakes twice a second, and takes over again if the poll stops. Not measured in play on any Apple family |
| `WINMAC_F16_LEAN` | `1` | Shorter exact f16 nearest-even narrowing (f32 addition) and round-to-odd fused `v_fma_f16`, the same bits as the default forms (separate shader cache key, so the first launch translates every shader again). Measured on a 24 GB M5 Pro only, hardware rays, FSR 4, 1920×1080 Balanced, frame generation off: GPU time 30.4 → 27.6 ms a frame standing still (one interleaved pair) and 43.9 → 41.2 ms facing a crowd (separate launches). On for every family because the results are the same; families 7 to 9 (M1 to M4) are not measured for speed (#374). `0` turns it off. |
| `WINMAC_SHADER_GUARD` | off | `1` moves shader work that only one side of a condition uses behind a branch, so lanes that would throw the result away skip it. Exact: the same values are stored. Needs `WINMAC_SHADER_CLEAN=1` (the launcher's default). Separate shader cache key: the first start with it translates every shader again. Applies to: Apple family 8, measured on M2 Pro only and only on one synthetic compute program (`tools/metal/msc-probes/guard.sh`: 1.84 ms to 0.3 to 1.0 ms where arithmetic is the limit, no change where memory bandwidth is). Not measured in a title; other families are untested |
| `WINMAC_LIGHT_DESCALAR` | off | `1`: where a compute program walks a mask of lights with the whole wave together, each lane takes its own next light, so it sits out fewer rounds; the same lights in the same order, the same results. Only loops whose body no other lane can see. Its own shader cache entries, so the first start after changing it translates shaders again. Speed not measured on any chip; meant for Apple family 10 (M5). |
| `WINMAC_LAZY_MAT_SINK` | off | `1` or `2` reads values of read-only buffers where they are used instead of holding them in registers from far above: a loop that picks one row of a small table reads only that row, and in programs of 3,000 instructions or more a read moves down into the branch that uses it. `2`: tables read outside loops and wider rows too, and programs from 1,200 instructions. Only where nothing with an effect can run in between. The same results. Its own shader cache entries, so the first start after changing it translates shaders again. Speed not measured on any chip; meant for Apple family 10 (M5). |
| `WINMAC_JOIN_READS` | off | `1` or `2` reads neighbouring dwords of a read-only buffer with one read of up to four, where the program reads them one by one, at most 64 instructions apart and with nothing between that writes. Only where the place is known not to go past 32 bits. `2`: also across a branch whose ways come together again. The same results. Needs `WINMAC_METAL_BOUNDS=0` (the launcher's default) for every program; otherwise it stays off and the log says so. Its own shader cache entries, so the first start after changing it translates shaders again. Speed not measured on any chip; meant for Apple family 10 (M5). |
| `WINMAC_MEET_TOGETHER` | off | `1` lets a 64-thread compute group wait once where it waited several times in a row. The console runs such a group as one wave; a Mac runs it as two halves that hand values over and wait for each other each time. Where one hand-over does not need what the one before it gave, both store first and share the wait. The same results. Needs `WINMAC_SHADER_CLEAN=1` with pass 128 (the launcher's default on Apple families 7, 9 and 10). Its own shader cache entries, so the first start after changing it translates shaders again. Speed not measured on any chip; meant for Apple family 10 (M5). |
| `WINMAC_NO_LOOP_DISCARD` | off | `1`: a pixel shader with a loop no longer counts as one that may discard its pixel. The translation stops a loop after 16,384 passes, which no shader of the game comes to, and discards the pixel there. With that discard in the code an Apple GPU cannot leave out pixels that something nearer covers. Such a pixel now gets zeros instead. Only for shaders with no discard of their own that write nothing but colours. The same picture. Its own shader cache entries, so the first start after changing it translates shaders again. Speed not measured on any chip; Applies to: every Apple family. |
| `WINMAC_COUNTED_LOOPS` | off | `1`: the translation counts the passes of every loop, to stop one that never ends after 16,384. That is a number carried round and a comparison each pass, and for many loops a second way out that leaves the whole shader. A loop that counts to a small number, or takes the bits of a mask one by one, can't come near the limit, and its count goes. Every other loop keeps it. The same results. Needs `WINMAC_SHADER_CLEAN=1`, which the launcher sets. Its own shader cache entries, so the first start after changing it translates shaders again. Speed not measured on any chip; Applies to: every Apple family. |
| `WINMAC_REMAT_RO` | off | `1` reads a read-only buffer again right before a value from it is used far below, instead of holding the value in a register all the way (in programs with loops or many buffer views, and in very large pixel programs, constant buffers too). The same results, at the price of more buffer reads. Its own shader cache entries, so the first start after changing it translates shaders again. Speed not measured on any chip; meant for Apple family 10 (M5). |
| `WINMAC_REMAT_CHEAP` | off | `1` makes a float negation or absolute value, or an integer operation or comparison with a constant, again where it is read, instead of holding it in a register across a crowded stretch of the program. The same results. Its own shader cache entries, so the first start after changing it translates shaders again. Speed not measured on any chip; meant for Apple family 10 (M5). |
| `WINMAC_TGSM_SPILL` | off | `1` or `2`: large compute programs without barriers or shared memory of their own keep values they need much later in thread-group shared memory (at most 6 KiB a group, each thread its own part), not in registers; the same results. `1`: only the largest programs, one place for each value. `2`: more programs, values share places, and loop-carried values that only the code after a loop reads are kept there too. Its own shader cache entries, so the first start after changing it translates shaders again. Speed not measured on any chip; meant for Apple family 10 (M5). |
| `WINMAC_FIRST_LANE` | off | `1` leaves out reads of the first lane's value that every lane already has: of what all lanes hold alike, and a second read of the same value in one block; in groups of at most 32 threads, also arithmetic on thread indices that can only give 0. The same results. Its own shader cache entries, so the first start after changing it translates shaders again. Speed not measured on any chip; meant for Apple family 10 (M5). |
| `WINMAC_TYPED_FUSE` | off | `1` gives typed buffer reads that follow each other one branch on whether their view is of integers, not one each. The same results. Its own shader cache entries, so the first start after changing it translates shaders again. Speed not measured on any chip; meant for Apple family 10 (M5). |
| `WINMAC_NATIVE_F16` | `1` on Apple family 10 (M5), off on other GPUs | Scalar and packed f16 arithmetic, exact rounding ops (`trunc`/`floor`/`ceil`/`rndne`), `v_cvt_f32_f16`, f16 compares, clamped `v.clamp` forms, and f16 `min`/`max`/`min3`/`max3`/`med3` (when paired with `WINMAC_FAST_MINMAX=1`) as native DXIL binary16 arithmetic (`half` ALU, separate shader cache key, so the first launch translates every shader again); 16-bit transcendentals (`rcp`/`sqrt`/`rsq`/`log`/`exp`/`fract`) additionally require `WINMAC_DXIL_FAST_MATH=1`. Exact where the GPU rounds once to nearest even and keeps denormals. Measured on a 24 GB M5 Pro (facing a crowd, per-program GPU timing: matrix-multiply programs 2.19 → 0.46 ms, compute-graph programs 3.41 → 1.69 ms, no GPU error, no visible change) and on Apple family 9 (M4 Max 36 GB) as part of `m4max-seriesx`. Families 7 and 8 (M1, M2) are not checked: set `1` to try it, `0` turns it off. |
| `WINMAC_FAST_MINMAX` | off | `1` lowers float `min`/`max`/`med3` directly to DXIL `FMin`/`FMax` (and `v_med3_f32(x, 0, 1)` to `Saturate`) without bitcast denormal flushes or signed-zero ordering (separate shader cache key). Measured on Apple family 9 (M4 Max 36 GB) as part of `m4max-seriesx`. |
| `WINMAC_FIRST_ACTIVE_LANE` | off | `1`: a correction, not a speed-up. Where a compute program turns threads off without a branch, a value read from its first thread comes from the first one still on, as on the console, not from one that was turned off. For wrong light or patterns in 16-pixel squares that no other setting explains; the first launch translates every shader again. Not measured on any Apple family |
| `WINMAC_FAST_LEGACY_MUL` | off | `1` lowers `v_mul_legacy_f32` to `fmul` and `v_mad_legacy_f32`/`v_mac_legacy_f32` to `FMad`, and keeps the D3D9 rule `0 * anything = 0` with a short compare where a factor comes straight from a reciprocal, inverse root or logarithm (a vector of no length normalized, zero to a power); an infinity read from memory still gives a NaN there, `0` is exact (separate shader cache key; the measurements were made without that compare). Measured on Apple family 9 (M4 Max 36 GB) and Apple family 10 (M5 Pro 48 GB) as part of `m4max-seriesx`. |
| `WINMAC_DXIL_FAST_MATH` | off | `1` emits LLVM 3.7 `FastMathFlags` (`UnsafeAlgebra | NoSignedZeros | AllowReciprocal`) on DXIL float/half arithmetic, enables float identity/constant folding in the DXIL optimizer, and simplifies emulated RDNA2 float conversions/modifiers (`v_cvt_f32_u32`, `v.omod`, `v_cvt_pkrtz_f16_f32`, `trig_turns`, `v_cvt_flr/rpi_i32_f32`, `ftz`, and native `fpext`/`fptrunc` and 16-bit transcendentals with `WINMAC_NATIVE_F16=1`, separate shader cache key). Measured on Apple family 9 (M4 Max 36 GB, macOS 27.2.1) and Apple family 10 (M5 Pro 48 GB, macOS 26.6.2) as part of `m4max-seriesx`. |
| `WINMAC_LIGHT_LIMITS` | off | `1`: the programs that keep indirect light from frame to frame (irradiance and radiance caches, screen probes, the first bounce) are translated as with `WINMAC_DXIL_FAST_MATH=0`, `WINMAC_FAST_MINMAX=0` and `WINMAC_FAST_LEGACY_MUL=0`; all others stay fast. With those three on, a value too large for a 16-bit float is stored as an infinity where the console stores 65,504. In light that is blended into the last frame's it then never fades and spreads, which may be why the picture slowly turned blue in #494. Shown with a small made-up program only. Not tried in the game or measured on any Apple family; the next launch translates those programs again, no other. |
| `WINMAC_DEPTH_TWIN_GROUPS` | on | `0` turns off that enhanced barrier groups (`D3D12_BARRIER_GROUP`) bring a depth texture written by a compute shader up to date, as plain barriers do. Without it a shader that reads the texture by an index into the descriptor heap can see what it held before: lamp shadows indoors vanished, or jumped to another lamp's, as the camera moved. Seen on Apple family 10 (M5 Pro) only |
| `WINMAC_METAL_BARRIER_CHAINS` | off | Metal 4 path, with `WINMAC_METAL_SCOPED_BARRIERS=1` (the launcher's default). `1`: barriers add up, as `D3D12_BARRIER_GROUP` has them. When a dispatch writes a texture, one barrier gives it to pixel shaders and a second one gives it from there to compute, the later dispatch also waits for the first one. Without it the second barrier finds no pass to wait for in the open compute encoder and is dropped, so the two dispatches may overlap. A barrier is only added where that is the case; `WINMAC_METAL_CPU_TIMES=1` counts them in a `barrier chains` line every 5 s. `2` also puts a full barrier between the lists of a submission (slower, for finding a fault: D3D12 needs no barrier between two `ExecuteCommandLists` calls). Barriers narrowed to the memory they name are off with it. Not yet seen to change the picture. |
| `WINMAC_METAL_TWIN_JOIN` | off | `1` runs the copies between depth textures and the integer textures compute shaders write them through as one group where they stand together: the slices and levels of a shadow map, its stencil, several depth textures brought up to date at once. Alone, each copy into a depth texture goes into a scratch buffer, waits, comes out again, and the next waits for the buffer; joined, each has its own part of it (up to 16 MiB a group) and the group waits once, twice with stencil. Copies the other way run side by side. A texture written by one copy and used by another ends the group. On Metal 3 it saves changes between compute and blit encoders. The bridge's counters (`WINMAC_METAL_CPU_TIMES=1`) say how many copies were joined, the waits saved and the copies left alone. Not measured on any Apple family |
| `WINMAC_METAL_BARRIER_FILTER` | off | `1` inspects D3D12 enhanced barrier groups (`D3D12_BARRIER_GROUP`) and skips calls whose entries are all `SYNC_NONE`, split-barrier begin halves, or strictly read-to-read transitions (excluding `COMMON` and `NO_ACCESS` execution/aliasing barriers). Measured on Apple family 9 (M4 Max 36 GB) as part of `m4max-seriesx`. |
| `WINMAC_KEEP_LEGACY_ZERO` | off | `1` (with `WINMAC_FAST_LEGACY_MUL=1`): 57 programs keep the console's rule that 0 times anything is 0, and the others stay fast. Without the rule 0 times an infinity is a NaN, which shows as black or flashing spots and which a filter spreads; an infinitely bright pixel read from a texture cannot be told from the program's code, so the programs are listed: the filters of ray-traced reflections and light, bloom, shadow masks, screen probes and decals. They are translated as with `WINMAC_FAST_LEGACY_MUL=0` (the next launch translates them again, no other). `WINMAC_DXIL_FAST_MATH` and `WINMAC_FAST_MATH` are not changed. Off until it has been compared; the cost in speed is not measured on any Apple family. |
| `WINMAC_METAL_SCOPED_BARRIERS` | off | `1` intersects `D3D12_BARRIER_SYNC_*` with `D3D12_BARRIER_ACCESS_*` (falling back to sync scope if the intersection is empty) to emit stage- and visibility-scoped Metal 4 barriers (omitting device cache flushes on write-after-read barriers, scoping blit brackets, and preserving TBDR render pipelining across non-render barriers). Measured on Apple family 9 (M4 Max 36 GB) as part of `m4max-seriesx`. |
| `WINMAC_MTL4_PASS_WAITS` | off | Metal 4 path, with `WINMAC_METAL_SCOPED_BARRIERS=1` (the launcher's default). `1`: the vertex, object and mesh work of a render pass waits only for the barriers whose `D3D12_BARRIER_SYNC_*` after may be vertex, index or indirect argument reads, and for WinMac's own copies, fills and uploads; its pixels wait for everything as before. Without it a whole pass waits for all compute work before it, and for the whole pass before it once any barrier between two passes is stated. `2` also reads `D3D12_BARRIER_ACCESS_*`: a barrier whose access after is only a target's, a copy's or a resolve's holds no vertex work. The first pass after an `ExecuteCommandLists` boundary waits as a whole. With `WINMAC_METAL_CPU_TIMES=1` a `pass waits` line every 5 s counts the passes whose vertex work was free. Not measured on a Mac yet. Geometry that flickers or jumps with it is a fault. |
| `WINMAC_METAL_NAMED_WAITS` | off | `1` moves each wait between compute jobs behind the jobs that do not need it, so that two waits with nothing left between them become one. What a job touches is worked out from its shader's own address arithmetic and what is bound for it, for jobs the GPU sizes too, and compared by the pages of memory behind the addresses. A job whose memory cannot be told waits as before. The first start with it translates the shaders again. With it on, the older trial of barriers by reach stays off. Not run in the game on any Apple family yet. |
| `WINMAC_WAIT_CENSUS` | off | `1` writes three `wait census` lines with every frame report: the waits between compute jobs by what keeps each, the jobs whose memory is known, and the shaders whose memory is not, with the reason. Alone it changes nothing the GPU does; with `WINMAC_METAL_NAMED_WAITS=1` the needless waits it counts are the ones taken out. The first start with either switch translates the shaders again. |
| `WINMAC_MTL4_PASS_REUSE` | off | Metal 4 path: `1` keeps the descriptors of up to 1,024 render passes and uses one again for a pass with the same targets, actions, clear values and sizes, instead of making and filling a new one at every pass start. A kept descriptor goes when the layer releases a texture it names, so no texture lives longer. For less processor work on the thread that submits; not run on a Mac yet. |
| `WINMAC_METAL_DISCARD_LOADS` | off | Leaves out the loads of render targets that the title threw away: an enhanced texture barrier out of the undefined layout into a target's, with the discard flag. A pass otherwise loads every target it does not clear into tile memory. `1` leaves such loads out for the first pass that draws into the whole slice, unless another barrier, a wait, a copy, a clear or a reading program came between; a depth texture thrown away whole also needs no copy from the integer textures compute shaders write it through. `2` also takes barriers out of the undefined layout without the flag (Microsoft's specification calls the texture's contents then not meaningful). `count` changes nothing for the GPU and writes a "metal discard loads" line with the other counters: what the title says, loads left out and kept (by reason) and their MiB a frame. `check` and `check2` clear to magenta (depth 0.123) where `1` and `2` leave the load out: anything wrongly taken shows. Not measured on any Apple family; whether the title sets the flag at all is what `count` is for |
| `WINMAC_MTL4_HOIST_DRAW_CLAMPS` | on (Metal 4) | `0` disables hoisting indirect draw clamp batches across consecutive render passes with no intervening buffer writers or render-write barriers. Measured on Apple family 9 (M4 Max 36 GB, macOS 27.2.1). |
| `WINMAC_ONE_TIME_DRAWS` | off | `1`: draws the title makes only once wait for their pipelines. A draw whose pipeline is not ready within the frame's wait is left out, which the next frame makes good, but 12 pixel programs draw once: a character's decorations while it loads (skin, tattoos) and the lookup tables of reflections, area lights and hair. Left out, they stay missing until the title loads them again (black skin, dark interiors). With `1` they have the long wait of passes over the screen (up to 15 s between two frames), also after another pass's has run out, twice each at most. It can hold one frame longer on a first start or after an update, where a pipeline is still to be made. The log names each such pipeline. Off until it has been compared: not seen in the title and not measured on any Apple family. |
| `WINMAC_METAL_BOUNDS_FOR` | off | Compute programs that keep the converter's bounds checks where `WINMAC_METAL_BOUNDS=0` leaves them out (the launcher's default on every Apple family), so their reads past the end of a buffer give 0 as on the console. `1`: the two programs of the irradiance cache that read a probe's record behind the last one, a likely cause of the green light of #494; or a comma-separated list of program hashes. Only the named programs are converted again. Applies to: every Apple family that runs without the checks. Tested with a GPU test on Apple family 10 (M5 Pro). In play one tester on Apple family 9 (M4 Pro) saw no green flood in one start of 57 minutes, and four short green flashes on the character were left. If it still flashes, try `WINMAC_FAST_LEGACY_MUL=0` beside it |
| `WINMAC_LOD_FADE_ONCE` | off | Native Metal. `1`: while an object changes its level of detail, one of its two versions is drawn and the other is left out. The title draws both, each under a sample mask (list method 0x470) that keeps some pixels of every 2x2 quad, and the masks are ignored, so both are drawn whole, one over the other. With `1` the version that keeps more of the quad is drawn, and of two halves the one that keeps pixel 0: the change is a step instead of a dither, no pipeline changes and early depth stays. An object under such a mask without a second version (one that fades to nothing, perhaps hair) appears or goes at the middle of its fade. `WINMAC_MASK_COUNT=1` logs how many draws have such masks. Off until it has been compared: not seen in the title and not measured on any Apple family. |
| `WINMAC_METAL_IR_YIELD` | family default | Overrides Metal Shader Converter loop yield (`IRCompilerEnableYield`, on by default on Apple families 9 and 10). `0` disables inserted yield points (separate IR cache key). Gated to Apple families 9 and 10 under `WINMAC_SET=m4max-seriesx` (measured on M4 Max 36 GB and M5 Pro 48 GB; M5 Pro effect was within run variation). |
| `WINMAC_UNFENCED_READS` | off | Native Metal. `1`: the 32 programs that gather the volumetric light (fog and light shafts) read last frame's light through a read-only view. The shader converter puts a fence before every read of a texture that a program also writes, so that a thread sees its own writes. Before its first write there is nothing to see, and the fence only keeps values in registers that then spill to memory. `all` takes every compute program, a comma list of 16-digit program hashes those. A read is changed only where no way through the program has written that texture before it and no later write can overtake it; every other read stays fenced, so the picture is the same. The log says how many reads of each program changed and why others did not (`WINMAC_UNFENCED_READS: reads of textures`, when a program is translated, not when it comes from the cache). Two entries of one descriptor table are taken for two textures. Has a part in the shader cache's key: the programs it takes translate again. Not measured on any Apple family with this code; an earlier form of it saved about 0.75 ms a frame on Apple family 7 (M1 Max). |
| `WINMAC_HALVES_GROUP_SKIP` | off | `1` (with `WINMAC_HALVES_WHOLE_WAVE=1`) preserves non-trivial opened `s_cbranch_execz` skips as threadgroup-uniform lockstep branches so empty threadgroups skip the body in hardware (separate shader cache key). Not measured on any Apple family yet. |
| `WINMAC_TEXTURE_WIDTH_WATERFALL` | off | `1`: a loop in a wave32 compute program that only reads the width of each lane's own 1D texture, one pass for each different texture among the lanes, is one pass (separate shader cache key, so the first launch translates every shader again). The same results. Not measured alone on any Apple family; needs `WINMAC_GPU=metal` |
| `WINMAC_GUARDED_TEXTURE_WATERFALL` | off | `1`: where a wave32 compute program samples textures and samplers that both differ between the lanes, in a loop over the textures inside one over the samplers, every lane the outer loop picked samples its own texture in one pass (separate shader cache key, so the first launch translates every shader again). Only samples at an explicit level. The same results. Not measured alone on any Apple family; needs `WINMAC_GPU=metal` |
| `WINMAC_LDS_BOUNDS_ELISION` | off | `1`: in compute programs, group-shared memory is read and written without the check that the place lies inside, wherever it does for every thread of the group (separate shader cache key, so the first launch translates every shader again). The same results. Not measured alone on any Apple family; needs `WINMAC_GPU=metal` |
| `WINMAC_WAVE64_BALLOT_REUSE` | off | `1`: a wave64 program run as two halves of 32 lanes hands the lanes a condition holds in across the halves once for all its reads in a block, not once for each (separate shader cache key, so the first launch translates every shader again). The same results. Not measured alone on any Apple family; needs `WINMAC_GPU=metal` |
| `WINMAC_LANE_BRANCHES` | off | `1` (with `WINMAC_SHADER_CLEAN=1`): in four programs, the sun shadow's tiles and three of the screen probes' light, work whose result only some lanes need runs behind those lanes' own branch. Without it every lane computes it, texture reads included, and throws it away; a pixel outside the light does so in the shadow program because its code stays in step for the two halves of a console wave. The results are the same. Only these four are translated again. Not measured on any Apple family yet; with `RAYS=0` only the shadow program runs. |
| `WINMAC_FAST_CONSTANTS` | off | `1` (native Metal backend) reads the constants a program takes at fixed places from the constant buffers in its descriptor tables as Metal constant memory, which Metal's compiler may load once for a whole draw or dispatch, and not as plain memory. An empty view, and what lies past a view's end, reads as 0, also with `WINMAC_METAL_BOUNDS=0`. In small test programs on a virtual M1 it was as fast as plain reads without bounds checks, and much faster than many plain reads with them (`WINMAC_METAL_BOUNDS=1`). A change translates the shaders again (separate shader cache key). The log line `fast constants` counts the programs and loads. Not measured on any Apple family yet. |
| `WINMAC_LDS_WAITS` | off | `1` puts the group barriers of a 64-thread compute group at fewer places. The console runs such a group as one wave; a Mac runs it as two halves, which wait for each other between two accesses of group memory whose order shows. Counting (`ds_add_u32` and other whole-number atomics whose old value nobody takes) comes out the same in any order, so a run of counts needs no wait inside, nor in the rounds of its loop. A program for which no cheaper set of barriers keeps the order stays as it was. Adapted from earlier GPL-3.0-or-later projects (see NOTICE). Changes the translation, so the shader cache keys on it. No GPU time measured yet. |
| `WINMAC_WINE_ARM64` | off | `1`: run on native ARM64 macOS Wine 12 + `arm64ec-pc-windows-msvc` instead of Rosetta CrossOver Wine. Requires the ARM64 Wine build, standalone Metal Shader Converter, and ARM64EC SDK ([macos-arm64.md](macos-arm64.md)) |
| `WINMAC_JOB_BATCHES` | off | A number from 2 to 16: that many times the title's own room for batches of jobs under way at once (at most 4,096 or the title's own number; 38.5 KB each). The title ends itself at `title+0x8F67E7` when there is none left, which a Mac busy with other work can cause. Supported build only. Not measured on any Apple family yet |
| `WINMAC_ARM64_TRANSLATOR` | `auto` (when `WINMAC_WINE_ARM64=1`) | Selects the default ARM64 Wine prefix when `WINEPREFIX` is unset: `crossarch` (`wineprefix-arm64-play-crossarch`), `fex` (`wineprefix-arm64-play`), or `auto` (prefers CrossArchitecture.framework when `libcrossarchitecture.dll` is installed) |
| `WINMAC_DEPTH16_BIAS` | off | `1`: the depth bias of draws into the console's 16-bit depth with stencil (shadow maps) counts in steps of that format. 32-bit float depth stands in for it here, whose steps are at least 256 times smaller between depths 0 and 1, so the offset that keeps a surface out of its own shadow nearly vanished: stripes or ripples where headlights fall on walls and road. `1` multiplies the title's bias by 256, which is the console's offset for depths from 0.5 to 1 and half of it with each halving of the depth below. A number from 2 to 65536 is taken as the factor itself, to compare; too much parts shadows from what casts them. The log names each bias it changes, with the depth comparison. Off until it has been compared: not seen in the title and not measured on any Apple family. |
| `WINMAC_NATIVE_ATOMICS` | `1` on Apple family 10 and later, off on 7 to 9 | The 64-bit image maxima and minima of the title's hair raster and alpha prepasses run as Metal's own texture atomics. `0` puts them back under locks in the shader, where a thread at a held lock spins up to 4 million times: single GPU jobs of 130 to 450 ms while a crowd loads in (on an M5 Pro; the freezes of #366, #509 and #512 look alike and may be the same). The same saved hair work run 40,000 times on Apple family 10 (M5 Pro): locks 27 times over 50 ms, 362 ms at most; atomics never over 7 ms, the same picture. The two programs that ask for the old value or compare and swap keep the locks. Separate shader cache key. Off again on family 9 (M3, M4), where it was never measured, with the GPU hangs of #663 (see `WINMAC_MTL4_ALIAS_VISIBILITY`). |
| `WINMAC_METAL_SMALL_ATOMICS` | off | `1` keeps the R8_UINT and R16_UINT textures the title's programs write (two dimensions, one sample) as R32_UINT, the format Metal's texture atomics need. Without it marks made there with atomic operations are lost (#679: on Apple family 10, M5 Pro, 0 of 64 arrive in R8_UINT and 32 of 64 in R16_UINT), and on Apple family 7 (M1 Max) another project reports writes past the texture's end. The title's alpha prepasses and tile classifiers mark such textures. Views, targets, clears, copies and copy-backs are translated; a view in another format of the same texel size is refused and logged. Each such texture takes 4 or 2 times the memory, and each copy with a texture or buffer of the small format two or three short compute passes more. Needs `WINMAC_METAL_RT_VARIANTS` left on. No shader is translated again. Not run in the title yet; speed not measured on any family. |
| `WINMAC_WATER_FIX` | `1` | Fixes in the water's own programs, each for memory the console wrote and the host reads unwritten: coloured specks along every edge between water and what stands in front of it (the temporal resolve's two fallback searches took a neighbour's reflected radiance where no ray was traced), black 16x16 blocks along the waterline and dark blocks on open water (a tile's shared words and tile-list slots), and diamond holes in the water's resolve. 7 programs in the supported build, each under a shader cache key of its own; `0` translates them as they are |
| `WINMAC_MAKEUP_FIX` | off | `1`: for the makeup that turns the whole face near black (#419). The two programs that blur a makeup into the character's decoration take more steps than their buffer has weights for and count on the rest being 0. With `WINMAC_METAL_BOUNDS=0`, the default on Apple families 9 and 10 (M3, M4, M5), they read what lies behind it. The switch gives 0 there, in these two programs only; they are translated again once. The read past the end is confirmed on an M5 Pro with a test program, the makeup itself is not checked in play yet. One tester played 80 minutes with it on Apple family 10 (M5 Ultra), among other changes, and saw no black face and no GPU errors, but did not say whether they use this makeup |
| `WINMAC_FOG_FIX` | `1` | The atmospheric fog's classifier leaves out the tiles its last group lists past the visible grid: rectangular patches of the previous frame's sky while panning past a bright sky. 1 program, under a shader cache key of its own; `0` translates it as it is |
| `WINMAC_CUBE_ARRAYS` | off | `1`: the light of far lamps. Past about 80 m the title draws a lamp as a light volume, whose 6 pixel programs (point and capsule lights on surfaces, in mist and under water) take the shape of its light from an array of 26 cubes. The console has one kind of view for that and for a plain array, and the translation reads a plain array, a texture of another type than the one bound: elsewhere that gave black, and the ground and mist under street lamps went dark as the near light handed over to the far one. With `1` those programs read an array of cubes (shader cache keys of their own; the next launch translates them again, no other). Off until the picture has been compared: not seen in the title and not measured on any Apple family. |
| `WINMAC_DEPTH_OF_FIELD` | `1` | `0` leaves depth of field out: the programs that work out a pixel's circle of confusion make it 0, so the whole picture stays in focus, backgrounds in cutscenes and when aiming included. 12 programs in the supported build |
| `WINMAC_DARK_EDGES` | `1` | `0` leaves out the screen gradient behind the dark screen edges (at night the top of the picture is multiplied by 0.1 and the bottom by 0.3), in the composite and in the local-exposure grid's copy of it together. 7 programs |
| `WINMAC_FULL_CAMERA_TURN` | off | `1`: in turns above about 330 degrees a second the title holds the last camera back before it derives motion vectors, which are then too short, and upscaled and generated frames leave a trail. This leaves that step out. Slower turns are the same. Supported build only. Not measured on any Apple family yet |
| `WINMAC_VIGNETTE` | `1` | `0` leaves out the composite's vignette, the darker corners. 13 programs |
| `WINMAC_PROBE_SPACING_FIX` | off | `1`: the finest quality of global illumination writes its probe spacing over the limit that every other quality uses, so after it a lower quality keeps sixteen times the probes that rays go out for, with dark, dotted shade, until the title is started again. This keeps the limit. Without that quality nothing changes. Supported build only. Not measured on any Apple family yet |
| `WINMAC_HEAT_HAZE` | `1` | `0` takes the early composite's and the in-scattering programs' own no-heat-haze path: no shimmer, with the sky and haze kept. 6 programs |
| `WINMAC_GLASS_SMOOTH` | `1` | How many times as much the neighbouring rays count, up to `50`, where the title makes its reflections on glass full size. It traces them at half size each way, takes nearly only the nearest ray and keeps the result for about half a second, so on glass that moves the noise of one frame stays as small blocks. In a model of the title's formula `5` halves that grain and takes about a fifth of the finest detail of a reflection at rest. No extra pass. 1 program |
| `WINMAC_EFFECTS_AT_SOURCE` | off | `1`, with `WINMAC_DEPTH_OF_FIELD=0` or `WINMAC_HEAT_HAZE=0` (or the same settings of the F10 menu): the title itself leaves the effect out, so its passes are neither recorded nor run. Without it the passes run and the shaders make their result empty. An effect that is kept is not touched. Supported build only. Not measured on any Apple family yet |
| `WINMAC_PRO_LOOK` | off | `1`: the PS5 Pro look, Series X with 43 of the title's own settings turned up and reflections at the full render size ([below](#the-ps5-pro-look)). Not measured on any Mac yet |
| `WINMAC_FULL_REFLECTIONS` | off; on with `WINMAC_PRO_LOOK=1` where rays are traced | `1` traces reflections at the full render size, where the title takes half of it in each direction on the levels a console uses. Its quality table gets the full size at start, and 5 programs that count on the half are corrected, under a shader cache key of their own. `0` keeps the title's size. Not measured on any Mac yet |

**Water and fog.** `WINMAC_WATER_FIX` and `WINMAC_FOG_FIX` come from earlier GPL-3.0-or-later projects (see [NOTICE](../NOTICE)), ported in `crates/winmac-shader/src/emit/water.rs`: stretches of a program's console code are replaced before translation, and only in the program whose code has the length and hash looked for; the resolve's fallback loads get the ray-ID test the program makes everywhere else. The first start after a change of either switch translates those programs again.

**Screen effects.** The last four rows are screen-effect rows from earlier GPL-3.0-or-later projects (see [NOTICE](../NOTICE)), from Darner, ported in `crates/winmac-shader/src/emit/postfx.rs`: the console code of a program is patched before translation, and only where it has exactly the shape looked for. A switch that is off translates only the programs it changes again, under keys of their own; every other program keeps its translation. In WinMac.app they are **Graphics → Screen effects**, and a change applies on the next start. To check a cache's programs: `WINMAC_TEST_POSTFX_DIR=<cache>/shader-containers cargo test --release -p winmac-shader --lib postfx::tests::real_containers -- --ignored --nocapture`.

### Fitting HDR10 to your screen

With `WINMAC_HDR=1` on a screen with headroom, the F10 menu's Picture page has rows for the switches whose names start with `WINMAC_HDR_` in the table above. They change at once and are kept in `settings.ini`. In this order:

1. **HDR preset**: the one for your screen. `xdr` lets macOS say the peak.
2. **HDR before / after**: on, so the left half shows the title's own picture while you change the rest.
3. **HDR paper white**, looking at a white wall in shade: lower it if the wall glows.
4. **HDR peak** and **HDR tone mapper**, looking at clouds near the sun: the detail in them should stay.
5. **HDR black level**, in a dark room: only if dark things run together.
6. **HDR HUD brightness**, then **HDR before / after** off.

They need the Metal 4 queue and presenter, which the launcher turns on from macOS 26. With all of them at default the HDR10 picture is shown as before.

### The PS5 Pro look

`WINMAC_PRO_LOOK=1` (the app: **Console profile**, *PS5 Pro look*) asks for the Series X profile and turns 43 of the title's own settings up, in the same settings block that `WINMAC_TITLE_SET` writes (`crates/winmac-hle/src/pro_look.rs` has the list). It makes the picture richer and nothing faster, and needs more memory: it is meant for Macs with 24 GB or more.

- A setting is only ever raised. Where the title or the profile already asks for more, its own value stays.
- Settings that only ray tracing reads are left alone without ray tracing (`RAYS=0`).
- What you set yourself wins: `WINMAC_TITLE_SET` over a setting of the look, `WINMAC_CONSOLE` over the profile, `WINMAC_FULL_REFLECTIONS=0` over the reflections.
- Nothing is kept: the next start without it has the settings from before.

Its picture, frame rate and memory have not been compared on a Mac yet.

### HDR10 with a separate HUD

Applies to: Apple family 10 (M5), measured on M5 Pro only, macOS 26 or newer.
With `WINMAC_METALFX_FG_SCENE=1` the Metal 4 presenter looks for the scene in linear light,
the transparent HUD layer, their blend and the final PQ picture, in order. It takes the scene
and coverage just before the blend. Only the generated picture is changed: under a translucent
HUD it adds the uncovered part of the scene change in linear light. An opaque HUD stays as drawn.
The HUD layer has the title's UI size, which can be larger than the output (3840x2400 at an output of 2304x1440): a layer of
the same shape, up to four times the output, is taken, and its coverage is scaled down with it.
The launcher turns this on with `WINMAC_HDR=1`; `WINMAC_METALFX_FG_SCENE=0` turns it off.

Example from a 24 GB M5 Pro, Series X, 1440p Quality (1728×972 motion and depth):

```sh
WINMAC_GPU=metal WINMAC_CONSOLE=series-x WINMAC_OUTPUT=2560x1440 WINMAC_UPSCALER_MODE=quality \
WINMAC_HDR=1 WINMAC_METAL4_CMD=1 WINMAC_MTL4_FX=1 WINMAC_METALFX_FG=1 \
WINMAC_METALFX_FG_PROJECT=1 WINMAC_METALFX_FG_SETTLE=1 WINMAC_METALFX_FG_SCENE=1 \
RAYS=1 RAYS_PLUS=1 tools/macos/repro-native.sh "/path/to/the executable.exe"
```

Check for HDR10 output, `FG scene: frames are made without the HUD` and `ui_split=1`.
Requesting HDR does not mean the display accepted it. If the scene is not recognized,
the usual interpolation path is available. If projection declines a split frame and
the interpolator cannot use its HUD, the real picture can repeat. After eight such
refusals the scene path backs off for 60 HDR presents and then tries again.
With a separated scene, fast road motion is extrapolated from nearby samples instead of
snapping back at the screen edge. The generated frame checks whether shadows and
reflections move with the surface behind them. It prefers a local estimate when
both rendered pictures contradict that motion. This can soften a moving detail or
mistake a repeating pattern for a stationary one. It does not remove reflections.

Coverage costs one byte per output pixel plus a pass. No frame-rate improvement is claimed.
Run `sh tools/macos/tests/fg-settle-hud.sh` for a synthetic 10-bit comparison.
In the synthetic 110×30 pixel motion case, mean absolute error over the reflection
region fell from 90.6 to 41.5 on a scale of 1023 compared with scene separation alone.
This measures a drawn pattern, not gameplay or FPS. `sh tools/macos/tests/fg-settle.sh`
also checks a receding plane, drifting reflections and repeating lane marks.

### Switching frame generation during play

To reproduce the M5 Pro launcher test, choose Hardware rays, FSR 4 Lite, 1920×1080 output and Balanced render quality. Start with Frame generation off. Leave the frame clock at the title's requested interval and display sync on. Projection, spacing and the edge repair are on by default. In WinMac.app, add these custom switches for the test.

```text
WINMAC_METAL_F16_RNE=1
WINMAC_METAL_SINGLE_CLAMP=1
WINMAC_METAL_DISPLAY_SYNC=1
```

Enable log retention and add `WINMAC_PACE_32=1` for per-frame diagnostics. Toggle frame generation from F10 during play. Check the log for `MetalFX Frame Generation active` and compare `present_ms` across switches. With display sync disabled, presentation stalled for about one second per frame on the tested Mac. Check `projected=1` in the interpolation timings separately to verify that projection actually ran.

### Projected frames

On an Apple family 10 GPU with MetalFX frame generation available, the launchers turn projection on with frame generation (`WINMAC_METALFX_FG_PROJECT=1`, with `WINMAC_METALFX_FG_SPACING=1` and `WINMAC_METALFX_FG_EDGE=1`). Other GPUs keep MetalFX interpolation.

Look for `projected interpolation active` in the terminal. The switch leaves the render size, temporal upscaler, lighting and presentation timing alone. To go back to MetalFX interpolation, set `WINMAC_METALFX_FG_PROJECT=0`:

```bash
WINMAC_METALFX_FG_PROJECT=0 tools/macos/repro-native.sh "/path/to/<title executable>.exe"
```

The motion guard samples the repaired motion vectors on the GPU. During quick turns or fast local movement, MetalFX takes over until six quiet snapshots have completed. The guard reads completed work asynchronously, so the first frame of a sudden movement can still use projection. The log reports the first 24 changes of state. During sustained fast movement expect the usual MetalFX cost.

When the title supplies a separate overlay plane, the bridge projects the scene and draws the same overlay on both frames. This keeps the overlay out of the motion calculation.

For a single picture, the bridge looks for one final, blended six-vertex draw into the presented RGBA8 texture. It keeps a copy of the scene just before that draw and projects motion toward the middle of the frame interval. Nearer samples win overlaps. Where the final draw changed a pixel, the generated picture uses the current composite. A cut or a change between separated and combined pictures starts a new history.

Every output from 1280×720 to 3840×2160 is eligible with every render quality the launcher offers: a motion grid of up to 4,194,304 pixels, at least 43% of the output on a side and in nearly its shape. The first sizes measured were 1120×624 and 1280×720 for 1920×1080 on Apple family 10 (M5 Pro). Other sizes and unrecognized single-plane final passes use the regular MetalFX path. This switch does not select a resolution. The extra motion and depth history plus scratch buffers take about 14 MiB at 1280×720 with RG16F motion (18 MiB with RG32F), or about 56 MiB at 2560×1440 with RG16F motion (70 MiB with RG32F).

The final draw is a heuristic. Earlier UI, transparent details, newly visible surfaces and quick changes of direction can still produce artifacts. The colour guard is skipped on separated pictures because comparing the two scenes can erase the HUD.

Run `tools/macos/tests/fg-projection.sh` to check pass selection. On macOS 26+ with the matching SDK, `tools/metal/fg-projection/run.sh --time` compares the two interpolators using synthetic motion and an independently calculated midpoint. The reported GPU times cover interpolation, including clearing its buffers and updating history. Rendering, frame presentation and CPU preparation are outside the measurement.

### Texture data and shader cache

**Textures packed in BCPack.** Many of the title's textures are stored in Microsoft's BCPack format. WinMac unpacks them with the format's constant tables, built in (`crates/winmac-formats/src/bcpack-tables.bin`). `WINMAC_BCPACK_TABLES=<file>` reads another copy of the tables instead (a macOS or `Z:\...` path); you should not need it.

**Shader cache.** Native Metal launches prepare the pack before play by default. `WINMAC_PREWARM=0` skips preparation, `1` forces a rescan and `only` prepares shaders without starting the game. Automatic launches skip completed passes. Use a forced rescan after manually removing individual cache entries. Apple's converter output and the compiled GPU pipelines are kept too, in the `metal` folder beside the translated shaders (`target/wineprefix-play/drive_c/users/crossover/AppData/Local/winmac/cache/metal`), so later starts skip that work as well. New pipelines are saved in small batch files (`pipelines-*.metallib`) every 256 pipelines, 30 s after the first new one, and when the game quits. A new converter (a D3DMetal update) or GPU starts a new folder. `WINMAC_METAL_CACHE=<folder>` moves it; `WINMAC_METAL_CACHE=0` or `WINMAC_METAL_NO_CACHE=1` turns it off.

**Recent Metal pipelines.** After playing, you can prepare matching pipelines from your play history and exit. This is useful after a Metal cache reset if the pipeline history is still available. Use the same rendering options and cache folders as during play. For example, with hardware ray tracing run

```bash
RAYS=1 WINMAC_PREWARM=recent tools/macos/repro-native.sh "/path/to/game.exe"
```

In WinMac.app, choose **Settings → Speed and memory → Prepare recent** for the same one-time operation with your current settings. Follow progress under **Log**. The command reports progress, archive hits and additions. It can take several minutes. It skips the full shader scan and leaves the usual shader preparation setting unchanged. Without matching history it builds nothing. New scenes and pipelines the pack cannot reproduce still need work during play.

---

### DualSense launch defaults

In WinMac.app, open **Controls**. Just below **Control layout**, choose **Configure…**
next to **DualSense**. This works with PC, Xbox and Legacy layouts.
**Basic** shows native input, grip vibration, driving triggers
and the controller speaker. Selecting **Controller speaker → On** also enables the USB audio
observer and wired speaker trial. Speaker volume appears when these options are enabled.
An explicit **Trace only**, a zero USB strength or a saved F10 mute can still silence it.
**Temporary USB volume** requires separate permission in Advanced.
Expand **Advanced** in the dialog for braking, the speed limiter, prompts, touchpad, lights,
USB setup, radio and diagnostics. Collapsing it leaves all choices in effect.
The controller speaker requires USB. Over Bluetooth, navigation audio stays on the Mac.
The dialog saves changes for the next start. Native input defaults to off. Enable it on Metal
to use a connected DualSense. Wine input and its rumble switch stay separate.
The status line reports GameController capabilities. Only the runtime verifies USB audio, the game
build and the available observers. See [requirements and recovery](macos.md#native-dualsense-experimental-metal-only).

* Explicit pickers override the launcher's inherited environment. Default inherits the variable,
  then the script or runtime default. With the CLI, set the variables directly. Named switch sets
  fill missing values. These controls require no changes to the title profile or `winmac.toml`.
* Live DualSense choices in `settings.ini` override the corresponding launch defaults, including
  CLI levels. Select **Default** on an F10 row to follow the launcher again. An F10 selection
  cannot install a missing observer. The speed limiter requires launch permission even if saved on.
* Touchpad defaults combine `MAP` and `SWIPES`. Light defaults to custom with a six-digit `LIGHT`
  color, then game with `EFFECTS`, otherwise system. Numeric switches use decimal integers.
  Invalid CLI levels fall back to defaults. Check the dialog for invalid saved values before launch.
* **Reset DualSense** restores the dialog's launch settings, including button prompts and any old swipe override.
  Existing Advanced entries for managed switches move to the dialog when loaded. The reset leaves
  the selected control layout, saved F10 choices, Wine input and graphics alone.

### Changes on by default since v0.1.10, by Apple family

**Applies to:** measured on Apple family 10 (M5 Pro, 24 GB) only; families 7 to 9 (M1 to M4) are not tested.
Together they gave +2.0 to +3.2 fps and 3 to 6 ms less GPU time a frame with frame generation off (1920x1080,
Balanced, FSR 4, `RAYS=1`). Each one can be turned off on its own if it misbehaves on your Mac:

| Switch | Off with | What it does |
|---|---|---|
| `WINMAC_METAL_GPU_PAGE_PATCH` | `=0` | GPU page-table and released-descriptor patches go through ordered GPU copies, so streamed geometry no longer pops or shows black bands |
| `WINMAC_METAL_RT_TOP_REFIT` | `0`; launcher: `12` on Apple family 10 with `RAYS=1` | With `RAYS=1`, a number above 0 updates a top-level structure where it stands instead of building it again each frame, at most so many times in a row (12 is a good value). The title builds five a frame. Instances keep a place of their own in it, and the ray programs read the title's index from the instance's ID and contribution, so changing between 0 and a number translates the shaders again. A structure is still built in full when more than one instance in 16 is new. Measured on Apple family 10 (M5 Pro) only, 1728x1080 Balanced, drives on, off, off, on in one start: GPU 28.0 to 27.2 ms by day (twelve drives in two starts), 30.3 to 29.4 by night (eight), 0 GPU errors; 0.2 to 0.4 ms of processor time a frame. By night +1 fps, by day none, where the processor was the limit. With `WINMAC_SHADER_CLEAN_PASSES` 64 and 128, Series X, 2304x1440 Quality, a 60 s drive by day (M5 Pro): 25.3 fps (three runs) to 27.0 (six), 39.2 to 36.5 ms of GPU time. |
| `WINMAC_METAL_RT_CLAMP_PLAIN`, `WINMAC_METAL_RT_SANITIZE_FLOAT3` | `=0` | Out-of-range indices and broken vertices are cleaned before ray-tracing structures are built (`RAYS=1`). Bad vertices become NaN, which the hardware builder of family 9 and 10 and the older builder of families 7 and 8 may treat differently |
| `WINMAC_VIEW_SHAPE_PADDING` | `=0` | Unused fields of a view are zeroed so the view-shape table stays small |
| `WINMAC_COMPUTE_WAIT_MS` | `100` | Native Metal gives compute passes a separate wait budget per frame. This reduces skipped dispatches that feed later passes, including skinning and blendshapes during pipeline compilation. With `1000` (the default until 21 Dec 2026) a frame could wait a whole second while pipelines were compiled: with a cold pipeline cache the game ran at about 1 fps for some 45 seconds on an M5 Pro (family 10); `100` was fine in play there. Set `0` to use the shared budget. Applies to all Apple GPU families; not measured on families 7 to 9. |
| `WINMAC_PREWARM_METAL`, `WINMAC_NATIVE_PREBUILD` | `=0` | Shader preparation also builds Metal compute pipelines, natively on Apple Silicon |
| `WINMAC_METAL_REQ_TPG` | `=0` | Compute pipelines declare their threadgroup size to Metal |
| `WINMAC_METAL_MTL4_COMPILER` | `=0` | Apple families 9 and 10 (M3, M4, M5): pipelines are compiled and cached with Metal 4, also when a warm Metal 3 archive exists (the first launch after the switch prepares shaders again, about 3–4 minutes on an M5 Pro). Family 10: same frame rate and GPU time as Metal 3 on an M5 Pro, about 10 s faster loads. Family 9: a tester's M3 Max built 28,128 of 28,164 pipelines with Metal 4 and no failures and saw fewer freezes; frame rate not compared. Families 7 and 8 (M1, M2) keep a warm Metal 3 archive and move to Metal 4 only with `=1` or Prepare all pipelines; not measured there. **macOS 26: off by default**, since it ended the game at the start there (#484, Apple family 9). |
| `WINMAC_F16_LEAN` | `=0` | Every family: shorter 16-bit float roundings in translated shaders, the same results. About 2.5 to 3 ms less GPU time a frame on an M5 Pro (families 7 to 9 not measured, #374); the first launch translates every shader again |
| `WINMAC_NATIVE_F16` | `=0` | Every family since 20 Dec 2026 (measured on Apple family 10, M5, only): 16-bit float maths in translated shaders on the GPU's own half-float arithmetic. About 1.7 ms less GPU time a frame in the title's compute-graph programs when a crowd is in view (M5 Pro, per-program timing); the first launch translates every shader again. Other families: off, set `=1` to try |
| The performance switches of `m4max-seriesx` (#381): `WINMAC_FAST_MATH`, `WINMAC_FAST_FLUSH`, `WINMAC_FAST_MINMAX`, `WINMAC_FAST_LEGACY_MUL`, `WINMAC_DXIL_FAST_MATH`, `WINMAC_F16_HOST`, `WINMAC_HALVES_FAST_FIRST`, `WINMAC_HALVES_GROUP_SKIP`, `WINMAC_SHADER_CLEAN`, `WINMAC_METAL_REFLECTION_OPT`, `WINMAC_SHADOW_26`, `WINMAC_METAL4_CMD`, `WINMAC_MTL4_FX`, `WINMAC_METAL_FWD_PROGRESS`, `WINMAC_METAL_CONTENTION_RELIEF`, `WINMAC_METAL_BARRIER_FILTER`, `WINMAC_METAL_SCOPED_BARRIERS`, `WINMAC_METAL_DIRECT_INDIRECT_COMPUTE`, `WINMAC_METAL_SINGLE_CLAMP`, `WINMAC_METAL_TEX_HEAP_CACHE`, `WINMAC_METAL_SYNC_SCRATCH`, `WINMAC_PACKET_REUSE`, `WINMAC_METAL_HEAP_ASSIST`, `WINMAC_DSTORAGE_MEMCACHE`, `WINMAC_DSTORAGE_BATCH`, `WINMAC_HANDLE_FIX`, `WINMAC_XINPUT_ASYNC`; `WINMAC_METAL_IR_YIELD`, `WINMAC_METAL_F16_RNE` and `WINMAC_METAL_SERIAL_COMPUTE` at `0`; `WINMAC_MTL4_BLIT_COALESCE=2`; `WINMAC_METAL_BOUNDS=0` and `WINMAC_METAL_MTL4_COMPILER=1` on every family; `WINMAC_DSTORAGE_MEMCACHE_MB` 1024 (24 GB and more), 512 (16 GB) or 256 | `=0` each (`WINMAC_METAL_BOUNDS=1`, `WINMAC_METAL_IR_YIELD=1`, `WINMAC_METAL_SERIAL_COMPUTE=1` to undo those) | Every family since 20 Dec 2026. Measured on Apple family 10 (24 GB M5 Pro, hardware rays, FSR 4 1920×1080 Balanced, frame generation off, uncapped): 34.4 → 38.5 fps mean, frame time 32.2 → 27.7 ms; by the author on family 9 (M4 Max 36 GB). Families 7 and 8 (M1, M2) are not measured. The fast-maths switches relax float results around zeros, denormals and rounding. The first launch translates every shader again and prepares the Metal 4 pipelines |
| `WINMAC_SHADER_FORMS` | unset (the default) | Off by default: a file made by `tools/macos/tune-shaders.sh` that names, for single compute programs, the way of translating them that this Mac's GPU ran fastest. Results stay the same or get more exact, never less. A file holds for one Apple family, and a line of it only while the program's translation is the one that was timed. See [shader-tuning.md](shader-tuning.md). No effect measured yet on any family |
| `WINMAC_SHADER_TRIAL` | unset (the default) | Diagnostic: the programs of this file are made in several ways that take turns by the frame, for `WINMAC_METAL_GPU_TIMES=2` to time. `tools/macos/tune-shaders.sh` sets it |
| `WINMAC_SHADER_CLEAN_PASSES` | `223` on Apple family 7 (M1), unset on 9 and 10 (M3, M4, M5), `31` elsewhere | With `WINMAC_SHADER_CLEAN=1`, mask `223` adds two passes to `31`. Pass 64 drops old register values that nothing reads (47.3 to 45.9 ms a frame on M4 Pro). Pass 128 removes unnecessary thread group waits (44.2 to 43.6 ms on M4 Pro). With `RAYS=0`, the two passes gained about 3% on a base M1 (#667). On M1 Max they raised rendered fps from 16.28 to 16.77 in one stationary scene (Series S, `RAYS=0`, 1728×1080 Quality, frame generation on, two 45 s runs per setting with warm caches). Families 9 and 10 use the translator defaults, which include both passes. On M5 Pro, both passes with `WINMAC_METAL_RT_TOP_REFIT=12` raised 25.3 fps to 27.0, with about half the gain from the passes alone. Set `31` to turn off both passes. One more pass runs only when asked for: `1247` adds 1024 to the rest, which leaves out checks that a shader stays inside its thread group's shared memory where the thread's place in the group, masks and loop counts already say that it does. It touches only compute shaders with such memory, and is not measured yet. Another runs only when asked for: 2048 (`2271` with every other pass, `2079` with the older ones). Where a loop ends in two ways with different values, it writes the value itself on each way out, in place of a choice that Metal's compiler is reported to get wrong (M5 Pro, macOS 27.2); no picture in the title has been traced to it. Changing the mask translates shaders again on first use. |
| `WINMAC_METALFX_FG_UI_SPLIT` | (off by default) | Opt-in; see the frame generation rows above |
| `WINMAC_METALFX_CALM` | off | `0` to `1`: a step after MetalFX's temporal scaler that holds what blinks (railings, lamp arms, far windows: things thinner than a rendered pixel) near what it was, by at most this much. Metal 4 path, reversed depth. 0.2 ms at 2304x1440 on an M5 Pro; 0.8 is what was looked at |
| `WINMAC_METALFX_CALM_EDGES` | off | `1` lets `WINMAC_METALFX_CALM` also hold strong flicker (more than 20 %) where the picture has an edge as strong and stands nearly still: thin bars before a bright window |
| `WINMAC_METALFX_RIM` | off | `0` to `1` draws the outlines of what moves against its background smooth along their edge and leaves them unsharpened (Metal 4 path, with `WINMAC_METALFX_CALM`). At small render sizes they come out of the scaler in steps of a rendered pixel |
| `WINMAC_METALFX_SOFT_LIGHT` | off | `0` to `1` softens light that moves over things that do not, by about a rendered pixel, and leaves it unsharpened: sun through leaves, the shade of a car, reflections in glass (with `WINMAC_METALFX_RIM`). It has no motion vectors, so the scaler frays it |
| `WINMAC_METALFX_UNCOVERED` | off | `0` to `1`, Metal 4 path, with `WINMAC_METALFX_RIM`: what comes free behind something that moves (the wall behind a head) is mixed with its own last pictures, softened a little and left unsharpened for 12 frames, fading, as far as it trembles (what is clean at once stays sharp). It has no history in the scaler or in the title's noise filters and trembles for some ten frames otherwise. Tried on made-up pictures only (`tools/macos/tests/mfx-calm.sh`) |

## 7. `settings.ini`

The F10 menu writes `settings.ini` beside the saves:

```
<Wine prefix>/drive_c/users/crossover/AppData/Local/winmac/data/<title id>/settings.ini
```

The default prefix is `target/wineprefix-play` (set `WINEPREFIX` to use another). You can edit the file by hand with the game closed. Example:

```ini
[picture]
upscaler = temporal
frame_generation = on
frame_generation_cleanup = on
present_filter = metalfx
frame_counter = on

[controls]
mouse_speed = 1x

[dualsense]
dualsense_grip = 10
dualsense_boost = light
dualsense_pulses = on
dualsense_split = combined
dualsense_trigger = 10
dualsense_resistance = 20%
dualsense_adaptive = 5
dualsense_light = game
dualsense_audio = default
dualsense_gain = 10
dualsense_touchpad = map
```

With the native Metal launcher, an explicit `WINMAC_METALFX_FG=0` or
`WINMAC_METALFX_FG=1` overrides `frame_generation` for that launch.
`WINMAC_METALFX_FG_CLEAN` works the same way for `frame_generation_cleanup`.
Omit either switch to use its saved setting. Launching leaves the file
unchanged. You can still change and save either option in F10.

A value the option does not take is reported in the log and ignored. Keys from older versions are left in the file and not used.

---

## 8. When something is wrong

Fixes that depend on the chip are marked by Apple GPU family (M1 is 7, M2 is 8, M3 and M4 are 9, M5 is 10); the README's [Known issues and fixes](../README.md#known-issues-and-fixes) lists the ones you may have to switch yourself. An AI agent helping with setup must tell the user the entries for their chip.

| Symptom | Try |
|---|---|
| Input stops right after an update, or the mouse does nothing | Build the Metal bridge again (`sh tools/macos/metal-bridge.sh target/metal <mingw compiler>`). A bridge older than the program reads the wrong fields |
| A crash some seconds into the start after an update | The same: rebuild the bridge |
| Skin or other surfaces in one flat colour, `BCPack requests fail` in the log | The BCPack tables did not load: unset `WINMAC_BCPACK_TABLES`, or check the file it names (section 6) |
| Very slow first minutes | The in-game `Pipelines` row shows pending Metal pipelines. This queue can grow as you encounter new scenes, even after the shader pack scan finishes. |
| Black window | `WINMAC_METAL_RETINA=0` |
| Runs slow down after hours of play | App Nap or the wire limit: see [SLOW-RUNS.md](SLOW-RUNS.md) |
| A pad is not seen | [macos.md](macos.md), game controllers |
| Distant trees or buildings blink out for a frame | `WINMAC_WAIT_FOR_CULL=1`, or **Scenery flicker fix** in WinMac.app. It can lower the frame rate: see [Known issues and fixes](../README.md#known-issues-and-fixes) |

More switches, and the problems they solve: [macos.md](macos.md).

## Where the processor time goes

With the game running, in a second Terminal window:

```sh
tools/macos/cpu-sample.sh street
```

Go back to the game before the first sound and keep doing the same thing until the second one (about 25 seconds). The
word at the end only names the spot. The script writes one text file to your home folder and shows it in the Finder:

- the processor use of the game, `wineserver`, the shader compilers and everything else, as shares of one core;
- each busy thread's own code and system calls, by macOS's clock, with its name, and the context switches a second;
- by thread name, how much of its time a thread ran, yielded or waited, and in which library (from macOS's `sample`);
- the `WINMAC_` switches the game was started with.

It needs no password and changes no setting. Paths, user and computer names, and the names of other programs are left
out. While `sample` looks inside, for 8 of those seconds, the game may stutter, so don't measure the frame rate then.
Under Rosetta 2 thread names and macOS's own functions are visible, the game's and WinMac's own Windows code isn't;
the sampler in `crates/winmac-gpu/src/profile.rs` looks at that from inside the process. The regression test is
`tools/macos/tests/cpu-sample.sh`. The script was tried on a virtual Mac with a stand-in for the game, not with the game.
## Stutter log: what a long frame waited for

`WINMAC_METAL_HITCH_MS=<n>` writes a `metal hitch` line for every frame longer than `n` ms
(`tools/macos/play-logged.sh` sets 100). With `WINMAC_METAL_HITCH_WAITS=1` as well, the line
also gets `waits`; `docs/macos.md` names them.

## Metal frame pacing diagnostics

Set `WINMAC_PACE_32=1` before launch with a rebuilt Metal bridge. Save
stderr and the application's timestamped log together for one session.
Unset the variable and restart to disable the extra logging. Per-frame
logging and callbacks add overhead, so use this mode for diagnosis.

```sh
python3 tools/macos/frame-pace.py session.log > report.json
python3 tools/macos/frame-pace.py session.log --span 100:300 --span 300:500
```

Use actual `metal frame summary` frame numbers as endpoints. The first
endpoint is excluded and the second included. Without `--span`, the tool
uses the first and last summaries. At least two are required. Older logs
without `pace32` ticks still provide summary statistics. Times use UTC.

`interval_ms` measures consecutive bridge ticks. `display_ms` uses sorted
positive presentation timestamps, including generated frames. Missing
callbacks or zero timestamps alone do not prove dropped frames. `longest`
lists up to ten tick intervals with available hitch information. Sample
percentiles use the zero-based index `floor((n-1)*p)`.

For each generated, rendered, next-generated sequence with valid timestamps,
`generated_to_real_ms` and `real_to_generated_ms` give the two display gaps.
`pair_imbalance_ms` measures their absolute difference. Inspect the tail of
`display_ms` as well as the median. `interp_gpu_ms` covers the interpolation
command buffer including its final display pass. It excludes the earlier
motion snapshot and scene capture. `projected` counts projected frames
with valid GPU timing, so a fallback to MetalFX is visible in the report.

`fg_us` and `real_us` measure drawable acquisition. `cb_us`, `rc_us` and
`free_us` accumulate CPU time for command buffer commits, residency commits
and handle releases. Concurrent operations can overlap and counters may
straddle a tick boundary. `pending` and `peak` track outstanding timed
command buffers. Shader translation overlap is elapsed wall time, not a
measurement of time blocked on compilation.

## Metal 4 live command path (macOS 26+)

- **`WINMAC_METAL4_CMD=1`** *(default `0`)*: Opts into the Metal 4 command
  submission path (`MTL4CommandQueue`, `MTL4CommandAllocator` ring,
  `MTL4CommandBuffer`, `MTL4ArgumentTable`, unified compute/blit/RT encoding,
  disjoint upload/blit barrier coalescing, and TBDR fragment-only render pass
  pipelining) on macOS 26+ Apple Silicon GPUs supporting `MTLGPUFamilyMetal4`.
  Automatically falls back to Metal 3 on older macOS or GPUs. Works with both
  Metal 3 and Metal 4 (`WINMAC_METAL_MTL4_COMPILER=1`) pipeline archives and
  preserves `WINMAC_FSR4=1` and `WINMAC_METALFX_FG=1` via shared-event
  synchronization. When combined with `WINMAC_METAL_GPU_TIMES=1..4`, uses
  pooled `MTL4CounterHeap` timestamp heaps feeding the same per-stage summary.
- **`WINMAC_MTL4_TBDR_PIPE`** *(default `1`)*: Fragment-only `MTLFence`
  pipelining between consecutive render passes (`0` forces full render-stage
  waits).
- **`WINMAC_MTL4_BLIT_COALESCE`** *(default `1`)*: Coalesces disjoint buffer
  and texture blit barriers (`0` disables, `1` uses 64×64 tile-rounded texture
  regions, `2` uses exact texture boxes).
- **`WINMAC_MTL4_HALT_ON_FAULT`** *(default `1`)*: Halts further Metal 4
  submissions on fatal GPU faults (`AccessRevoked` / `iogpu=11`) or repeated
  timeouts (3 in 15 s) to protect WindowServer.
- **`WINMAC_MTL4_WAIT_SECS`** *(default `20`, range `6`–`60`)*: Bounded wait
  before tripping the Metal 4 halt breaker on a stalled ring slot.
- **`WINMAC_MTL4_MESH_WAR`** *(default `1`)*: Toggles an unused mesh/object
  argument-table slot before mesh draws to work around macOS 26 dirty-tracking
  issues.
- **`WINMAC_MTL4_CLAMP_BARRIER=1`** *(default `0`)*: With
  `WINMAC_METAL_DIRECT_INDIRECT_COMPUTE=0`, a barrier in the open compute
  encoder orders the clamping of indirect dispatches before the dispatches,
  instead of a new encoder after every batch of them. The dispatches still run
  from the clamped copies. 1,000 small indirect dispatches in 500 batches take
  2.1 ms of GPU time instead of 27 on an M5 with 10 GPU cores
  (`tools/macos/tests/clamp-barrier.sh`, which also checks that every dispatch
  runs with the arguments written just before it). Tried on Apple family 10
  only, and not measured in the title.
- **`WINMAC_MTL4_RT_SPLIT`** *(default `0`, disabled)*: Optionally splits
  compute encoders after N indirect compute dispatches to aid debugging
  long-running IOGPU command buffers.
- **`WINMAC_MTL4_FX`** *(default `1` when `WINMAC_METAL4_CMD=1`)*: Encodes
  `MTL4FXTemporalScaler`, `MTL4FXSpatialScaler`, and
  `MTL4FXFrameInterpolator` inline on the Metal 4 command queue (eliminating
  cross-queue handoffs during upscaling and presentation, while keeping
  `WINMAC_FSR4=1` on its shared-event Metal 3 bridge). Set `WINMAC_MTL4_FX=0`
  to force the Metal 3 MetalFX fallback for A/B testing. Not measured on any Apple family yet.
- **`WINMAC_MTL4_QUEUE_RECOVERY`** *(default `1` when `WINMAC_METAL4_CMD=1`)*:
  Replaces a Metal 4 command queue (`mtl4_queue` or `mtl4_disp_queue`) with a
  fresh `MTL4CommandQueue` on the same device when macOS revokes it, hits
  repeated timeouts, or silently ignores submitted work while advancing fences
  (capped at 32 replacements before falling back to the halt breaker). Adapted
  from earlier GPL-3.0-or-later projects (see NOTICE). Set `0`
  to disable queue replacement and keep the immediate halt breaker. Not measured on any Apple family yet.
- **`WINMAC_MTL4_GPU_TRAIL`** *(default `1` when `WINMAC_METAL4_CMD=1`)*:
  Stamps a lightweight GPU breadcrumb serial at the end of each Metal 4
  submission and keeps a 64-entry ring of bound pipeline handles and
  draw/dispatch/RT counts so any fault or silent queue skip logs the first
  uncompleted submission. After the first 16 error reports, the first fault on
  each replacement command or display queue can still print a diagnostic. Trail
  dumps retain their half-second rate limit. Set `0` to disable the trail and
  the extra reports. Applies to all Apple families using Metal 4. Synthetic
  replacement faults tested on M2 Max (Apple family 8) only.
- **`WINMAC_MTL4_TEST_QUEUE_REPLACE`** *(default `0`, test-only)*: When set to
  a positive submission count `N`, forces a live `MTL4CommandQueue`
  replacement once `last_serial >= N` and probes the replacement queue.
- **Note on `WINMAC_METAL_GPU_TIMES` with `WINMAC_METAL4_CMD=1`:** Metal 4
  `MTL4CounterHeap` timestamps (`writeTimestampIntoHeap:`) drain prior GPU work
  in the command buffer; use `WINMAC_METAL_GPU_TIMES=1..4` for pass attribution
  and leave it off (`0`) when benchmarking frame rate.


