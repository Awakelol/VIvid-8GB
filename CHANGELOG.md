# Changelog

Changes by release. Every switch below is an environment variable; "off" means it changes nothing unless set.

## Next release

- The stats panel modes are now called Compact, Standard and Detailed (were Mini and Expanded). Saved settings carry over.
- README: the stats panel is one line in the quick start.
- The handler for AMD-only console instructions is rewritten from the instruction specification.
- New experimental switches for card memory, frame quality logging and FSR, all off by default.

## v0.3.0 (5 Dec 2026)

### Stats panel (F3)
- New look for all three modes, drawn with smooth edges in Inter and JetBrains Mono and sized to the window height (720p is 1x), at the top-left corner.
- Mini: FPS, 1% low, frame time, a small frame-time graph, and whether the GPU or the CPU is holding the frame rate back.
- Standard: frame-time graph of the last 5 seconds with stutters (frames over 80 ms) marked, GPU, CPU, VRAM and RAM bars, a GPU-bound or CPU-bound box with the measured times, and the active picture settings.
- Expanded: where each frame's time goes (GPU busy and GPU waiting on the CPU), load, render and memory details, your CPU, GPU and RAM, and two minutes of history for FPS, CPU, game RAM and VRAM.
- `VICTORY_PANEL_R3=0` brings back the previous panel and menu.

### Settings menu (F1)
- Redesigned to match the panel: the preset card on top, one page at a time with its name and position, scrolling rows with LIVE badges for settings that change at once, help for the selected row, and four buttons (Close, Save for next start, Save and restart now, Save and close game).
- Left and Right move between the two buttons of a line; restart-only rows are hidden when a restart is not possible.
- Fixed: the menu no longer disappears a moment after it opens.
- On for players: `scripts/play.ps1 -Community` now starts with the menu available (F1) and F3 cycling all panel modes.

### Name and release
- The project is now VIvid-8GB (github.com/Awakelol/VIvid-8GB); old links redirect.
- The inherited branding is gone: window title, log lines, launcher texts and the release zip say VIvid. The save and cache folder is now Saved Games\VIvid; an existing older folder is still used, nothing is moved.
- Releases are published only by hand.

### Known issues
- Long free-roam sessions on an 8 GB card can crash after 10 to 15 minutes, when video memory runs close to its limit. It happens with the stats panel off too.

## v0.2.3 (5 Dec 2026)

### Repository
- Internal and outdated files are no longer part of the public repository: the instructions for AI coding agents, the team's internal findings log, the old milestone list, two start scripts tuned for other people's PCs, the old developer start script, and the ray-tracing, frame-replay and historical-reference notes. Measurements are summarised in this changelog.

## v0.2.2 (5 Dec 2026)

### Documentation
- README: the version line is now just the current version and a link to this changelog.
- README: a note for NVIDIA and Intel card owners (untested so far) and an open invitation to send test reports.

## v0.2.1 (5 Dec 2026)

### Documentation and tidy
- README rewritten for players and testers: requirements, quick start, the two profiles, one performance table, known issues and how to report them. Technical measurements stay in this changelog.
- Known faults updated to version 0.2.0.
- Removed files that were outdated or confusing for testers: the old product page, the parked launcher's page, a developer start shortcut, and a second findings page whose name differed only in capitals (a Windows checkout could not hold both). The agent instructions moved to `docs/AGENTS.md`; the contributor checks moved to the build guide.

## v0.2.0 (4 Dec 2026)

### Speed
- Thin lists draw the world with the title's upscaler on: the upscale dispatch is recorded with the list and run where it is
  translated (`VICTORY_THIN_EXTERNAL=1`). Optional and off: `VICTORY_THIN_UPLOAD_ORDER=1`, `VICTORY_THIN_HEAP_ORDER=1` order a
  frame's texture and heap-buffer passes ahead of the submissions that read them.
- Series S profile: thin lists on by default (house walk 14.2 vs 10.1 fps, boat 16.0 vs 13.5 on an RX 7600 + Ryzen 7 5700X).

### Interface
- In-game settings menu (`VICTORY_SETTINGS=1`, F1): nine pages, presets from Ultra Performance to Ultra, help for every row,
  save and close, save and restart; only changed values are saved.
- The stats panel scales with the output height by default (`VICTORY_PANEL_SCALE=0` for the old fixed size).

## v26.11.5 (28 Nov 2026)

