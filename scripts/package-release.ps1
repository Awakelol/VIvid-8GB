# the players' zip (release.yml, and a local dry run). Includes our own files and SIL OFL notices for the panel fonts.
# The launcher fetches Microsoft's Agility SDK and AMD's FSR DLLs from
# their official sources on the first start (Install-KlbfComponent in launcher-menu.ps1).
#
#   .\scripts\package-release.ps1 -Tag v1.0.0 -Victory target\diag\victory.exe -Out dist
#
# The zip: victory.exe, play.ps1, launcher-menu.ps1, vivid-overlay.ps1, "VIvid.cmd", klbf-lab.ico, README.txt, LICENSE, VERSION and
# SHA256SUMS.txt, VT323-Regular.ttf and the OFL notices at its root (the updater's zip). VIvid.zip beside it:
# the same files in a "VIvid" folder.
param(
    [Parameter(Mandatory)][string]$Tag,
    [Parameter(Mandatory)][string]$Victory,
    [Parameter(Mandatory)][string]$Out,
    # Where play.ps1, launcher-menu.ps1, LICENSE and the icon come from (default: this repository)
    [string]$Source,
    [switch]$Community,
    [switch]$DryRun
)
$ErrorActionPreference = 'Stop'
# Windows PowerShell 5.1 leaves $PSScriptRoot empty in param defaults (BUILD.md runs it with powershell -File)
if (-not $Source) { $Source = Split-Path -Parent $PSScriptRoot }

# The community archive is a manual install with a dedicated allowlist.
# -Community and -DryRun are both off by default.
if ($Community) {
    $name = 'VIvid-8GB-community'
    $zip = Join-Path $Out "$name.zip"
    $files = [ordered]@{ 'VIvid.exe' = $Victory }
    foreach ($relative in @('scripts/play.ps1', 'README.md', 'LICENSE', 'CREDITS.txt', 'THIRD-PARTY-NOTICES.txt',
            'docs/TESTING.md', 'docs/KNOWN-FAULTS.md', 'assets/fonts/VT323-Regular.ttf', 'assets/fonts/OFL.txt',
            'assets/fonts/OFL-Inter.txt', 'assets/fonts/OFL-JetBrainsMono.txt')) {
        $files[$relative] = Join-Path $Source $relative
    }
    foreach ($relative in $files.Keys) {
        if (-not (Test-Path -LiteralPath $files[$relative] -PathType Leaf)) {
            if ($DryRun -and $relative -eq 'VIvid.exe') {
                Write-Warning 'Runner was not supplied at the given path. A real package requires a built victory.exe.'
                continue
            }
            throw "Missing package input for $relative."
        }
    }
    if ($DryRun) {
        Write-Output "Archive: $name.zip ($Tag)"
        foreach ($relative in @($files.Keys) + @('VERSION', 'SHA256SUMS.txt')) {
            Write-Output "$name/$relative"
        }
        return
    }

    $outDir = (New-Item -ItemType Directory -Force -Path $Out).FullName
    $scratch = New-Item -ItemType Directory -Path (Join-Path $outDir ".community-$([guid]::NewGuid().ToString('N'))")
    try {
        $stage = (New-Item -ItemType Directory -Path (Join-Path $scratch.FullName $name)).FullName
        foreach ($relative in $files.Keys) {
            $dest = Join-Path $stage $relative
            New-Item -ItemType Directory -Force -Path (Split-Path -Parent $dest) | Out-Null
            Copy-Item -LiteralPath $files[$relative] -Destination $dest
        }
        Set-Content -LiteralPath (Join-Path $stage 'VERSION') -Value $Tag -Encoding ascii
        $sums = foreach ($relative in @($files.Keys) + 'VERSION' | Sort-Object) {
            $hash = Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $stage $relative)
            '{0} *{1}' -f $hash.Hash.ToLowerInvariant(), $relative
        }
        [IO.File]::WriteAllText((Join-Path $stage 'SHA256SUMS.txt'), ($sums -join "`n") + "`n")
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        $tempZip = Join-Path $scratch.FullName "$name.zip"
        [IO.Compression.ZipFile]::CreateFromDirectory($stage, $tempZip, [IO.Compression.CompressionLevel]::Optimal, $true)
        [IO.File]::Move($tempZip, (Join-Path $outDir "$name.zip"))
    } finally {
        $resolved = (Resolve-Path -LiteralPath $scratch.FullName).ProviderPath
        if ($resolved -eq $scratch.FullName -and (Split-Path -Parent $resolved) -eq $outDir) {
            Remove-Item -LiteralPath $resolved -Recurse -Force
        }
    }
    return $zip
}
if ($DryRun) { throw '-DryRun requires -Community.' }

# (27/11) The same name for every release: the extracted folder keeps it across updates (the version is
# in VERSION, the release tag and the window)
$name = 'VIvid-win64'
$stage = Join-Path $Out $name
$zip = Join-Path $Out "$name.zip"
if (Test-Path -LiteralPath $stage) { Remove-Item -LiteralPath $stage -Recurse -Force }
if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
New-Item -ItemType Directory -Force -Path $stage | Out-Null

