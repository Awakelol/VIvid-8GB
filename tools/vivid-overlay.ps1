# VIvid stats for a single runner. The launcher supplies its PID for child discovery
# and the run log for texture-pool diagnostics. Use -RunnerId to attach directly.
param(
    [int]$RunnerId,
    [int]$LauncherId,
    [string]$RunnerName = 'victory.exe',
    [string]$Build = 'unknown',
    [string]$Commit = '',
    [ValidateSet('X', 'S')][string]$Profile = 'X',
    [string]$OutputSize = $env:KLBF_X_OUTPUT,
    [string]$Upscaler = 'Title upscaler',
    [ValidateSet('On', 'Off', 'Off (probes)')][string]$RayTracing = 'Off',
    [switch]$FrameGen,
    [string]$RunLog
)
$ErrorActionPreference = 'Stop'

function Get-VividRows([string]$Caption, [string]$Cpu, [string]$Gpu, [string]$Ram, [string]$Pool) {
    $fps = $low = $frame = $vram = 'n/a'
    $draws = $compiling = ''
    $series = $Profile
    $scaling = if ($OutputSize) { "$Upscaler (output $OutputSize)" } else { $Upscaler }
    $fg = if ($FrameGen) { 'On' } else { 'Off' }
    foreach ($field in ($Caption -split '\s+\|\s+')) {
        switch -Regex ($field) {
            '^(\d+(?:\.\d+)?) FPS(?: \(([^)]+)\))?' {
                $fps = $Matches[1]
                $detail = $Matches[2]
                if ($detail -eq 'FG paused') { $fg = 'Paused' }
                elseif ($detail -match '^(?:(FG\d+), )?base (\d+)$') {
                    $fps += " (base $($Matches[2]))"
                    $fg = if ($Matches[1]) { "On ($($Matches[1]))" } else { 'On' }
                }
            }
            '^1% (\d+(?:\.\d+)?)' { $low = $Matches[1] }
            '^(\d+(?:\.\d+)? ms)' { $frame = $Matches[1] }
            '^([\d.]+k?) draws' { $draws = $Matches[1] }
            '^Profile ([XS]) ([^|]+)' {
                $series = $Matches[1]
                $scaling = ($Matches[2] -split '\s+(?:F[78]\b|\u2014)', 2)[0].Trim()
            }
            '^VRAM ([\d.]+/[\d.]+ GB)' { $vram = $Matches[1] }
            '^RAM ([\d.]+ GB(?: \([\d.]+ \+ [\d.]+ shared\))?)' { $Ram = $Matches[1] }
            '^compiling (\d+) shaders' { $compiling = $Matches[1] }
        }
    }
    "FPS $fps   |   1% low $low   |   Frame $frame"
    "CPU $Cpu   |   GPU 3D $Gpu"
    "VRAM $vram   |   RAM $Ram"
    if ($Pool) { $Pool }
    "Series $series   |   $scaling"
    "Ray tracing $RayTracing   |   Frame generation $fg"
    if ($draws -or $compiling) {
        $details = @()
        if ($draws) { $details += "$draws draws" }
        if ($compiling) { $details += "Compiling $compiling shaders" }
        $details -join '   |   '
    }
}

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -ReferencedAssemblies System.Windows.Forms,System.Drawing -TypeDefinition @"
using System;
using System.Windows.Forms;
using System.Runtime.InteropServices;

public sealed class VividStatsWindow : Form {
    protected override bool ShowWithoutActivation { get { return true; } }
    protected override CreateParams CreateParams {
        get {
            CreateParams cp = base.CreateParams;
            // WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT
            cp.ExStyle |= 0x080000A0;
            return cp;
        }
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Point { public int X, Y; }
    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct ProcessEntry {
        public uint Size, Usage, Id;
        public IntPtr Heap;
        public uint Module, Threads, ParentId;
        public int Priority;
        public uint Flags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 260)] public string Name;
    }
    [DllImport("kernel32.dll")] private static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint id);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)] private static extern bool Process32FirstW(IntPtr snapshot, ref ProcessEntry entry);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)] private static extern bool Process32NextW(IntPtr snapshot, ref ProcessEntry entry);
    [DllImport("kernel32.dll")] private static extern bool CloseHandle(IntPtr handle);
    [DllImport("user32.dll")] private static extern bool ClientToScreen(IntPtr h, ref Point pt);
    [DllImport("user32.dll")] private static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] private static extern bool IsIconic(IntPtr h);
    [DllImport("user32.dll")] private static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] private static extern bool SetProcessDpiAwarenessContext(IntPtr context);

    public static void EnableMonitorDpi() {
        SetProcessDpiAwarenessContext(new IntPtr(-4));
    }

    public static int FindRunner(int launcherId, string name) {
        IntPtr snapshot = CreateToolhelp32Snapshot(2, 0); // TH32CS_SNAPPROCESS
        if (snapshot == new IntPtr(-1)) return 0;
        try {
            ProcessEntry entry = new ProcessEntry();
            entry.Size = (uint)Marshal.SizeOf(typeof(ProcessEntry));
            if (!Process32FirstW(snapshot, ref entry)) return 0;
            do {
                if (entry.ParentId == launcherId && String.Equals(entry.Name, name, StringComparison.OrdinalIgnoreCase))
                    return (int)entry.Id;
            } while (Process32NextW(snapshot, ref entry));
            return 0;
        } finally {
            CloseHandle(snapshot);
        }
    }

    public void Follow(IntPtr game) {
        Point origin = new Point();
        if (game == IntPtr.Zero || GetForegroundWindow() != game || IsIconic(game) || !ClientToScreen(game, ref origin)) {
            Hide();
            return;
        }
        // SWP_NOSIZE | SWP_NOACTIVATE
        SetWindowPos(Handle, new IntPtr(-1), origin.X + 10, origin.Y + 10, 0, 0, 0x0011);
        if (!Visible) Show();
    }
}
"@
[VividStatsWindow]::EnableMonitorDpi()

