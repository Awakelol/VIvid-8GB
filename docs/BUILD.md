# Build VIvid-8GB

## Prerequisites

- Windows 10 or 11, 64-bit.
- Rust, installed with [rustup](https://rustup.rs). The pinned toolchain (`rust-toolchain.toml`) installs
  itself the first time you build.
- Visual Studio 2022 Build Tools with the "Desktop development with C++" workload and Windows SDK.
- Git.

## Steps

In a terminal (PowerShell):

Clone this repository and run the build from the checkout.

```powershell
cargo build --profile diag --features diagnostics --locked -p victory
```

The [release workflow](../.github/workflows/release.yml) uses this build command. The executable is
`target\diag\victory.exe`. See the [launch instructions](../README.md#run) to run it.

## Release packaging

Preview the community archive from the source checkout.

```powershell
.\scripts\package-release.ps1 -Community -DryRun -Tag v26.11.4 -Victory .\target\diag\victory.exe -Out .\dist
```

Omit `-DryRun` with a built runner to write `dist\VIvid-8GB-community.zip`. Packaging copies the Cargo artifact into the ZIP as `VIvid.exe`. Extract the top-level folder and follow [Testing VIvid-8GB](TESTING.md). The explicit file list includes the runner, `scripts/play.ps1`, tester docs, project credits and license, third-party notices, the VT323 font and the licenses for VT323, Inter and JetBrains Mono, version and checksums. Game files, derived caches, seeds, logs and team reports stay out of the archive. Both switches default off. The community bundle is a local packaging option.

## Notes

- Your build will not be byte-identical to ours (paths, timestamps, toolchain details): compare how it
  behaves, not its hash.
- The [tester guide](TESTING.md) describes where to place Microsoft's DirectX 12 Agility SDK and the optional AMD FidelityFX DLL.
- Supply your own copy of the title. See the [asset policy](asset-policy.md).

## Checks

Contributors run these before sending a change:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo xtask policy
```
