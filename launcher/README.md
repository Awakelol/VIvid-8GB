# Windows launcher

For launch commands and prerequisites, see [Run](../README.md#run) and the [build guide](../docs/BUILD.md).

| File | Role |
| --- | --- |
| [Play-Scarlett.cmd](../Play-Scarlett.cmd) | Source checkout starter, which calls `scripts/play-scarlett.ps1`. |
| [play.ps1](../play.ps1) | PowerShell entry point for launch settings and pipeline preparation. |
| [launcher-menu.ps1](../launcher-menu.ps1) | Settings window, save management, benchmark results, and updater. |
| [package-release.ps1](../scripts/package-release.ps1) | Builds the release archives and generates their `.cmd` launcher. |
