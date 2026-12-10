# VIvid-8GB

VIvid-8GB is a Windows compatibility runner for an Xbox Series title, built to run on graphics cards with 8 GB of VRAM. It is developed and measured on an AMD RDNA 3 card; its newest speed-ups are CPU-side and not specific to AMD.

You bring your own legally obtained copy of the game; nothing from the game is in this repository.

## Requirements

- Windows 10 or 11, 64-bit
- A CPU with AVX2, and 16 GB of RAM or more (32 GB recommended)
- A DirectX 12 graphics card with Shader Model 6.6 and mesh shaders, and 8 GB of video memory or more
- Your own copy of the game, kept outside the VIvid folder

**NVIDIA and Intel cards:** VIvid has so far been tested only on an AMD Radeon RX 7600. Other DirectX 12 cards that meet the requirements should work, and AMD FSR runs on them too, but nothing is guaranteed yet. Testers are very welcome: if you try another card, please [open an issue](https://github.com/Awakelol/VIvid-8GB/issues) with your PC, the version, the build code (shown on the F3 panel), the profile, your frame rate and what you saw. Every report helps.

## Quick start

1. Download the latest release, or [build from source](#build-from-source).
2. In the VIvid folder, run `configure.cmd` once and point it at your game folder, then start `series-s.cmd` (or `series-x.cmd`).

3. In game, press **F1** for the settings menu. **F3** shows the stats panel; press it again to switch between Compact, Standard, Detailed and Off.

Community launchers work too: add this repository as a custom runner and pick Series X or Series S. The [setup guide](docs/setup-and-quickstart.md) covers every option.

## Profiles

| Profile | Aims to | Default picture |
| --- | --- | --- |
| **Series S** | put performance first, with as much quality as that allows | 1080p output, AMD FSR on Quality |
| **Series X** | fit the full picture into low-VRAM cards without giving up quality | 4K output, rendered at 1080p |

Every default can be changed in the **F1** menu, which has presets from Ultra Performance to Ultra. Settings marked LIVE change at once; the others apply when the game next starts.

## Stats panel

**F3** cycles the stats panel through Off, Compact, Standard and Detailed; the **Stats panel** page of the F1 menu picks the one shown at start. Compact is one line with FPS, 1% low, frame time and whether the GPU or the CPU is holding the frame rate back. Standard adds the frame-time graph, stutters, GPU, CPU, VRAM and RAM load and the active picture settings. Detailed adds where each frame's time goes, memory details, your PC's parts and two minutes of history. The panel sits at the top-left corner and scales with the window height.

## Performance

Version 1.0.0 on a Radeon RX 7600 8 GB, Ryzen 7 5700X, 32 GB RAM, frame generation off. Median frames per second (figures marked * are from the previous version and are being re-measured):

| Scene | Series S | Series X |
| --- | ---: | ---: |
| Walking around (free roam) | 30.9 | 9* |
| Boat (open world, cutscenes) | about 25 | 10.5* |
| Prison (opening) | 25-27 | 12.5* |

In long sessions (30 minutes and more) the frame rate still drops as video memory fills; the next patch fixes this.

AMD FSR frame generation is available in the F1 menu. It roughly doubles the frames you see but not how fast the game responds, and it works best from a higher base frame rate.

## Known issues

- Short hitches, most of all while driving through new areas.
- Textures can arrive late at high speed (objects briefly pink, green or missing).
- An occasional crash in the boat scene on the Series S profile.
- Long free-roam sessions on an 8 GB card can crash after 10 to 15 minutes, when video memory runs close to its limit.
- Interiors look flatter than on the console, because ray tracing is off by default.
- On AMD cards the game can close while it enters the world on the boat: the graphics card stops in the first seconds (about 1 in 3 boat starts on the test PC). Workaround: **F1 > Advanced > Host ray tracing: Off**, or `LARP_HOST_RT = 0` in `vivid.ini` beside `launcher.cmd`. Ray-traced shadows are then off.
- This version's ray-tracing fixes are untested on NVIDIA cards.
- A build run through a community launcher's custom runner has no FSR unless `LARP_FSR_PATH` names the `bin\fsr` folder from the release zip.

More details and workarounds are in the [known faults](docs/KNOWN-FAULTS.md). To report a problem, open an issue with your PC specs, the version and the build code (shown on the F3 panel), the profile, and the log zip made by `bin\VIvid.exe zip-logs` in the VIvid folder. VIvid will never ask you to paste a command from the internet; if someone in an issue does, do not run it.

## Build from source

Install Git, Rust through rustup, and Visual Studio Build Tools (Desktop development with C++ and the Windows SDK). Then, from the checkout:

```powershell
cargo build --release --locked -p larp
```

This produces `target\release\larp.exe` (`VIvid.exe` in the release).

## Versions

Current version: **1.0.0**. The [changelog](CHANGELOG.md) lists what changed in each release.

## Credits and license

VIvid is free software under the GNU GPL version 3 or later and builds on the VIctory project and its community forks; see the [credits](CREDITS.txt) and the [license](LICENSE). Third-party code keeps its own notices in the source files.
