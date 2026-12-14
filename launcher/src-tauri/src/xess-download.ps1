$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Net.Http
Add-Type -AssemblyName System.IO.Compression.FileSystem
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$archivePath = Join-Path $env:VIVID_XESS_TEMP 'xess.zip'
$progressPath = Join-Path $env:VIVID_XESS_TEMP 'progress.txt'
$client = New-Object System.Net.Http.HttpClient
try {
    $response = $client.GetAsync($env:VIVID_XESS_URL, [Net.Http.HttpCompletionOption]::ResponseHeadersRead).GetAwaiter().GetResult()
    try {
        $response.EnsureSuccessStatusCode() | Out-Null
        $total = [long]$response.Content.Headers.ContentLength
        $done = [long]0
        [IO.File]::WriteAllText($progressPath, "0 $total`n")
        $stream = $response.Content.ReadAsStreamAsync().GetAwaiter().GetResult()
        try {
            $file = [IO.File]::Create($archivePath)
            try {
                $buffer = New-Object byte[] (128 * 1024)
                $timer = [Diagnostics.Stopwatch]::StartNew()
                while (($count = $stream.Read($buffer, 0, $buffer.Length)) -gt 0) {
                    $file.Write($buffer, 0, $count)
                    $done += $count
                    if ($timer.ElapsedMilliseconds -ge 250) {
                        [IO.File]::WriteAllText($progressPath, "$done $total`n")
                        $timer.Restart()
                    }
                }
            } finally { $file.Dispose() }
        } finally { $stream.Dispose() }
        [IO.File]::WriteAllText($progressPath, "$done $total`n")
    } finally { $response.Dispose() }
} finally { $client.Dispose() }

if ((Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash -ne $env:VIVID_XESS_SHA256) { exit 2 }
$zip = [IO.Compression.ZipFile]::OpenRead($archivePath)
try {
    $files = @{
        'bin/libxess_fg.dll' = 'libxess_fg.dll'
        'bin/libxell.dll' = 'libxell.dll'
        'LICENSE.txt' = 'LICENSE-XeSS.txt'
    }
    foreach ($name in $files.Keys) {
        $entry = $zip.GetEntry($name)
        if ($null -eq $entry -or $entry.Length -eq 0) { throw "Missing XeSS archive entry: $name" }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $env:VIVID_XESS_TEMP $files[$name]))
    }
} finally { $zip.Dispose() }