$form = New-Object VividStatsWindow
$form.FormBorderStyle = 'None'
$form.ShowInTaskbar = $false
$form.TopMost = $true
$form.StartPosition = 'Manual'
$form.AutoSize = $true
$form.AutoSizeMode = 'GrowAndShrink'
$form.BackColor = [Drawing.Color]::FromArgb(20, 20, 20)
$form.Opacity = 0.84

$panel = New-Object Windows.Forms.FlowLayoutPanel
$panel.FlowDirection = 'TopDown'
$panel.WrapContents = $false
$panel.AutoSize = $true
$panel.Padding = New-Object Windows.Forms.Padding(10, 6, 10, 6)
$heading = New-Object Windows.Forms.Label
$heading.AutoSize = $true
$heading.UseMnemonic = $false
$heading.ForeColor = [Drawing.Color]::FromArgb(255, 210, 80)
$heading.Font = New-Object Drawing.Font('Segoe UI Semibold', 14)
$heading.Text = "VIvid  |  $Build"
if ($Commit) { $heading.Text += " ($Commit)" }
$stats = New-Object Windows.Forms.Label
$stats.AutoSize = $true
$stats.UseMnemonic = $false
$stats.ForeColor = [Drawing.Color]::FromArgb(235, 235, 235)
$stats.Font = New-Object Drawing.Font('Segoe UI', 13)
$panel.Controls.Add($heading)
$panel.Controls.Add($stats)
$form.Controls.Add($panel)

$runner = $null
$launcher = $null
$reader = $null
$pool = ''
$lastCpu = $null
$lastSample = 0.0
$clock = [Diagnostics.Stopwatch]::StartNew()
$timer = New-Object Windows.Forms.Timer
$timer.Interval = 500
$timer.Add_Tick({
    try {
        if (-not $script:runner) {
            if ($LauncherId -and -not $launcher.HasExited -and $clock.Elapsed.TotalSeconds -lt 30) {
                $child = [VividStatsWindow]::FindRunner($LauncherId, $RunnerName)
                if ($child) {
                    $script:runner = Get-Process -Id $child -ErrorAction SilentlyContinue
                }
                return
            }
            [Windows.Forms.Application]::ExitThread()
            return
        }
        $runner.Refresh()
        if ($runner.HasExited) {
            [Windows.Forms.Application]::ExitThread()
            return
        }

        $cpu = 'n/a'
        $now = $clock.Elapsed.TotalSeconds
        $cpuTime = $runner.TotalProcessorTime.TotalSeconds
        if ($null -ne $lastCpu -and $now -gt $lastSample) {
            $cpu = '{0:0}%' -f (100 * ($cpuTime - $lastCpu) / ($now - $lastSample) / [Environment]::ProcessorCount)
        }
        $script:lastCpu = $cpuTime
        $script:lastSample = $now

        $gpu = 'n/a'
        try {
            $engines = (Get-Counter "\GPU Engine(pid_$($runner.Id)_*engtype_3D)\Utilization Percentage").CounterSamples |
                Where-Object { $_.Status -in 0, 1 }
            if ($engines) {
                $gpu = '{0:0}%' -f (($engines | Measure-Object CookedValue -Sum).Sum)
            }
        } catch {}

        if ($reader) {
            # Bound each refresh even if a verbose run writes faster than we read.
            for ($i = 0; $i -lt 256 -and $null -ne ($line = $reader.ReadLine()); $i++) {
                if ($line -match 'texture blocks drained .*held by textures (\d+) MB,.*budget (\d+) MB') {
                    $script:pool = "Texture pool held $($Matches[1]) MB   |   Card budget $($Matches[2]) MB"
                }
            }
        }

        $caption = $runner.MainWindowTitle
        $ram = '{0:0.0} GB' -f ($runner.WorkingSet64 / 1GB)
        $rows = (Get-VividRows $caption $cpu $gpu $ram $pool) -join [Environment]::NewLine
        if ($stats.Text -ne $rows) { $stats.Text = $rows }
        $form.Follow($runner.MainWindowHandle)
    } catch {
        # The runner can exit between polling its process and reading its window.
        if ($runner -and $runner.HasExited) { [Windows.Forms.Application]::ExitThread() }
        else { throw }
    }
})

try {
    if ($RunnerId) { $runner = Get-Process -Id $RunnerId }
    elseif ($LauncherId) { $launcher = Get-Process -Id $LauncherId }
    else { throw 'Supply -RunnerId or -LauncherId.' }
    if ($RunLog) {
        try {
            $stream = [IO.File]::Open($RunLog, 'Open', 'Read', 'ReadWrite')
            $reader = New-Object IO.StreamReader($stream)
        } catch {}
    }
    $timer.Start()
    [Windows.Forms.Application]::Run()
} finally {
    $timer.Dispose()
    $form.Dispose()
    if ($reader) { $reader.Dispose() }
    if ($runner) { $runner.Dispose() }
    if ($launcher) { $launcher.Dispose() }
}
