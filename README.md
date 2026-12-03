# VIvid-RDNA

VIvid-RDNA is a Windows compatibility runner for an Xbox Series title. It is tuned for AMD RDNA graphics cards with 8 GB of VRAM.

## Website and downloads

- [Project repository](https://github.com/Awakelol/VIvid-RDNA) hosts the source and issue tracker.
- [Releases](https://github.com/Awakelol/VIvid-RDNA/releases) lists available downloads. Extract `VIvid-RDNA-community.zip` if it is available, or build from source below.

## Run

Use Windows 10 or 11 x64, an AVX2 CPU, at least 16 GB of RAM, and a DirectX 12 GPU with Shader Model 6.6 and mesh shader support. Bring your own legally obtained game files. Keep them outside the runner folder.

Set up the x64 DirectX 12 Agility SDK beside the packaged `VIvid.exe` or your source build as described in the tester guide. Open PowerShell in the extracted folder or in your built source checkout. Replace the placeholder with your game folder.

```powershell
.\scripts\play.ps1 -Community -Exe '<your game folder>'
```

On an 8 GB card, start with 4K output at render scale 0.5 (1080p render), or use Series S at 1080p output. On cards with 12 GB or more, start with 1440p render. Community scores use 4K output, 1440p render via FSR Quality, and frame generation off. Submit separate results for ray tracing off and on. [Tester guide](docs/TESTING.md)

Known issues include black faces, texture pop-in, and frame-rate collapse near the VRAM limit. Press **F3** for FPS, frame times, VRAM and the active graphics settings. Include the newest `run-*.log` and, if present, `crashes.log` from `%LOCALAPPDATA%\victory\community\logs` when you file a report. [Known faults](docs/KNOWN-FAULTS.md)

## Benchmarks

Measured on main (speed set 2) on 1 Dec 2026 with a Radeon RX 7600 8 GB, Ryzen 7 5700X, and 32 GB RAM. Runs used the Series X profile, 4K output, render scale 0.5 (1080p render), ray tracing off, and frame generation off. The table gives median FPS from two runs per scene and configuration. Cutscene stutters can be worse than the medians suggest.

| Scene | fps (main) | before the speed sets |
| --- | ---: | ---: |
| Free-roam house, standing | 9.5 | 6.4 |
| Prison (opening) | 12.5 | 10.5 |
| Boat cutscenes | 12.7 | 9.3 |

The goal is a steady 15 fps at a 1080p render on an 8 GB card with no crashes, then 1440p.

### Series S profile (works, not yet optimized)

Measured on 3 Dec 2026, same PC, current main, Series S profile with 1920×1080 output (the title renders 1280×720, as on the console), ray tracing and frame generation off. Median fps of single runs:

| Scene | fps |
| --- | ---: |
| Free-roam house | 10.5 / 10.7 |
| Boat cutscenes | 10.8 / 11.1 |
| Town street (exterior) | 8.3 |
| House with AMD FSR at Quality (720p render) | 11.6 |
| House at 2560×1440 output with `VICTORY_S_OUTPUT_FIX=1` and FSR | 11.7 |

Next to the Series X profile at 0.5 render scale (540p render at 1080p output) it renders more pixels and runs about 1.5 fps faster in the house. Outdoor scenes look close to the console. Interiors are darker, flatter and less warm than on the console, because the console's Series S keeps ray-traced lighting and we run ray tracing off for now. Without `VICTORY_S_OUTPUT_FIX=1`, Series S at 4K or 1440p output stops at start. The Series S profile has not been tuned yet: its look and speed are on the work list.

## Source and builds

Use Windows 10 or 11 x64, an AVX2 CPU, and a Direct3D 12 GPU with Shader Model 6.6 and mesh shader support. Install Git, Rust through rustup, and Visual Studio Build Tools with the Desktop development with C++ workload and Windows SDK.

Clone this repository and run the build from the checkout.

```powershell
cargo build --profile diag --features diagnostics --locked -p victory
```

Cargo produces `target\diag\victory.exe`. The community archive ships this build as `VIvid.exe`.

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

## Release history

See [history.md](history.md) for dated milestones from `main` and the [changelog](CHANGELOG.md) for detailed release notes and switches.
