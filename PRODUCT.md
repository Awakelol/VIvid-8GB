# VIvid-RDNA

VIvid-RDNA is a Windows compatibility runtime for an Xbox Series title supplied by the user. It translates console shader and graphics work to Direct3D 12 on the PC. Development focuses on AMD RDNA cards with 8 GB of VRAM, with the Radeon RX 7600 as the benchmark reference. Texture streaming, memory reclamation, and pipeline preparation help the runtime work within that budget. The [benchmark results](README.md#benchmarks) and [known faults](docs/KNOWN-FAULTS.md) describe its current performance and rendering limits.

## X and S profiles

| Profile | What it controls |
| --- | --- |
| X | Uses the Series X rendering path. The launcher offers the built-in upscaler or AMD FSR and exposes output size and FSR quality settings. |
| S | Uses the Series S rendering path and its FidelityFX upscaling. The title normally chooses render size and output, leaving those controls unavailable in the launcher. |

Frame generation is optional and requires AMD FSR. The profile and upscaling settings are shown in the stats panel so benchmark results can be tied to the settings used.

## Stats panel

Press **F3** to toggle the in-window panel. It shows FPS, 1% lows, frame time, CPU and GPU usage, VRAM and RAM, and the active profile and scaling settings. The frame-time graph and recent stutter count help identify uneven frame pacing.

## Windows launcher

The launcher selects the title directory, profile, and display settings. It prepares shader and pipeline caches, manages saved profiles and save backups, and offers benchmark settings and results. It checks downloaded runtime components by SHA-256 and keeps its settings, saves, and logs in its Saved Games folder. See the [run instructions](README.md#run) and [asset policy](docs/asset-policy.md).
