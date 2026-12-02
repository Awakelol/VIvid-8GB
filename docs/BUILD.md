# Build VIvid-RDNA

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
`target\diag\victory.exe`. See the [launch instructions](../README.md#build-and-launch) to run it.

## Release packaging

To package a local build with the v26.11.4 tag:

```powershell
powershell -ExecutionPolicy Bypass -File scripts\package-release.ps1 -Tag v26.11.4 -Victory target\diag\victory.exe -Out .\dist
```

The script writes two ZIP archives in `dist`. Extract the archive without the `-win64` suffix, open its top-level folder, and double-click the `.cmd` launcher. The flat `-win64` archive is for automatic updates.

## Notes

- Your build will not be byte-identical to ours (paths, timestamps, toolchain details): compare how it
  behaves, not its hash.
- The launcher still downloads the official components on the first start, each file checked by SHA-256:
  Microsoft's DirectX 12 Agility SDK and AMD FSR (AMD FidelityFX SDK).
- Supply your own copy of the title. See the [asset policy](asset-policy.md).
