# Release history

Dates and commit IDs come from the first-parent history of `main` through `5097099d8`. See [CHANGELOG.md](CHANGELOG.md) for detailed release notes.

## Unreleased

| Date | Change on `main` |
| --- | --- |
| 2026-12-03 | Added `VIVID_` environment aliases (`6158d072f`) and an opt-in Series S output fix (`61f3625b4`). Integrated default-off LOD, CPU submission, descriptor binding, VRAM, pool, guard, clock, write-watch, and rendering experiments, then routed their switches through the shared environment reader (`1273c717b` through `5097099d8`). The stats panel adopted VT323 (`58ddc9db5`). |
| 2026-12-02 | Updated defaults for DirectStorage ordering, buffer priority, and texture pooling and retry (`00c31d5c0`, `d26cbef48`). Refined the panel layout and added a frame-time graph (`55067f694`, `7e3e539b5`). |
| 2026-12-01 | Enabled snapshot reuse, one-dimensional mesh dispatch, changes to constant staging, and the texture size cap (`d68660e64`). Kept spare scratch memory and limited full-card reclamation frequency (`cb9f76f73`). Enabled the Windows window frame and stats panel by default (`3469847d9`). |
| 2026-11-30 | Merged pool trimming (`44fa7f2b1`), pipeline book seeding (`dab481848`), snapshot reuse (`4398b5cd5`), one-dimensional mesh dispatch (`b8a7c4a8c`), and opt-in submission CPU changes (`aa645b2dc`). Added the in-window F3 stats panel (`4d38700a0`). |
| 2026-11-29 | Added pipeline-drop diagnostics (`aa7a47489`), preserved GPU-copied texture levels against late uploads (`844f92867`, `415a68bdc`), and disabled blending in unbound render-target slots (`07eb2a130`). |

## Released versions

| Release | Date | Changes |
| --- | --- | --- |
| v26.11.5 | 2026-11-28 | Fixed raw buffer views and added opt-in 8 GB safe mode and emergency reclaim (`ee291dc48`). Integrated low-end tuning and frame generation, eyes, and phone audio fixes (`4449a0983`, `888c13ba4`, `0cffe93cc`, `21184a8d7`). Release notes at `6d4f3ef53`. |
| v26.11.4 | 2026-11-27 | Improved startup stability (`a916502ed`), foliage (`85d9cde89`), keyboard and mouse controls (`b80a6879b`), and rumble (`3da31858c`). Added benchmarks from arbitrary saves and separate manual and updater archives (`371e69dcb`, `66590a65c`). |
| v26.11.3 | 2026-11-27 | Replaced the VBScript starter with a command script and repaired existing desktop shortcuts. Integrated with v26.11.2 in `c26f44056`. |
| v26.11.2 | 2026-11-27 | Added a fallback for the launcher when Windows blocks its display helper. Integrated in `c26f44056`. |
| v26.11.1 | 2026-11-27 | Added profile and display settings, save backups, component downloads, and shader preparation in the launcher (`635fb57cc`, `8513a9291`, `e78da2e0f`). Bench cards recorded launcher settings and displayed versus base FPS (`ad2126af9`, `8b34f4957`). Tag at `93003637e`. |