Copy-Item -LiteralPath $Victory -Destination (Join-Path $stage 'victory.exe')
foreach ($f in 'play.ps1', 'launcher-menu.ps1', 'LICENSE') { Copy-Item -LiteralPath (Join-Path $Source $f) -Destination $stage }
Copy-Item -LiteralPath (Join-Path $Source 'tools\vivid-overlay.ps1') -Destination $stage
Copy-Item -LiteralPath (Join-Path $Source 'apps\victory\klbf-lab.ico') -Destination $stage
foreach ($f in 'VT323-Regular.ttf', 'OFL.txt', 'OFL-Inter.txt', 'OFL-JetBrainsMono.txt') {
    Copy-Item -LiteralPath (Join-Path $Source "assets\fonts\$f") -Destination $stage
}

# The starter, the same text the launcher writes beside a desktop shortcut
. (Join-Path $Source 'launcher-menu.ps1')
Set-Content -LiteralPath (Join-Path $stage 'VIvid.cmd') -Value (Get-KlbfStarterText) -Encoding ascii

Set-Content -LiteralPath (Join-Path $stage 'README.txt') -Encoding ascii -Value @"
VIvid $Tag (Windows, 64-bit)

1. Extract anywhere.
2. Open the "VIvid" folder and double-click "VIvid.cmd" (Windows may hide the ".cmd" part). Later, use the desktop shortcut it can create.
3. Choose your game folder (your own copy).
4. Play.

Windows SmartScreen: VIvid is not signed. If Windows says it protected your PC, click
"More info" then "Run anyway". If it asks whether to open "VIvid", click Open.

If it doesn't start (nothing happens after double-clicking "VIvid.cmd"):
1. Right-click the zip, Properties, tick "Unblock", OK, then extract it again.
2. Or right-click play.ps1, "Run with PowerShell".
When the launcher itself fails, a message says why, and the details are in
Saved Games\VIvid\logs\launcher-error.txt (or under Saved Games\KLBF Lab if you still use
that folder). Attach it to a bug report.

The first start downloads two official components once, into this folder, each file checked:
Microsoft's DirectX 12 Agility SDK (from Microsoft's NuGet) and AMD FSR (AMD FidelityFX SDK v2.4.0,
from AMD's GitHub), with their licenses beside them. Offline, AMD FSR is skipped and the built-in
upscaler is used; start again online to get it.

Nothing of the game is included: VIvid only runs your own copy. VIvid itself: see LICENSE.
The stats panel and settings menu use Inter and JetBrains Mono (built into VIvid.exe) and VT323, all under the SIL
Open Font License 1.1. See OFL-Inter.txt, OFL-JetBrainsMono.txt and OFL.txt.
Source and help: https://github.com/Awakelol/VIvid-8GB
Prefer to build it yourself? See BUILD.md in the repository.
"@
# (low-end beta) A beta tag (v26.11.3-lowend-beta1) says so at the top: untested, experimental switches off
if ($Tag -match '-beta') {
    $readme = Join-Path $stage 'README.txt'
    Set-Content -LiteralPath $readme -Encoding ascii -Value ("BETA, UNTESTED: a test build. Its experimental switches (Settings, Experimental tab) are all off by default." + [Environment]::NewLine + [Environment]::NewLine + (Get-Content -LiteralPath $readme -Raw))
}

# The version the launcher shows and compares with GitHub's latest release (Get-KlbfVersion)
Set-Content -LiteralPath (Join-Path $stage 'VERSION') -Value $Tag -Encoding ascii

# Every file's hash, sha256sum style (sha256sum -c SHA256SUMS.txt checks them)
$files = Get-ChildItem -LiteralPath $stage -File | Sort-Object Name
$sums = $files | ForEach-Object { '{0} *{1}' -f (Get-FileHash -Algorithm SHA256 -LiteralPath $_.FullName).Hash.ToLower(), $_.Name }
[IO.File]::WriteAllText((Join-Path $stage 'SHA256SUMS.txt'), ($sums -join "`n") + "`n")

Add-Type -AssemblyName System.IO.Compression.FileSystem
[IO.Compression.ZipFile]::CreateFromDirectory($stage, $zip, [IO.Compression.CompressionLevel]::Optimal, $false)

# (v26.11.4) VIvid.zip, for people: the same files inside a top folder "VIvid\" (extracting the flat zip
# spills them loose). VIvid-win64.zip stays flat: the updater (v26.11.2 on) downloads that one.
$folderRoot = Join-Path $Out 'folder'
$folder = Join-Path $folderRoot 'VIvid'
$zip2 = Join-Path $Out 'VIvid.zip'
foreach ($p in $folderRoot, $zip2) { if (Test-Path -LiteralPath $p) { Remove-Item -LiteralPath $p -Recurse -Force } }
New-Item -ItemType Directory -Force -Path $folderRoot | Out-Null
Copy-Item -LiteralPath $stage -Destination $folder -Recurse
[IO.Compression.ZipFile]::CreateFromDirectory($folder, $zip2, [IO.Compression.CompressionLevel]::Optimal, $true)
# Only the flat zip's path is returned (release.yml and tests use it); VIvid.zip is beside it.
$zip
