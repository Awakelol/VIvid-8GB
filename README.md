# VIvid-RDNA

VIvid-RDNA is a Windows compatibility runner for an Xbox Series title, built to run on graphics cards with 8 GB of VRAM. It is developed and measured on an AMD RDNA 3 card; its newest speed-ups are CPU-side and not specific to AMD.

## Website and downloads

- [Project repository](https://github.com/Awakelol/VIvid-RDNA) hosts the source and issue tracker.
- [Releases](https://github.com/Awakelol/VIvid-RDNA/releases) lists available downloads. Extract `VIvid-RDNA-community.zip` if it is available, or build from source below.

## Run

Use Windows 10 or 11 x64, an AVX2 CPU, at least 16 GB of RAM, and a DirectX 12 GPU with Shader Model 6.6 and mesh shader support. Bring your own legally obtained game files. Keep them outside the runner folder.

Set up the x64 DirectX 12 Agility SDK beside the packaged `VIvid.exe` or your source build as described in the tester guide. Open PowerShell in the extracted folder or in your built source checkout. Replace the placeholder with your game folder.

```powershell
.\scripts\play.ps1 -Community -Exe '<your game folder>'
```

To use a community launcher, add this repository as a custom runner. `cargo build --release` builds `target\release\victory.exe`. Pick Series X or Series S in the launcher and the runner applies its measured defaults automatically. Follow the tester guide to place the Agility SDK in `D3D12` next to the built executable. [Tester guide](docs/TESTING.md#start-a-run)

What each profile aims to achieve: **Series X** fits the full picture into low-VRAM cards without giving up quality; **Series S** puts performance first, with as much quality as that allows.

Series X defaults to 3840 by 2160 output at 0.5 render scale, the eye fix, and 1536 MiB of VRAM headroom for render targets. Series S defaults to 1920 by 1080 output, a runner render scale of 1.0, and thin lists (`VICTORY_THIN=1` with `VICTORY_THIN_EXTERNAL=1`; set `VICTORY_THIN=0` to turn them off). Existing environment settings take precedence. Configure the PC FSR DLL explicitly to use it. Set `KLBF_DEFAULTS=0` to disable the built-in launcher defaults.

Set `VICTORY_SETTINGS=1` before launching to enable the in-game settings menu, which defaults off. Press **F1** to open it. A fresh start without an explicit console uses Balanced. Saved settings apply on the next start, with explicit environment settings taking precedence. Set `VICTORY_SETTINGS_OVERRIDE_CLI=1` to let a saved console take precedence over `--console`. Changes that apply at the next start are shown in orange italics; only values you change are saved. [Tester guide](docs/TESTING.md)

On an 8 GB card, start with 4K output at render scale 0.5 (1080p render), or use Series S at 1080p output. On cards with 12 GB or more, start with 1440p render. Community scores use 4K output, 1440p render via FSR Quality, and frame generation off. Submit separate results for ray tracing off and on. [Tester guide](docs/TESTING.md)

Known issues include black faces, texture pop-in, and frame-rate collapse near the VRAM limit. Press **F3** for FPS, frame times, VRAM and the active graphics settings; the panel scales with the output (set `VICTORY_PANEL_SCALE=0` for the old fixed size). Include the newest `run-*.log` and, if present, `crashes.log` from `%LOCALAPPDATA%\victory\community\logs` when you file a report. [Known faults](docs/KNOWN-FAULTS.md)

## Benchmarks

Measured on main (speed set 2) on 1 Dec 2026 with a Radeon RX 7600 8 GB, Ryzen 7 5700X, and 32 GB RAM. Runs used the Series X profile, 4K output, render scale 0.5 (1080p render), ray tracing off, and frame generation off. The table gives median FPS from two runs per scene and configuration. Cutscene stutters can be worse than the medians suggest.

| Scene | fps (main) | before the speed sets |
| --- | ---: | ---: |
| Free roam | 9.5 | 6.4 |
| Prison (opening) | 12.5 | 10.5 |
| Boat cutscenes | 12.7 | 9.3 |

### Series S profile with thin lists (4 Dec 2026)

Same PC, Series S profile, 1920×1080 output (the title renders 1280×720, as on the console) with AMD FSR at Quality, ray tracing and frame generation off. "Off" is the same build with `VICTORY_THIN=0`. Median fps; the house walk is a scripted walk through the free-roam house after loading.

| Scene | thin lists (default) | thin lists off |
| --- | ---: | ---: |
| House walk (3 runs each) | 14.2 (13.6 to 15.7) | 10.1 |
| Boat cutscenes | 16.0 (15.4 to 16.6) | 13.5 |
| Prison (opening) | 16.0 | |

What we found:

- On this PC the frame is limited by the CPU, not the graphics card: raising the Series S render resolution costs no fps. Without thin lists the title's own recording threads wait on our translation of every command (45,000 to 60,000 calls a frame); thin lists let the title only write its commands down and our threads translate them beside it.
- The title's own upscale step must be recorded with the thin lists (`VICTORY_THIN_EXTERNAL=1`); without it the upscale was refused every frame and only the HUD reached the screen.
- No rise in crashes in our bench runs. Known: hitches can be longer with thin lists while driving, and late textures can show as pink or green objects at highway speed; both are being worked on.
- With thin lists the Series X profile (4K output, 0.5 scale) gained 29 % walking outside and 9 % on the boat in our runs; it stays off by default there until more runs confirm it.

### With frame generation

AMD FSR 3.1 frame generation (`KLBF_FRAMEGEN=1`, needs the AMD-signed FidelityFX DLLs) shows an extra generated frame between real ones. Measured on 3 Dec 2026, free roam, single runs:

| Profile | real fps, FG off | real fps, FG on | shown fps, FG on |
| --- | ---: | ---: | ---: |
| Series X, 4K output, 0.5 scale, FSR | 9.9 | 8 to 9 | 16 to 17.5 |
| Series S, 1080p output, FSR | 12.1 | 9 to 10 | 18 to 20 |

Frame generation costs about 2 real fps, so the game still responds at the real rate: it looks smoother but is not more responsive, and at this base rate it can ghost on fast motion (AMD recommends a 60 fps base). Community test scores do not allow frame generation.

## Source and builds

Use Windows 10 or 11 x64, an AVX2 CPU, and a Direct3D 12 GPU with Shader Model 6.6 and mesh shader support. Install Git, Rust through rustup, and Visual Studio Build Tools with the Desktop development with C++ workload and Windows SDK.

Clone this repository and run the build from the checkout.

```powershell
cargo build --profile diag --features diagnostics --locked -p victory
```

This builds the program as `target\diag\victory.exe`. The release zip contains the same program, renamed `VIvid.exe`, so testers who use the zip do not need to build anything.

A plain `cargo build --release` produces `target\release\victory.exe` and uses Windows' built-in D3D12 by default. Place Microsoft's Agility SDK 1.620 `D3D12` folder beside the executable to enable the newer runtime. Both paths use the features reported by the runtime and GPU driver. An older Windows runtime can lack newer optional features and still needs to meet the Shader Model 6.6 and mesh shader requirements above.

### Documentation

- [Build guide](docs/BUILD.md) covers prerequisites and packaging. The [example configuration](victory.example.toml) documents the runtime's paths and options.
- [Documentation index](docs/README.md) covers the build guide, known faults, architecture, and engineering reports.
- [Contributing guide](CONTRIBUTING.md) and [security policy](SECURITY.md) explain where to send patches and reports.

### Verification

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo xtask policy
```

## Credits and licensing

VIvid-RDNA is free software under the GNU GPL version 3 or later and contains modified GPL-3.0 code. See the [project credits](CREDITS.txt) and [GPL license](LICENSE).

- The texture layout code carries the AMD MIT notice and the opcode table carries the Valve MIT notice. Both ship in the [third-party notices](THIRD-PARTY-NOTICES.txt).
- The stats panel uses VT323 under the SIL Open Font License 1.1. The release archives include the font and its license. [VT323 license](assets/fonts/OFL.txt)
- The BCPack format constants have a separate notice in the [asset policy](docs/asset-policy.md#asset-exceptions).

## Versions

Versions are 0.MINOR.PATCH: a release that adds a feature or changes a default raises MINOR (0.2.0, 0.3.0); a release that only fixes or tidies raises PATCH (0.2.1). This release is **0.2.0**; the earlier community test build was 0.1.0.

## Release history

See [history.md](history.md) for dated milestones from `main` and the [changelog](CHANGELOG.md) for detailed release notes and switches.
