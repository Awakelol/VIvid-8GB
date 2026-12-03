# VIvid-RDNA

VIvid-RDNA is a compatibility runner for Windows tuned for AMD RDNA graphics cards with 8 GB of VRAM. It runs an Xbox Series title from files you supply and was developed and measured on a Radeon RX 7600 and Ryzen 7 5700X. See the [asset policy](docs/asset-policy.md) for what belongs in the repository.

## Status & milestones

| Milestone | Status |
| --- | --- |
| Launch and play | The runner reaches the opening prison gameplay and free roam, and runs the boat cutscenes. |
| 8 GB tuning | The 1 Dec speed set is enabled on main and measured across all three scenes below. |
| Rendering and streaming | Pipeline preparation reduces first-run compilation during play. Texture pop-in and visual faults remain. See [Known faults](docs/KNOWN-FAULTS.md). |

## Why VIvid

- **8 GB texture budget.** The default speed set caps the size of newly streamed 2D texture copies. The launcher also provides an optional 8 GB safe mode that throttles uploads earlier as the card's budget tightens. The [changelog](CHANGELOG.md) describes that mode, and the [pool trim report](docs/reports/REPORT-POOL-TRIM.md) documents how the trim path reclaims unused blocks.
- **Less work per frame.** The December defaults reuse valid copy-back snapshots, specialize one-dimensional mesh dispatches, and change how constants are staged. The [copy-back report](docs/reports/REPORT-COPYBACK-TIMINGS.md) explains which snapshots can be reused safely.
- **Pipeline preparation.** The launcher can seed a pipeline book when seed files are available and warm known pipelines ahead of play. See the [pipeline book report](docs/reports/REPORT-BOOK-SEED.md).

## Benchmarks

Measured on main (speed set 2) on 1 Dec 2026 with a Radeon RX 7600 8 GB, Ryzen 7 5700X, and 32 GB RAM. All runs used 4K output, render scale 0.5 (1080p render), ray tracing off, and frame generation off. Results are median fps over each run, from two runs per scene and configuration; cutscenes peak higher and stutter, so medians hide the worst frames.

| Scene | fps (main) | before the speed sets |
| --- | ---: | ---: |
| Free-roam house, standing | 9.5 | 6.4 |
| Prison (opening) | 12.5 | 10.5 |
| Boat cutscenes | 12.7 | 9.3 |

The goal is a steady 15 fps at a 1080p render on an 8 GB card with no crashes, then 1440p.

## Build and launch

Use Windows 10 or 11 x64, an AVX2 CPU, and a Direct3D 12 GPU with Shader Model 6.6 and mesh shader support. Install Git, Rust through rustup, and Visual Studio Build Tools with the Desktop development with C++ workload and Windows SDK.

Clone this repository and run the build from the checkout.

```powershell
cargo build --profile diag --features diagnostics --locked -p victory
```

The build produces `target\diag\victory.exe`. See the [build guide](docs/BUILD.md) for prerequisites and packaging notes. From PowerShell, start either launcher with the path to your copy of the title.

```powershell
.\Play-Scarlett.cmd 'D:\Path\To\YourDump'
.\play.ps1 -Game 'D:\Path\To\YourDump'
```

With `play.ps1`, you can optionally prepare the shader and pipeline caches before launching. The preparation step invokes `victory warm` for known pipelines when the cache needs it.

```powershell
.\play.ps1 -Game 'D:\Path\To\YourDump' -OnlyPrecompile
```

Press **F3** in the title window to toggle the stats panel. To start with it hidden, pass `-Overlay:$false` to `play.ps1`.

## Built-in diagnostics

| Diagnostic | What it shows |
| --- | --- |
| F3 stats panel | FPS, 1% lows, frame time, runner CPU and GPU usage, VRAM, RAM, and active profile and scaling settings. |
| `VICTORY_PASS_TIMES=1` | GPU timestamp summaries by pass in a diagnostics build. On `play.ps1`, pass `-More @{ VICTORY_PASS_TIMES = '1' }`. Collect timings in a separate run because instrumentation slows play. |
| Logs | `play.ps1` writes `run-<date>.log` and launcher failures in the launcher's logs folder under Saved Games. The runner records crashes and host GPU failures in `crashes.log`. |

## Documentation

- [Documentation index](docs/README.md) covers the build guide, known faults, architecture, and engineering reports.
- [Changelog](CHANGELOG.md) records changes by release.
- [Contributing guide](CONTRIBUTING.md) and [security policy](SECURITY.md) explain where to send patches and reports.

## Verification

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

## Fonts

The stats panel uses VT323 under the SIL Open Font License 1.1. The release archives include the font and its license. [VT323 license](assets/fonts/OFL.txt)

## License

VIvid-RDNA is free software under the GNU GPL v3 (see LICENSE). It contains modified GPL-3.0 code.