### Build and runtime options
- Optional mimalloc allocator (`--features mimalloc`) and the `diagfast` profile; descriptor fills on our own threads
  (`VICTORY_FILL_ASIDE=1`); guards without their lock (`VICTORY_GUARDS_FAST=1`); memory leak fixes
  (`VICTORY_PLACED_PAD_IGNORE=1`, `VICTORY_OWNERLESS_VIEWS`, `VICTORY_LISTS_OPEN=1`, `VICTORY_BATCH_KEEP=1`);
  physical pages in smaller sections (`VICTORY_SECTION_PAGES`); texture recheck (`VICTORY_TEX_RECHECK=1`);
  audio DSP convolution (`VICTORY_DSP_CONVOLVE=1`; our phone-voice passthrough stays the default).
  Keyboard and mouse, FSR upscaling, ambient lighting and water reflections remain available. The DLSS 1440p path is unavailable.

### Rendering
- Trees, foliage, fences, wooden posts and signs no longer vanish or turn black: the raw views of buffers
  that do not begin on 16 bytes, made for a list's own views, were set to null (372 to 575 a frame); they are
  now moved to their bytes as the staged ones were. On by default; `KLBF_RAW_VIEW_FIX=0` turns it off.
  Tracked in #142, #145.

### Memory (off by default, Experimental tab)
- `KLBF_8GB_SAFE=1`: texture uploads stop at 65 % of the card's budget instead of 90 %, for 8 GB cards
  whose live budget drops once the world is up.
- `KLBF_EMERGENCY_RECLAIM=1`: with under 2.5 GB of free commit, or the shared GPU memory at 88 % of its
  budget, idle command memory and spare chunks are freed at once, before an allocation can fail with
  0x8007000E.

### Stutter and memory (all off: set the switch to try)
- `KLBF_SAMPLER_ORDER=1`: static samplers get the same place in the driver's table at every start, so the
  driver's shader cache answers instead of compiling hundreds of pipelines again after each start.
- `KLBF_PIPELINE_NOBLOCK=1`: a pipeline off the screen still being built is waited for 80 ms a frame, not
  500, and not again until it is built (`VICTORY_PIPELINE_WAIT_MS` still sets the wait).
- `KLBF_LIST_LAZY=1`: our command lists hold a driver list only while they record.
- `KLBF_SHRINK_KEPT=1`: room only a burst needed is given back.
- `KLBF_POOL_DISCARD_FRESH=1`, `KLBF_POOL_DISCARD_SOFT=1`: two finer rules for pool pages given back.

## v26.11.4 (27 Nov 2026)

### Stability
- The game no longer ends with "write to 0x0 at +0x2215c35" (or "+0x23cf683") a minute or two in, during the
  opening movies: that was the title's own hang watchdog, set off while shaders were still being built. It is
  now off; `KLBF_TITLE_WATCHDOG=1` keeps it. See #69 and #116.
- crashes.log now names a refused graphics memory reservation (the cause behind the stop at +0x19f4f58).
  See #136.

### Download
- The download archive extracts into one folder. Automatic updates use a flat archive with the same files.
- Prefer to build it yourself? See the [build guide](docs/BUILD.md).
- When a newer version is out, the big Play button becomes Update: one click updates and reopens the launcher.

### Bench
- Bench wherever you like: any save, any place. An optional "Where were you?" note (e.g. city driving) goes
  on the card, in the result file and in the text to share; no fixed scene name any more.
- The card shows a Save ID (a short fingerprint of the save it loaded): same ID, same starting point.
- The card no longer lists the launcher itself among the experimental switches.
- After a bench, Play in the reopened Settings window starts a normal game again: the bench switches now
  reach only the benched game, not the launcher that stays open. See #147.

### Controls
- Keyboard and mouse: a click in the game takes the mouse for the camera (F9 or leaving the window lets it go);
  keys by position, usual PC defaults, works beside a controller. New Controls tab in Settings: on/off,
  sensitivity, invert, keys.
- Rumble stops when the game loses focus or closes, and never runs more than 1 s without a refresh.
  `KLBF_RUMBLE=0` turns it off.

### Picture
- Faces: no pipeline skipped for good while shaders are still compiling.
- Trees and plants that flicker: `KLBF_TREE_FIX=1` (off by default) gives each list a larger budget.

### Game window
- The game window takes the keyboard focus at the start: F8, F10, F11 and Alt+F4 work without a click
  first (the launcher lets it take the foreground; the log says "game window has the keyboard focus").
