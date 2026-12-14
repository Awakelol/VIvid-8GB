# Setup, Quick Start & Save Migration Guide

> **Important:** This repository contains **only** the open-source `VIvid.exe` compatibility layer (`GPL-3.0-or-later`). It contains **no** game files, assets, or proprietary SDK DLLs.

---

## 1. Prerequisites & Folder Layout

To run the game, you need **two things**:
1. **Your unpacked game folder** containing `game_scarlett_master.exe`, the `.rpf` archives (`appdata0.rpf`, `common.rpf`, `levels.rpf`, etc.), and `data\ttdb\graphics\ttdb_graphics.ttpf` (`34,411,776` bytes).
2. **The full VIvid runtime folder** (which includes `configure.cmd`, `series-s.cmd`, `series-x.cmd`, `options.ini`, `bin\dlss\`, `bin\fsr\`, `bin\shader-replace\`, and `bin\SDL3.dll`).

> [!WARNING]
> **Do not run `VIvid.exe` in an empty folder!**
> Downloading *only* `VIvid.exe` from GitHub Releases without the base VIvid folder structure will fail immediately with:
> `Error: no replacement shaders: none of these folders exists: ...\shader-replace`
> Extract the whole VIvid release ZIP. Keep `VIvid.exe` in `VIvid\bin\` alongside the support files.

Expected `VIvid\` folder layout:
```text
VIvid\
├── configure.cmd
├── series-s.cmd
├── series-x.cmd
├── options.ini
├── controls.ini          (optional — see docs/controls.example.ini)
├── game-dir.txt          (created by configure.cmd)
├── mods\                 (optional — drop .dll / .asi trainers here)
├── mfg\                  (optional — drop MFGUnlocker winmm.dll here)
└── bin\
    ├── VIvid.exe          <-- replace this with the Enhanced release binary
    ├── launch.ps1
    ├── SDL3.dll
    ├── dlss\
    ├── fsr\
    └── shader-replace\
```

---

## 2. Step-by-Step First Launch

### Step 1 — Point VIvid to your game folder
Double-click **`configure.cmd`** inside your `VIvid\` folder and select your unpacked game directory (the folder containing `game_scarlett_master.exe`). This writes `game-dir.txt`.

### Step 2 — Apply the NVIDIA Shader Heap Fix (NVIDIA GPUs only)
By default, NVIDIA's D3D12 driver limits the shader heap to **512 MiB**, which causes **`exit -2005270523` (`0x887A0005` Device Removed)** right after the loading screen.

With `VIvid.exe`, you **do not** need NVIDIA Profile Inspector. Open **Windows PowerShell as Administrator** and run **one** line (replace the path with your actual `VIvid\bin\VIvid.exe` path):

- **For high-VRAM cards** (RTX 3060 12GB, 3080 12GB, 3090, 4070+, 5070+, 5080, 5090):
  ```powershell
  & "C:\path\to\VIvid\bin\VIvid.exe" nv-profile --mb 2048
  ```
- **For low-VRAM cards**:
  ```powershell
  & "C:\path\to\VIvid\bin\VIvid.exe" nv-profile --mb 1024
  ```

*(You can check the current setting anytime without admin rights using `& "C:\path\to\VIvid\bin\VIvid.exe" nv-profile`.)*

### Step 3 — Laptop / Dual-GPU Users: Force Dedicated GPU
If your PC has both an Intel/AMD integrated GPU and a dedicated NVIDIA/AMD GPU, Windows may route `VIvid.exe` to the integrated GPU, causing **`exit -1073740791` (`WaterTarget`)** on startup:
1. Open **Windows Settings > System > Display > Graphics**.
2. Click **Add desktop app** and select `VIvid\bin\VIvid.exe`.
3. Set GPU preference to **High Performance** (your dedicated RTX / Radeon GPU).

### Step 4 — Choose a profile for your graphics card

| GPU VRAM | Recommended profile | Recommended `options.ini` | Recommended `F1` Menu Settings |
|---|---|---|---|
| **High-VRAM cards** | Series X | `stream_budget = default` | Try Quality upscaling and full texture detail. |
| **Low-VRAM cards** | Series S | `stream_budget = default` | Start with Quality or Balanced upscaling. Try one level less texture detail if VRAM fills. |

> [!NOTE]
> **Do I always launch via `series-s.cmd` or `series-x.cmd`?**
> Yes! Do **not** double-click `VIvid.exe` directly — `series-s.cmd` and `series-x.cmd` set `LARP_CACHE_DIR`, `LARP_DATA_DIR`, `LARP_DLSS_PATH`, and `LARP_FSR_PATH`. You can right-click `series-s.cmd` or `series-x.cmd` and click **Send to > Desktop (create shortcut)** for one-click launching.

### Step 5 — Wait for Shader Precompilation at Startup!
On first launch (or after clearing `VIvid\cache`), **all keyboard, mouse, and controller input is intentionally held** until the pipeline compilation counter at the top of the window reaches 100%. Once `play.log` prints:
```text
pipelines: every queued one is made, the title gets its input
```
your controller, keyboard, and mouse will immediately work!

---

## 3. Updating GPU Drivers or `VIvid.exe` (Clearing Shader Cache)

Whenever you:
- Update your **NVIDIA or AMD GPU driver**, OR
- Update `VIvid.exe` to a version with shader translator fixes (such as the **AMD `amdxc64` crash fix**),

**delete the `VIvid\cache` folder** before launching! Old cached DXIL/pipeline blobs will otherwise continue to be loaded and can cause stutters or repeat crashes. *(Deleting `VIvid\cache` never touches your saves — saves live in `VIvid\data`.)*

---

## 4. Migrating Game Saves (Darner / VIctory / FoxHound ↔ VIvid)

Saves are **100% compatible** across Darner, VIctory, FoxHound, and VIvid because they all use the same Xbox save container format — **as long as you copy BOTH `saves` and `storage` into the exact folder level**:

1. **Close the game completely.**
2. Open your source save directory:
   - **Darner:** `%LOCALAPPDATA%\darner\data\7952987A\`
   - **VIctory / FoxHound:** `%LOCALAPPDATA%\victory\data\7952987A\`
3. Copy **both** the **`saves`** folder and the **`storage`** folder.
4. Paste them directly into **`VIvid\data\7952987A\`** so the final paths are:
   - `VIvid\data\7952987A\saves\`
   - `VIvid\data\7952987A\storage\`

> [!IMPORTANT]
> If you only copy `saves` without `storage`, or accidentally create an extra nested folder (`VIvid\data\7952987A\7952987A\saves`), the game will treat the profile as empty, start from scratch, and overwrite it! Always keep a backup copy first.

---

## 5. Using `VIvid` Inside a Community Launcher (Optional)

VIvid does not require an external launcher, but if you want to build and launch this fork from a community launcher that reads a `runners.json` list:

1. Close the launcher.
2. Open `<launcher folder>\Data\runners.json` in Notepad.
3. Add a comma `,` after the last `}` entry before the closing `]`, and add the following entry. Set `gitUrl` to the URL of your VIvid repository:
   ```json
   {
     "id": "vivid",
     "name": "VIvid",
     "gitUrl": "<VIvid repository URL>",
     "dependencies": [
       { "name": "Git", "wingetId": "Git.Git", "check": "command:git" },
       { "name": "Visual Studio Build Tools (C++)", "wingetId": "Microsoft.VisualStudio.2022.BuildTools", "check": "vsbuildtools" },
       { "name": "Rust (rustup)", "wingetId": "Rustlang.Rustup", "check": "command:rustup" }
     ],
     "buildCommands": [
       "cargo build --release --locked -p vivid"
     ],
     "exe": "target\\release\\VIvid.exe",
     "launchArgs": "run \"{gameExe}\" --execute --console series-x",
     "notes": "VIvid source build.",
     "recommended": {}
   }
   ```
4. A launcher that starts `target\release\victory.exe` (or the largest executable there) works as well: the build makes the same program under both names, `VIvid.exe` and `victory.exe`. The release package has `bin\victory.exe` too. Use `run "<game exe>" --execute --console series-x` (or `series-s`).
5. For FSR, copy the `bin\fsr` folder from the VIvid release beside the executable in `target\release`, or point `LARP_FSR_PATH` at it. Without it the game runs, but FSR is missing.
6. When launching outside `VIvid\bin\`, also point `LARP_SHADER_REPLACE` and `LARP_DLSS_PATH` to the folders from the VIvid runtime package.
