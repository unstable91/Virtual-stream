<#
.SYNOPSIS
    Builds the standalone single-file Windows 11 installer `dist\UnstableVS-Setup.exe`.
#>
$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
. "$root\scripts\dev-env.ps1"

Write-Host "[1/3] Building release binaries (uvs-app + uvs-installer)..." -ForegroundColor Cyan
Get-Process unstablevs, uvs-installer, UnstableVS-Setup -ErrorAction SilentlyContinue | Stop-Process -Force
cargo build --release -p uvs-app -p uvs-installer
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$releaseDir = Join-Path $root "target\release"
$distDir = Join-Path $root "dist"
New-Item -ItemType Directory -Force -Path $distDir | Out-Null

# Exact minimal runtime payload verified via llvm-objdump (saves >60 MB vs full FFmpeg suite)
$payloadFiles = @(
    @{ Src = (Join-Path $releaseDir "unstablevs.exe");              Name = "unstablevs.exe" },
    @{ Src = (Join-Path $root "third_party\ffmpeg\bin\avcodec-63.dll");   Name = "avcodec-63.dll" },
    @{ Src = (Join-Path $root "third_party\ffmpeg\bin\avutil-61.dll");    Name = "avutil-61.dll" },
    @{ Src = (Join-Path $root "third_party\ffmpeg\bin\swresample-7.dll"); Name = "swresample-7.dll" },
    @{ Src = (Join-Path $root "third_party\adb\adb.exe");           Name = "adb.exe" },
    @{ Src = (Join-Path $root "third_party\adb\AdbWinApi.dll");     Name = "AdbWinApi.dll" },
    @{ Src = (Join-Path $root "third_party\adb\AdbWinUsbApi.dll");  Name = "AdbWinUsbApi.dll" },
    @{ Src = (Join-Path $root "LICENSE");                           Name = "LICENSE.txt" },
    @{ Src = (Join-Path $root "NOTICE");                            Name = "NOTICE.txt" },
    @{ Src = (Join-Path $root "THIRD_PARTY_LICENSES.md");           Name = "THIRD_PARTY_LICENSES.md" },
    @{ Src = (Join-Path $root "LICENSES\FFMPEG-LGPL-3.0.txt");      Name = "FFMPEG-LGPL-3.0.txt" },
    @{ Src = (Join-Path $root "PRIVACY_POLICY.md");                 Name = "PRIVACY_POLICY.md" }
)

foreach ($item in $payloadFiles) {
    if (-not (Test-Path $item.Src)) {
        throw "Missing required payload file: $($item.Src)"
    }
}

Write-Host "[2/3] Compressing runtime payload (GZip Optimal)..." -ForegroundColor Cyan
$gzTemp = Join-Path $distDir "payload.gz.tmp"
if (Test-Path $gzTemp) { Remove-Item $gzTemp -Force }

$outStream = [System.IO.File]::Create($gzTemp)
$gzStream = New-Object System.IO.Compression.GZipStream($outStream, [System.IO.Compression.CompressionLevel]::Optimal)
try {
    $countBytes = [BitConverter]::GetBytes([UInt32]$payloadFiles.Count)
    $gzStream.Write($countBytes, 0, 4)

    foreach ($item in $payloadFiles) {
        $nameBytes = [System.Text.Encoding]::UTF8.GetBytes($item.Name)
        $nlenBytes = [BitConverter]::GetBytes([UInt16]$nameBytes.Length)
        $fi = Get-Item $item.Src
        $flenBytes = [BitConverter]::GetBytes([UInt64]$fi.Length)

        $gzStream.Write($nlenBytes, 0, 2)
        $gzStream.Write($nameBytes, 0, $nameBytes.Length)
        $gzStream.Write($flenBytes, 0, 8)

        $inStream = [System.IO.File]::OpenRead($item.Src)
        try {
            $inStream.CopyTo($gzStream)
        } finally {
            $inStream.Dispose()
        }
        Write-Host ("  + {0,-20} ({1:N1} MB)" -f $item.Name, ($fi.Length / 1MB))
    }
} finally {
    $gzStream.Dispose()
    $outStream.Dispose()
}

Write-Host "[3/3] Assembling standalone dist\UnstableVS-Setup.exe..." -ForegroundColor Cyan
$stubExe = Join-Path $releaseDir "uvs-installer.exe"
$finalExe = Join-Path $distDir "UnstableVS-Setup.exe"
$gzInfo = Get-Item $gzTemp

$finalStream = [System.IO.File]::Create($finalExe)
try {
    $stubStream = [System.IO.File]::OpenRead($stubExe)
    try { $stubStream.CopyTo($finalStream) } finally { $stubStream.Dispose() }

    $payloadStream = [System.IO.File]::OpenRead($gzTemp)
    try { $payloadStream.CopyTo($finalStream) } finally { $payloadStream.Dispose() }

    $lenBytes = [BitConverter]::GetBytes([UInt64]$gzInfo.Length)
    $magicBytes = [System.Text.Encoding]::ASCII.GetBytes("UVSSFX01")
    $finalStream.Write($lenBytes, 0, 8)
    $finalStream.Write($magicBytes, 0, 8)
} finally {
    $finalStream.Dispose()
}

Remove-Item $gzTemp -Force
$finalInfo = Get-Item $finalExe
Write-Host ("`nSUCCESS: Built {0} ({1:N1} MB)" -f $finalInfo.FullName, ($finalInfo.Length / 1MB)) -ForegroundColor Green
