# Testing VIvid-RDNA

Use Windows 10 or 11 x64, an AVX2 CPU, 16 GB of RAM or more, and a DirectX 12 GPU with Shader Model 6.6 and mesh shader support. Bring your own legally obtained game files. Keep them outside the runner folder.

## Start a run

1. Extract the community ZIP or build the runner from source.
2. The runner uses Windows' built-in D3D12 by default. To enable the newer runtime, use the official Microsoft DirectX 12 Agility SDK 1.620.2 NuGet package. Copy the x64 `D3D12Core.dll` from `build/native/bin/x64` to `D3D12\D3D12Core.dll` beside `VIvid.exe` or your source build. Place `d3d12SDKLayers.dll` there too if you need the debug layer.
3. Open PowerShell in the extracted folder or source checkout. Replace the example with your game folder or its executable path.

```powershell
$game = '<your game folder>'
.\scripts\play.ps1 -Community -Exe $game
```

`-Community` defaults off. When enabled, the script looks for `VIvid.exe` and then the source build under `target\diag`. Use `-Build release` to select a source release build or `-Victory` to name a specific runner. Series X is the default profile, with 4K output, the built-in upscaler, ray tracing off, and frame generation off. `-SeriesS` selects Series S and 1080p output. `-More` passes runtime settings. Add `-PrintEnv` to inspect the selected profile and switch values without starting the runner.

Existing community launchers that start a runner executable can point at `VIvid.exe`.

| VRAM | Starting settings |
| --- | --- |
| 8 GB | Series X with 3840×2160 output and 0.5 render scale (1920×1080 render), or Series S at 1920×1080 output. Start with ray tracing off. |
| 12 GB or more | Start at 2560×1440 render. On a compatible card, FSR Quality at 3840×2160 output gives this render size. |

```powershell
# 8 GB, option 1
.\scripts\play.ps1 -Community -Exe $game -More @{ VICTORY_RENDER_SCALE = '0.5' }

# 8 GB, option 2
.\scripts\play.ps1 -Community -Exe $game -SeriesS
```

Auto is the default stats panel scale, including when the settings menu is disabled. It keeps the 2160p appearance, uses two thirds of those pixel dimensions at 1440p and half at 1080p, and keeps the smallest legible VT323 size below 720p. Set `VICTORY_PANEL_SCALE=0` through `-More` to use the original whole-step sizing.

## Community benchmark

Use Series X, set output to 3840×2160, and use AMD FSR Quality for a 2560×1440 render. Use the AMD-signed PC upscaler from the FidelityFX SDK and substitute the full path to its DLL file. Run once with ray tracing off and once with it on. Keep frame generation off in both runs.

```powershell
$settings = @{
    VICTORY_OUTPUT = '3840x2160'
    KLBF_X_FSR = '1'
    KLBF_X_FSR_QUALITY = 'quality'
    VICTORY_FSR_DLL = Join-Path '<AMD signed DLL folder>' 'amd_fidelityfx_upscaler_dx12.dll'
}
# RT off. KLBF_FRAMEGEN is unset in community mode unless explicitly set in -More.
.\scripts\play.ps1 -Community -Exe $game -More $settings

# RT on. -RayTracing sets VICTORY_BVH_BUILDER=1.
.\scripts\play.ps1 -Community -Exe $game -More $settings -RayTracing
```

Use the same build, save, route or camera position, run duration, and cache state for both measurements. Warm up each configuration before scoring and record the scene and run duration. Press **F3** to check the render and output sizes, AMD FSR Quality, and the frame generation state. If the runner falls back to the built-in upscaler, record the fallback as a compatibility result. If you use the 8 GB starting settings instead, report the actual render size and settings as a separate result.

Record the release tag or commit, Windows version, driver, CPU, GPU, VRAM, RAM, scene, profile, output and render sizes, upscaler, RT state, frame generation state, and cache state. Report FPS and 1% lows when available, peak VRAM, and any stutters, visual faults, or crashes. Submit one row per scene and RT state.

## Known issues and bug reports

Black faces, glowing eyes with RT off, white floor speckles, an oversized HUD at 1080p output, and temporary untextured characters in quick cuts have been observed. Performance can collapse near the available VRAM budget, especially with RT enabled. [Known faults and workarounds](KNOWN-FAULTS.md)

File an issue with the build, hardware, the exact settings, steps to reproduce, expected behavior, and what happened. `scripts/play.ps1 -Community` writes `run-*.log` to `%LOCALAPPDATA%\victory\community\logs`. The runner writes `crashes.log` there if it records a crash. Attach the newest run log and the relevant crash log after removing personal paths and identifiers. Include only diagnostic text that you can share. [Project issues](https://github.com/Awakelol/VIvid-RDNA/issues)
