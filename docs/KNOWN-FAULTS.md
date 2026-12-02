# Known faults

These observations come from the November VIvid snapshot. The [pipeline book report](reports/REPORT-BOOK-SEED.md) describes later work to reduce first-run compilation. When reporting an issue, include the build and launch settings you used.

| Fault | What we know | Workaround |
| --- | --- | --- |
| Black faces | A timing race can draw faces black. The race is still under investigation. | Set `VICTORY_LATE_WAIT=0` through the launcher's `-More` option. This fixed the faces in testing and roughly halved the frame rate. |
| Glowing eyes | With ray tracing off, reflection rays miss and pick up sky light. Eyes can glow in dark rooms. | Set `KLBF_EYES_FIX=1` to reduce the glow. |
| White floor speckles | Invalid numeric values (NaNs) in three screen-space passes can leave white speckles. | A clamp switch is under test. |
| Oversized HUD | The HUD can be too large when the output is 1920 × 1080. | Use 3840 × 2160 output. You can still render at 1920 × 1080 with a scale of 0.5. |
| Frame-rate collapse at the video memory limit | Performance drops sharply when the RX 7600 exceeds its roughly 7 GB usable budget. Ray tracing increases memory pressure. | Keep ray tracing off and start with the [RX 7600 benchmark settings](../README.md#benchmarks). |
| Untextured stand-ins in fast cuts | The title can show stand-ins while textures load during quick scene changes. | No confirmed workaround. |
| Red or rainbow patches on clothing | A shader used to draw people can produce colored patches on clothing. | No confirmed workaround. |
