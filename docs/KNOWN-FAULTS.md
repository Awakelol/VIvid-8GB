# Known faults

Current as of version 0.2.0 (4 Dec 2026), measured on a Radeon RX 7600 8 GB with a Ryzen 7 5700X. When you report an issue, include your PC, the version shown on the F3 panel, the profile and the settings you changed. See the [tester guide](TESTING.md).

| Fault | What we know | Workaround |
| --- | --- | --- |
| Hitches | Short pauses, most of all while driving through areas the game has not shown yet. Part of the cause is known and being fixed. | None yet. A second run through the same area is smoother once its shaders are built. |
| Late textures at speed | At highway speed some objects show briefly pink, green or without a floor while their textures load. | None yet. |
| Boat scene crash (Series S) | The boat scene on the Series S profile crashes now and then (a few runs in a hundred). | Restart from the last save. |
| Frame-rate collapse at the video memory limit | Performance drops sharply when an 8 GB card runs out of its usable memory (about 7 GB). 4K output with a 1440p render or ray tracing on can get there. | Keep ray tracing off; use the Series S profile, or Series X with its default 1080p render. |
| Flat interiors | Interiors look darker and flatter than on the console because ray-traced lighting is off by default. | Ray tracing can be turned on, at a large cost in speed and memory. |
| Glowing eyes | With ray tracing off, eyes can glow in dark rooms. | The Series X profile reduces it by default (`KLBF_EYES_FIX=1`). |
| Black faces | Faces can occasionally draw black. | Pass `-More @{ VICTORY_LATE_WAIT = '0' }` to `scripts/play.ps1` (costs a lot of speed). |
| Untextured stand-ins in fast cuts | Quick scene changes can show stand-ins while textures load. | None yet. |
| Red or rainbow patches on clothing | A shader used to draw people can produce coloured patches on clothing. | None yet. |
