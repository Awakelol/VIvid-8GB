# Documentation

- [Documentation index](README.md) lists the guides and reports in this directory.
- [Build guide](BUILD.md) covers building from source and release packaging.
- [Known faults](KNOWN-FAULTS.md) lists rendering, streaming, and memory issues and available workarounds.
- [Architecture](architecture.md) describes the runner's components and how work flows through them.
- [Asset policy](asset-policy.md) describes what may be included in the repository.
- [GPU residency bug journal](bug-journal.md) records historical residency investigations.
- [RX 7900 XTX findings](findings.md) records tuning experiments and measurements on that GPU.
- [Ray tracing](ray-tracing.md) describes the title's ray tracing path and its implementation.
- [Shader skip list](klbf/skip-amd.txt) records the AMD shader skip configuration.
- [Command and debugging reference](runner-reference.md) also records historical test results.
- [Frame replay](replay.md) explains how to capture and replay a D3D12 frame.

## Engineering reports

- [GPU timings](reports/REPORT-GPU-TIMINGS.md) profiles GPU work in the house and boat scenes.
- [Copy-back timings](reports/REPORT-COPYBACK-TIMINGS.md) traces CPU copy-back costs and snapshot reuse.
- [Pipeline book seeding](reports/REPORT-BOOK-SEED.md) describes seed files and how to refresh the book.
- [Branding](reports/REPORT-BRANDING.md) records window, screenshot, and icon changes.
- [Submission CPU costs](reports/REPORT-SUBMISSION-CPU.md) describes the optional submission CPU savings.
- [Pipeline drops](reports/REPORT-P1.md) investigates skipped pipelines in run108.
- [Pool trim](reports/REPORT-POOL-TRIM.md) describes memory-budget thresholds, reclamation, and logging.
- [Copy destination preservation](reports/REPORT-PORT-COPYKEEP.md) describes how GPU-copied texture levels are preserved against late uploads.
- [Launcher integration](reports/REPORT-T2.md) records caption, input and blend changes for v26.11.5 and their verification.
