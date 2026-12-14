# VIvid-8GB

Current version: **1.1.0** · Windows 10 and 11 · 64-bit

VIvid runs an Xbox Series game on Windows. Bring your own legally obtained, unpacked copy. No game files are included.

**On a low-VRAM card**, start with Series S, ray tracing on and frame generation off. For the [measured settings](#performance), choose **Balanced** in F1. This preset uses **FSR Quality**.

## Contents

- [What it does](#what-it-does) and [requirements](#requirements)
- [Install and play](#install-and-play)
- [The launcher](#the-launcher)
- [In the game](#in-the-game)
- [Picture quality](#picture-quality), [memory](#memory) and [frame generation](#frame-generation)
- [Performance](#performance) and [measuring performance](#measuring-performance)
- [Running without the launcher](#running-without-the-launcher)
- [Troubleshooting](#troubleshooting), [known issues](#known-issues) and [reporting a problem](#reporting-a-problem)
- [Building from source](#building-from-source), [versions](#versions) and [credits and license](#credits-and-license)

## What it does

VIvid translates graphics work for DirectX 12 and supports full ray tracing on low-VRAM cards. High-VRAM cards have more room for detailed textures and higher resolutions. The profile tells the game which console to target.

| Profile | When to choose it | Example picture settings |
| --- | --- | --- |
| **Series S** | Start here on a low-VRAM card, or if smooth movement matters most. | Balanced preset, 1080p output from roughly 720p with FSR Quality |
| **Series X** | Try this for more detail once you know how much memory and frame time you have to spare. | High preset, 4K output from 1080p with FSR Performance |

Choosing a profile leaves your saved picture settings in place. Use an F1 preset to change both.

## Requirements

- Windows 10 or 11, 64-bit
- A CPU with AVX2, and 16 GB of RAM or more (32 GB recommended)
- A DirectX 12 graphics card with Shader Model 6.6 and mesh shaders, and 8 GB of video memory or more
- Your own copy of the game, kept outside the VIvid folder

The measurements below come from an AMD Radeon RX 7600. NVIDIA and Intel cards meeting the requirements are unverified for this release. AMD FSR is also an option on other brands of GPU. Full ray tracing needs DirectX Raytracing tier 1.1. If you try another card, please [report how it runs](#reporting-a-problem).

## Install and play

### Step 1 — Download the release ZIP

Download the packaged Windows ZIP from **Releases** on this project’s GitHub page. The source archives and a standalone `VIvid.exe` lack the complete runtime.

### Step 2 — Extract the whole ZIP

Choose a new folder you can write to, such as `D:\Games\VIvid-1.1.0`. Keep it outside the game folder and outside `Program Files`. Extract everything before you start the launcher.

Keep `VIvid-launcher.exe` beside `options.ini` and the command scripts. Leave `VIvid.exe`, `launch.ps1` and `shader-replace\` inside `bin\`.

### Step 3 — Choose the game folder once

Start **`VIvid-launcher.exe`**. Select **Settings → Game folder → Change**. Play also opens the picker if the folder is missing.

Choose the folder containing `game_scarlett_master.exe` and the game archives. The picker also checks a `Content` subfolder. It saves the path in `game-dir.txt`.

### Step 4 — Pick Series S or Series X

Choose a profile at the top. Check **PC check** for missing files before you start.

### Step 5 — Press Play

Keep both windows open. Allow **about 20 to 30 minutes** for a full first shader translation. Time varies by PC. The launcher shows pipeline progress and an estimate when available.

Input can stay locked while pipelines compile. Let the counter finish. Later starts reuse the cache. Shader changes can trigger another long wait.

### If Windows shows a blue SmartScreen warning

Windows may flag an unsigned program. Only proceed if you trust the file and downloaded it from this project’s GitHub release. Choose **More info**, verify the program name and select **Run anyway** if offered. Otherwise cancel.

### Good to know

These paths are relative to the folder containing the launcher.

| Path | What lives there |
| --- | --- |
| `game-dir.txt` | The location of your game |
| `data\7952987A\saves\` and `data\7952987A\storage\` | The two parts of the game profile. Back them up together. |
| `data\7952987A\settings.ini` | Picture and other in-game settings |
| `cache\` | Reusable shader and pipeline data |
| `logs\play.log` | The latest run. A new start replaces it. |
| `logs\system.log` | PC and Windows details for troubleshooting |
| `logs\progress.txt` | Pipeline progress used by the launcher |

**Updating** — Close the game and launcher. Back up `data\`. Extract the new version into a fresh folder. Copy `data\`, `cache\` and `game-dir.txt` into it. Keep the old folder until your save loads.

Compare your old INI files with the new defaults before copying custom settings.

## The launcher

### Home

Home checks the game folder, shader pack, GPU and pagefile. Watch startup progress here. Save before using **Stop**.

**Last session** needs at least 30 seconds in the world. It shows average FPS, 1% low, play time, profile, GPU device loss and a frame-time chart.

After a crash, use **Report a problem** or **Open log folder** before pressing Play again.

### Settings

Close the game to change the launch settings. The launcher saves your selection as you change it.

| Control | Choices and effect |
| --- | --- |
| **Game folder** | **Change** points VIvid at a different game installation. |
| **Use recommended** | Applies a group of settings for the detected GPU. If the launcher can't read video memory, it asks you to choose a profile. |
| **Upscaler** | FSR, DLSS or Off. Off uses the game's own scaling. DLSS requires a compatible NVIDIA RTX card. |
| **Ray tracing** | On by default. Off is useful for diagnosing a startup failure. It changes lighting and reflections. |
| **Frame generation** | Off, 2×, 3× or 4×. Off disables every generator. Supported multipliers depend on the generator. |
| **Frame generator** | Auto, FSR, XeSS or DLSS. Choosing a generator alone leaves generation off until you choose a multiplier. |
| **Frame-rate cap** | 30 by default, or 40 or 60 FPS. This applies before generation and overrides the F1 cap. |

**Use recommended** picks Series S on low-VRAM cards and can lower texture detail by one level. It sets Balanced upscaling and a 30 FPS cap. It chooses DLSS on NVIDIA and FSR otherwise. It disables generation, selects FSR as generator and resets several latency, pipeline and compiler settings.

The launcher stores the cap and XeSS launch multiplier in `options.ini`. The console profile and ray tracing override go in `vivid.ini`. It shares the upscaler, frame generator and generation setting with F1 through `data\7952987A\settings.ini`.

### PC check

PC check adds RAM and overlay checks. **Pick** fixes the game path. For a missing shader pack, extract the ZIP again. A detected GPU may still lack required DirectX features.

For pagefile warnings, **Fix** opens Windows Performance Options. Leave space on the system drive for a managed pagefile to grow. Use **Check again** after changes.

### Updates, Report a problem and About

- **Updates** shows the installed version and release notes. Use **Show all** for longer notes, **Check again** to refresh the latest release and **Open on GitHub** to get it. Follow the update steps above.
- **Report a problem** opens the log folder or creates a ZIP and opens the issue form. You choose whether to attach the ZIP and submit the report.
- **About** has the license information and links to the repository, releases and issues.

## In the game

### F1 settings menu

Press **F1** or **F10**, **View + Menu** or **LB + RB + View** to toggle the menu.

| Action | Keyboard | Controller |
| --- | --- | --- |
| Move between rows | Up / Down | D-pad or left stick |
| Change a value | Left / Right | Left / Right |
| Next or previous page | Tab or Page Down / Page Up | RB / LB |
| Apply a preset or use a tool | Enter | A |
| Back | Esc | B |

**LIVE** rows apply during play. Other rows explain when to restart. **(env)** means a launch setting controls that value.

| F1 page | What you can adjust |
| --- | --- |
| **Picture** | Console, output resolution, upscaler, mode, sharpening, frame cap, scaling, anti-aliasing, motion blur, exposure and gamma |
| **World** | Crowd and traffic density, distance detail and when small objects disappear |
| **Memory** | Texture detail, texture limits and advanced graphics memory settings |
| **Frame generation** | Multiplier and generator |
| **Display and info** | Borderless window, sync interval, NVIDIA Reflex, AMD Anti-Lag 2 and language |
| **Stats panel** | Mode, size, corner, opacity and visible sections |
| **Controls** | Mouse and keyboard mode and first-person view |
| **Tools** | Open the settings folder, reset defaults or clear shaders and restart |
| **Advanced (for tests)** | Pipeline, memory and ray tracing experiments and untested game options. Leave these at their defaults for normal play. |

Reset and shader clearing require a second confirmation. **Clear shaders and restart** sets the old translated cache aside. Expect another long startup.

### Presets

Select a preset with Left or Right and press Enter. Console and output change on the next start.

| Preset | Profile | Output | FSR mode |
| --- | --- | --- | --- |
| Ultra performance | S | 1920 × 1080 | Performance |
| Performance | S | 1920 × 1080 | Balanced |
| Balanced | S | 1920 × 1080 | Quality |
| Quality | S | 1920 × 1080 | Native |
| High | X | 3840 × 2160 | Performance |
| Ultra | X | 3840 × 2160 | Quality |

### Keys and mouse

**F3** or **F9** cycles through Off, Compact, Standard and Detailed. **Alt + Enter** toggles borderless mode. **F7** toggles first-person view.

With mouse and keyboard enabled, click inside the game window to capture the mouse. **F6** releases or recaptures it. Use `[` and `]` to change sensitivity. The packaged `bindings.ini` maps these controls.

| Action | Default input |
| --- | --- |
| Move or steer, look around | WASD, mouse |
| Accelerate or fire, brake or aim | Left mouse, right mouse |
| Sprint or confirm | Shift or Enter |
| Jump or handbrake, enter or leave a vehicle | Space, F |
| Reload or go back | R or Backspace |
| Left and right bumpers | Tab and Q |
| Stick clicks | Ctrl and middle mouse |
| D-pad, View, Menu | Arrow keys, V, Esc |

Edit `bindings.ini` with the game closed. Set `bindings_only = on` in `options.ini` to use only those bindings. For button icons, `prompts = auto` selects keyboard, PlayStation or Xbox prompts. You can force `keys`, `playstation` or `xbox`.

## Picture quality

### Choose an upscaler

The GPU draws at render resolution, then scales to output resolution. Try a lower render size if F3 shows a GPU limit.

- **FSR** uses FSR 4 on supported AMD cards and FSR 3.1 otherwise. Try Quality first at 1080p. If you need more speed, compare Balanced and Performance in the same scene.
- **DLSS** is available on compatible NVIDIA RTX cards. The launcher disables its DLSS choices when it doesn't detect NVIDIA hardware.
- **Off** leaves scaling to the game. The game's own scaler renders at about two thirds of the output width and height. To render at full size with FSR or DLSS, choose **Native** in F1.
- **XeSS** is a frame generator in this build. It isn't a choice in the Upscaler row.

In **F1 → Picture**, Native uses 100% of each output dimension, Quality 67%, Balanced 58%, Performance 50% and Ultra performance 33%, rounded to multiples of 16 pixels. Adjust sharpening with FSR or DLSS.

### Ray tracing and indoor light

Earlier crash workarounds rejected some streamed geometry. Missing objects made indoor light look cold. Leave **Ray tracing** on. VIvid keeps these objects by default for lighting closer to the console picture.

A separate default check catches invalid animated vertices before the GPU builds the scene.

### Texture detail

**F1 → Memory → Texture detail** offers Full, 1 level down and 2 levels down. Try a level higher for soft faces, or lower for detail that flickers as memory fills.

## Memory

Textures, geometry, ray tracing and frame buffers share VRAM. F3 shows usage against the Windows budget, which may be smaller than the card’s capacity.

Start with `stream_budget = default`. On low-VRAM cards the runner requests about a third of the smaller of the Windows graphics budget and physical VRAM for streaming.

A manual limit in MB replaces that automatic request. It can only lower the game’s own limits of 3977 MB for Series S and 6236 MB for Series X. A high override may allow more streaming than `default`.

If VRAM stays full, try Series S and lower texture detail. Then test `stream_budget = 2000` and restart. Restore `default` if textures load and disappear repeatedly.

## Frame generation

Generation starts **off**. Extra images smooth motion, but controls still respond at the underlying game rate. Stabilize that rate first.

1. Open **Settings** in the launcher. Choose **Frame generator** and a supported **Frame generation** multiplier.
2. For a first test, choose **FSR** and **2×**. FSR supports up to 2×. **Auto** tries DLSS where available and otherwise uses FSR. The presence of 3× and 4× buttons does not guarantee support on your card.
3. For **Intel XeSS**, explicitly choose XeSS and 2×, 3× or 4×. The first use downloads Intel's SDK (77 MB) into `bin\xess\`. Wait for it to finish. **Skip** cancels the download and **Retry** tries again. Starting before it's ready can leave this run using the game's own generation path.
4. Press **Play**. Compare motion, input response and the HUD with the same scene at Off.

Off in F1 stops generation immediately. To switch to or from XeSS or change its multiplier, exit the game and restart it through the launcher.

AMD Anti-Lag 2 pauses while frame generation is active. If a generated picture flickers or goes black, turn generation off first, then see [troubleshooting](#troubleshooting).

## Performance

Version 1.1.0 on a Radeon RX 7600 8 GB, Ryzen 7 5700X, 32 GB RAM: Series S profile (1080p output, AMD FSR Quality), full ray tracing, frame generation off. Average frames per second and 1% lows over 4 to 13 minutes:

| Scene | Average FPS | 1% low |
| --- | ---: | ---: |
| Walking around the house (free roam) | 27-29 | 14-18 |
| Road (free roam) | 28-31 | 18-24 |
| Boat (open world, cutscenes) | 30-31.5 | 12-14 |
| Prison (opening) | 29 | 16-18 |

The Series X profile has not been re-measured for this version.

Frame generation (AMD FSR or Intel XeSS) can be turned on in the launcher or the F1 menu. It roughly doubles the frames you see but not how fast the game responds, and it works best from a higher base frame rate. It stays off unless you turn it on.

## Measuring performance

Press **F3** to cycle modes. **F1 → Stats panel** sets the starting mode and layout.

| Mode | What to read |
| --- | --- |
| **Compact** | FPS, 1% low, frame time and whether the CPU or GPU is limiting the rate |
| **Standard** | Adds the frame-time graph, stutters, GPU and CPU load, VRAM, RAM and active picture settings |
| **Detailed** | Adds a breakdown of frame time, memory details, PC hardware and two minutes of history |
| **Off** | Hides the panel |

**Frame time** measures the gap between frames. At 30 FPS, even spacing is about 33.3 ms. Spikes show pauses that an average can hide.

**1% low** describes the slower frames. Higher is better. F3 averages the slowest 1% of frame times from the last minute and converts that time to FPS. The launcher's **Last session** estimates the 99th-percentile frame time over gameplay and converts it to FPS. Those numbers can differ even on the same run.

Compare the same route from the same save with generation off. Keep the cap fixed, change one setting and compare the average, lows and graph.

## Running without the launcher

Run `configure.cmd` and enter the folder containing `game_scarlett_master.exe`. Repeat if it moves. Then run `series-s.cmd` or `series-x.cmd`. Both scripts use `bin\launch.ps1`.

**Check the saved profile.** The `console` setting in `vivid.ini` wins. Without it, `series-s.cmd` requests Series S and `series-x.cmd` uses automatic detection, which can pick S on low-VRAM cards. To force X, use the example below.

### options.ini

Edit `options.ini` beside the scripts with the game closed. A semicolon starts a comment. The scripts read it on every launch.

| Setting | How to use it |
| --- | --- |
| `frame_rate = 30` | Choose 30, 40 or 60. Use `default` to leave the choice to the game settings. |
| `stream_budget = default` | Keep automatic memory management or try a lower streaming limit in MB. |
| `compile_threads = max` | Uses all CPU threads. Try `default` or a number from 1 to 32 if compiling causes trouble. |
| `pipeline_hold = all` | Wait for previously made pipelines at startup. `drawn` prioritizes those used in earlier sessions and leaves other work for play. |
| `pipeline_wait = full` | Wait for a required pipeline. A number such as `8` limits the wait in milliseconds for draws that can be skipped. Some objects may disappear for a frame. |
| `cpu_cores = fast` | Prefer faster cores or cores with more cache. Try `free` to let Windows schedule threads. |
| `gpu_debug = on` | Keep GPU crash details in `logs\play.log`. Leave this on for reports. |
| `game_taa = keep` | Keeps the game's temporal anti-aliasing during upscaling to reduce flicker on thin lines. |
| `darner_mouse = default` | Leave mouse mode to F1, or set `on` to request mouse and keyboard at launch. |
| `xess_fg = off` | For manual XeSS launches, match `2`, `3` or `4` to the multiplier and choose XeSS in the saved picture settings too. |

### vivid.ini

F1 stores next-start switches in `vivid.ini` beside `options.ini`. This example requests Series X with ray tracing enabled.

```ini
[env]
console = series-x
LARP_HOST_RT = 1
```

Edit the existing `[env]` section if present. Use `series-s` to force S. Remove `console` for automatic or script selection. Play writes the launcher profile here.

The script clears inherited `LARP_*` variables. Values it sets override `vivid.ini`. See [environment variables](docs/environment-variables.md).

## Troubleshooting

### Black screen or no input

- Check Home for pipeline progress. If the count is increasing, keep the windows open.
- Check **PC check → Shader pack**. A missing `shader-replace` folder means you need the full ZIP. Extract it again into a clean folder.
- If the picture went black after enabling frame generation, switch it off in the launcher. Close overlay tools listed by PC check.
- On a laptop with two GPUs, open **Windows Settings → System → Display → Graphics**. Add `bin\VIvid.exe` and choose the high-performance GPU.

### Crash at startup or while entering the world

1. Pack the logs before another start. Note whether the crash happened during compilation, at the loading screen or after you could move.
2. Check the game path, RAM and pagefile. If the crash happens during shader compilation, try `compile_threads = default`.
3. Retry with Series S and generation off. If you changed several options, use **Settings → Use recommended** and check the ray tracing setting separately.
4. If it still fails, include the last error or exit code in your report. A device-removed message alone doesn't identify the cause.

### NVIDIA RTX won't start

Turn **Settings → Ray tracing** off, or set `LARP_HOST_RT = 0` under `[env]` in `vivid.ini`. Retry and report the driver and result. This RTX workaround is unverified for 1.1.0.

### AMD Radeon options

Test one `options.ini` change at a time. Translation changes can trigger a full recompile.

| Symptom | What to try |
| --- | --- |
| RX 9000 stays black without frame generation | Try `wave_lanes = 32`. Expect a full shader translation. |
| RX 9000 goes black only with FSR generation | Try `fsr_fg_version = 3.1`. |
| FSR generation stutters, flickers or shows black frames | Try `fg_proxy = off` to change frame pacing. |
| A cutscene crashes with generation on | Test `fg_hudless = off`. The HUD may smear during movement. |
| RX 6000 crashes entering the world | Keep `heap_first_lane = default` and `heap_nonuniform = default` for the RX 6000 fixes. Forcing the first setting on newer cards can turn water and lights green. |
| RX 9000 crashes in a mission cutscene | Check `amd_leave_out = default`. This already skips a problem shader on RX 9000. |

For repeated AMD device losses, leave `no_live_quads = default` and collect logs. Setting it to `all` can make the first driver compile take hours.

### Hitches, soft textures or a missing save

- **Driving stutter:** Watch the frame-time graph and VRAM together. If the budget is full, try the [memory steps](#memory). If memory looks healthy, compare `cpu_cores = free` or a limited `pipeline_wait` against the defaults.
- **Soft textures:** Check Texture detail before increasing sharpening. Sharpening cannot restore detail the game has unloaded.
- **Missing save after an update:** Close the game before starting a new save. Check for both `saves\` and `storage\` directly under `data\7952987A\`. Restore the backup if either is missing.

## Known issues

- Short hitches, heaviest during gunfights and while driving into the city.
- Texture detail can switch between sharp and smooth on faces, clothes and cars while video memory is close to full.
- Near the city, roads, buildings and people can appear plain or low-detail for a second before they load.
- Faces and skin can look too smooth, and the picture has little sharpening.
- A faint blue edge where water meets objects.
- The map can get stuck.

More details and workarounds are in the [known faults](docs/KNOWN-FAULTS.md). To report a problem, open an issue with your PC specs, the version and the build code (shown on the F3 panel), the profile, and the log zip made by `bin\VIvid.exe zip-logs` in the VIvid folder. VIvid will never ask you to paste a command from the internet; if someone in an issue does, do not run it.

## Reporting a problem

Choose **Report a problem** before another run. File Explorer selects the ZIP. Attach it to the issue yourself. If the form fails to open, use **About → Issues**.

Without the launcher, run this in PowerShell from the VIvid folder.

```powershell
.\bin\VIvid.exe zip-logs
```

Find `vivid-logs-*.zip` in `logs\` or the VIvid folder. It contains build details, logs and settings. It masks usernames in common Windows paths. Review it for other private information.

Include hardware, driver, Windows version, VIvid version, F3 build code and picture settings. Give steps to reproduce the issue and what you saw. Add a screenshot for visual problems.

## Building from source

Install Git, Rust through rustup, and Visual Studio Build Tools with **Desktop development with C++** and the Windows SDK. Run this command from the checkout.

```powershell
cargo build --release --locked -p vivid
```

The result is `target\release\VIvid.exe`. The packaged location is `bin\VIvid.exe`. Keep the rest of the runtime package alongside it.

The [launcher](launcher/) is a separate Rust workspace using Tauri 2. Its [Cargo manifest](launcher/src-tauri/Cargo.toml) defines the `VIvid-launcher` binary. The [Tauri configuration](launcher/src-tauri/tauri.conf.json) points to [launcher/ui](launcher/ui/) for the interface.

## Versions

Current release **1.1.0**. See the [changelog](CHANGELOG.md) for earlier changes and **Updates** in the launcher for the packaged release notes.

## Credits and license

VIvid builds on the VIctory project and its community forks. See [CREDITS.txt](CREDITS.txt) for acknowledgments. The runner is free software under the [GNU GPL version 3 or later](LICENSE). The launcher is licensed under GPL-3.0-only. Third-party code retains its own notices.
