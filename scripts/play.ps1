# Starts the title with the documented runtime settings (README.md).
#   scripts\play.ps1 -Exe <path of your own copy's executable>
# -Safe         without the newer, faster ways (the first thing to try when something is wrong)
# -RayTracing   the title's own ray-traced indirect light: lit interiors, about a third slower
# -Build        target\diag (the default, the build all measurements are of) or target\release
# -More         other settings: -More @{VICTORY_PANEL='1'}
# -Community    opt into the community release path (off by default)
# -Victory      optional runner path in community mode
# -SeriesS      opt into Series S in community mode (Series X by default)
# -PrintEnv     print community settings without starting the runner (off by default)
# Run it from a normal window, not as administrator: the driver then keeps its shader cache elsewhere.
param(
    [Parameter(Mandatory)][string]$Exe,
    [switch]$Safe,
    [switch]$RayTracing,
    [ValidateSet('diag', 'release')][string]$Build = 'diag',
    [hashtable]$More = @{},
    [switch]$Community,
    [string]$Victory,
    [switch]$SeriesS,
    [switch]$PrintEnv
)

if ($Community) {
    $ErrorActionPreference = 'Stop'
    $root = Split-Path -Parent $PSScriptRoot
    if (-not $Victory) {
        $Victory = Join-Path $root 'VIvid.exe'
        if (-not (Test-Path -LiteralPath $Victory -PathType Leaf)) {
            $Victory = Join-Path $root "target\$Build\victory.exe"
        }
    }
    if (Test-Path -LiteralPath $Exe -PathType Container) {
        $Exe = Join-Path $Exe 'game_scarlett_master.exe'
    }
    $Exe = (Resolve-Path -LiteralPath $Exe).ProviderPath
    $Victory = (Resolve-Path -LiteralPath $Victory).ProviderPath
    if (-not (Test-Path -LiteralPath $Exe -PathType Leaf) -or
        -not (Test-Path -LiteralPath $Victory -PathType Leaf)) {
        throw 'Supply a title executable or folder and a runner executable.'
    }

    $logDir = Join-Path $env:LOCALAPPDATA 'victory\community\logs'
    $settings = @{
        VICTORY_GAME_DIR = Split-Path -Parent $Exe
        KLBF_LOG_DIR = $logDir
        KLBF_X_FSR = '0'
        # The F1 settings menu (and the F3 panel modes), on for players.
        VICTORY_SETTINGS = '1'
    }
    $settings.VICTORY_OUTPUT = if ($SeriesS) { '1920x1080' } else { '3840x2160' }
    if ($RayTracing) { $settings.VICTORY_BVH_BUILDER = '1' }
    foreach ($key in $More.Keys) { $settings[$key] = [string]$More[$key] }
    $runArgs = @('run', $Exe, '--execute')
    if ($SeriesS) { $runArgs += '--console', 'series-s' }
    if ($PrintEnv) {
        Write-Output $(if ($SeriesS) { 'Profile: Series S' } else { 'Profile: Series X' })
        $settings.Keys | Sort-Object | ForEach-Object { "$_=$($settings[$_])" }
        return
    }

    $sdk = Join-Path (Split-Path -Parent $Victory) 'D3D12\D3D12Core.dll'
    if (-not (Test-Path -LiteralPath $sdk -PathType Leaf)) {
        throw 'Place the x64 DirectX 12 Agility SDK 1.620.2 in D3D12 beside the runner. See docs/TESTING.md.'
    }
    if ($settings.VICTORY_FSR_DLL) {
        $settings.VICTORY_FSR_DLL = (Resolve-Path -LiteralPath $settings.VICTORY_FSR_DLL).ProviderPath
        if (-not (Test-Path -LiteralPath $settings.VICTORY_FSR_DLL -PathType Leaf)) {
            throw 'VICTORY_FSR_DLL must point to the signed upscaler DLL file.'
        }
    }

    New-Item -ItemType Directory -Force -Path $logDir | Out-Null
    $log = Join-Path $logDir ('run-{0:yyyy-MM-dd_HH-mm-ss-fff}-{1}.log' -f (Get-Date), $PID)
    $previous = @(Get-ChildItem Env: | Where-Object { $_.Name -match '^(VICTORY|KLBF|VIVID)_' })
    try {
        foreach ($item in $previous) { Remove-Item -LiteralPath "Env:$($item.Name)" }
        foreach ($key in $settings.Keys) { Set-Item -LiteralPath "Env:$key" -Value $settings[$key] }
        Push-Location -LiteralPath $root
        try {
            # Windows PowerShell reports native stderr as error records.
            $ErrorActionPreference = 'Continue'
            & $Victory @runArgs 2>&1 | ForEach-Object { [string]$_ } | Tee-Object -FilePath $log
            $code = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = 'Stop'
            Pop-Location
        }
    } finally {
        foreach ($key in $settings.Keys) { Remove-Item -LiteralPath "Env:$key" -ErrorAction SilentlyContinue }
        foreach ($item in $previous) { Set-Item -LiteralPath "Env:$($item.Name)" -Value $item.Value }
    }
    exit $code
}
if ($Victory -or $SeriesS -or $PrintEnv) { throw '-Victory, -SeriesS and -PrintEnv require -Community.' }

$settings = @{
    VICTORY_TEXTURE_NO_WAIT = '1'; VICTORY_RELAY = '2'; VICTORY_WIDE_BACK = '1'; VICTORY_CARD_REHASH_RUNS = '1'
    VICTORY_JOIN_COPIES = '1'; VICTORY_INDIRECT_WINDOW = '1'; VICTORY_RELAY_COPY = '1'; VICTORY_CARD_STEPS = '2'
    VICTORY_INDIRECT_BATCH = '2'; VICTORY_MAP_THREADS = '1'; VICTORY_TITLE_PRIORITIES = '0'; VICTORY_CARD_AWAKE = '1'
    VICTORY_SHOW_AFTER = '1'; VICTORY_AMBIENT = '0.8'; VICTORY_D3D12_DRED = 'light'; VICTORY_SKIP_PIPELINES = 'none'
}
if ($Safe) {
    $settings.VICTORY_UNDER_WIDE = '0'; $settings.VICTORY_LAND_ECHO = '0'
} else {
    $settings.VICTORY_THIN = '1'; $settings.VICTORY_JOIN_PARTS = '8'; $settings.VICTORY_UPLOAD_AHEAD = '1'
}
if ($RayTracing) { $settings.VICTORY_BVH_BUILDER = '1' }
foreach ($k in $More.Keys) { $settings[$k] = $More[$k] }

$victory = Join-Path $PSScriptRoot "..\target\$Build\victory.exe"
if (-not (Test-Path $victory)) { Write-Host "No $victory. Build it first (README.md)."; return }
if (-not (Test-Path $Exe)) { Write-Host "No $Exe."; return }
# (Other settings left over in this window go; where your files are stays.)
$paths = 'VICTORY_CONFIG', 'VICTORY_GAME_DIR', 'VICTORY_CACHE_DIR', 'VICTORY_DATA_DIR'
Get-ChildItem Env:VICTORY_* | Where-Object { $_.Name -notin $paths } | ForEach-Object { Remove-Item "Env:$($_.Name)" }
foreach ($k in $settings.Keys) { Set-Item "Env:$k" $settings[$k] }
$Exe = (Resolve-Path $Exe).Path
Push-Location (Join-Path $PSScriptRoot '..')   # victory.toml is looked for here
try { & $victory run $Exe --execute } finally { Pop-Location }