- Borderless fullscreen: the black backdrop always stays behind the game (it could cover the picture).
- F8: a short white flash and "Screenshot saved" in the caption, or "Screenshot failed: <reason>" in the
  caption and the log. Never silent.
- VRAM in the caption and on the bench card: used / installed as sold ("VRAM 10.6/16 GB"); DXGI's budget
  only in the JSON.

### Launcher
- Every run's log in the launcher's logs folder under Saved Games (run-<date>.log, the last 10 kept) with crashes.log;
  "Report a bug" points there, the user's profile hidden.
- Beside the version: "Up to date", "Update available: ..." or "Couldn't check for updates".
- The first-run desktop shortcut offer says whether the shortcut was created, and asks again after a failure.
- The README says what to do if it doesn't start (Unblock the zip, or play.ps1 with PowerShell). The launcher
  unblocks its own files.
- A failed start is never silent: any launcher error is shown in a message box in front of everything and
  written to `logs\launcher-error.txt`
  (PowerShell version, execution policy, language mode, files still marked as downloaded).
- The pipelines step runs only when runs wrote down new pipelines: the bench no longer prepares again.
- Updates: the window reopens after an update, and the backup stays inside the build folder.
- The settings window opens even when Windows blocks its helpers (screens, Add-Type).

## v26.11.3 (27 Nov 2026)

- The launcher moved from a VBScript starter to a command script after a Windows Defender false positive. An existing desktop shortcut is repaired automatically.

## v26.11.2 (27 Nov 2026)

- Hotfix: the launcher opened nothing on PCs where the small screen helper is blocked (antivirus, restricted Windows); it now opens with a fallback.

## v26.11.1 (27 Nov 2026)

Versions follow YY.MM.N (year, month, release of the month), like AMD's drivers.

### Launcher settings
- Version at the bottom left; when a newer release is out, "Update available" beside it: one click
  downloads it, checks the zip and every file (SHA-256), swaps the files (put back on any failure) and
  reopens Settings. Saves and settings are never touched.
- Settings window on first start: profile X / S, AMD FSR 4 (RDNA 4) or FSR 3.1 (other cards) or the built-in
  upscaler, presets Quality / Balanced / Performance / Ultra Performance, output size, frame generation (FG x2),
  display (which monitor), window or borderless fullscreen, saved profiles.
- Default for every PC: Profile X, FSR Ultra Performance, 3840x2160 output, no frame generation.
  If FSR cannot start, the built-in upscaler is used.
- "Your PC" panel: GPU generation, VRAM, RAM, screen, with a verdict per line.
- Shaders prepared before the first start, with one progress bar from 0 to 100 %; the game never starts
  without them. Cancel stops everything.
- First start downloads the official Microsoft Agility SDK and AMD FidelityFX DLLs, checked by SHA-256.
- Saves tab (slots, names hidden by default), backups before every launch and bench, copy / restore.
- Data in the launcher's folder under Saved Games (saves, shader cache, settings); a one-time copy from older folders.
- Quick tab: last bench card (copy image / copy text), shortcuts, desktop shortcut.
- Paths, user and PC names are never shown unless "Show" is pressed.

### In game
- F8 screenshot (game image only, small watermark with the stats), F10 settings, F11 restart,
  Alt+Enter borderless fullscreen (16:9 kept, black bars on wider screens).
- Caption: `<launcher name> | 34 FPS (base 17) | 1% | ms | draws | profile, upscaler (render -> output) | VRAM | RAM (resident + shared)`.

### Bench (BM-v1)
- The card shows every launcher setting, the real FSR version, frames shown with frame generation
  and the real ones ("base"), installed RAM, the save slot number.
- A fade to black after lit frames is left out of the black-frame count (#124).

### Fixes
- RX 6000 (RDNA 2): the 2 GB aperture segment no longer fills (device loss at world load), see #127.
- RX 9070 XT: AMD compiler crash at amdxc64.dll+0x861b9f fixed.
- High-performance GPU chosen on laptops with two GPUs (#47).

### Other launchers (victory.exe started directly)
- Our universal defaults apply; F10 / F11 are left to the game; F8 and Alt+Enter stay.

### Experimental switches (off)
`KLBF_NIGHT_LIGHTS`, `KLBF_PORT_ALL`, `KLBF_BUFFER_NO_WAIT`, `KLBF_PRIORITY`, `KLBF_FPS_CAP=<fps>`,
`KLBF_TEX_FIFO`, `KLBF_TEX_CAP`.
