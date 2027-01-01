<#
.SYNOPSIS
  Fetches third-party build/runtime dependencies into third_party/ (git-ignored).

  - FFmpeg LGPL shared build (headers, import libs, DLLs) -> third_party/ffmpeg
  - adb.exe + AdbWinApi.dll + AdbWinUsbApi.dll from the local Android SDK -> third_party/adb
  - Checks for libclang (needed by ffmpeg-sys-next's bindgen)
#>
[CmdletBinding()]
param(
    [string]$FfmpegVersion = "9.1",
    [switch]$Force
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$root = Split-Path -Parent $PSScriptRoot
$tp = Join-Path $root "third_party"
New-Item -ItemType Directory -Force $tp | Out-Null

# ---------------------------------------------------------------- FFmpeg
$ffDir = Join-Path $tp "ffmpeg"
if ($Force -or -not (Test-Path (Join-Path $ffDir "bin\avcodec-*.dll"))) {
    $name = "ffmpeg-n$FfmpegVersion-latest-win64-lgpl-shared-$FfmpegVersion"
    $base = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest"
    $zip = Join-Path $tp "$name.zip"
    if (-not (Test-Path $zip) -or $Force) {
        Write-Host "Downloading $name.zip ..."
        Invoke-WebRequest -Uri "$base/$name.zip" -OutFile $zip -UseBasicParsing
    }

    Write-Host "Verifying checksum ..."
    $sumsRaw = (Invoke-WebRequest -Uri "$base/checksums.sha256" -UseBasicParsing).Content
    $sums = if ($sumsRaw -is [byte[]]) { [System.Text.Encoding]::UTF8.GetString($sumsRaw) } else { [string]$sumsRaw }
    $line = ($sums -split "`r?`n") | Where-Object { $_ -match [regex]::Escape("$name.zip") } | Select-Object -First 1
    if (-not $line) { throw "Checksum entry for $name.zip not found" }
    $expected = ($line -split '\s+')[0].ToLower()
    $actual = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
    if ($expected -ne $actual) { throw "FFmpeg checksum mismatch: expected $expected got $actual" }

    if (Test-Path $ffDir) { Remove-Item -Recurse -Force $ffDir }
    $tmp = Join-Path $tp "ffmpeg-extract"
    if (Test-Path $tmp) { Remove-Item -Recurse -Force $tmp }
    Expand-Archive -Path $zip -DestinationPath $tmp
    Move-Item (Join-Path $tmp $name) $ffDir
    Remove-Item -Recurse -Force $tmp
    Remove-Item -Force $zip
    Write-Host "FFmpeg -> $ffDir"
} else {
    Write-Host "FFmpeg already present ($ffDir)"
}

# Regenerate MSVC short-format import libraries from *.def so MSVC /DELAYLOAD works cleanly
# (BtbN ships GNU dlltool long-format .lib files which link.exe cannot delay-load).
$libExe = Get-Command lib.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
if (-not $libExe) {
    $vsLib = Get-ChildItem "C:\Program Files*\Microsoft Visual Studio\*\*\VC\Tools\MSVC\*\bin\Hostx64\x64\lib.exe" -ErrorAction SilentlyContinue |
        Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
    if ($vsLib) { $libExe = $vsLib }
}
if (-not $libExe -and (Test-Path "C:\Program Files\LLVM\bin\llvm-lib.exe")) {
    $libExe = "C:\Program Files\LLVM\bin\llvm-lib.exe"
}
$ffLibDir = Join-Path $ffDir "lib"
if ($libExe -and (Test-Path $ffLibDir)) {
    Write-Host "Generating MSVC short-format FFmpeg import libs via $(Split-Path -Leaf $libExe)..."
    Get-ChildItem $ffLibDir -Filter "*-*.def" | ForEach-Object {
        $dllName = "$($_.BaseName).dll"
        $baseName = ($_.BaseName -split '-')[0]
        $outLib = Join-Path $ffLibDir "$baseName.lib"
        $tmpDef = Join-Path $env:TEMP "uvs_$($_.Name)"
        $raw = Get-Content $_.FullName -Raw
        if ($raw -notmatch '(?m)^\s*LIBRARY\s+') {
            $raw = "LIBRARY $dllName`r`n$raw"
        }
        [System.IO.File]::WriteAllText($tmpDef, $raw, (New-Object System.Text.UTF8Encoding($false)))
        & $libExe /NOLOGO "/DEF:$tmpDef" /MACHINE:X64 "/OUT:$outLib" | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "Failed generating MSVC import lib for $dllName" }
        Remove-Item $tmpDef, ($outLib -replace '\.lib$', '.exp') -Force -ErrorAction SilentlyContinue
    }
}

# ---------------------------------------------------------------- adb
$sdk = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } elseif ($env:ANDROID_SDK_ROOT) { $env:ANDROID_SDK_ROOT } else { Join-Path $env:LOCALAPPDATA "Android\Sdk" }
$pt = Join-Path $sdk "platform-tools"
$adbDir = Join-Path $tp "adb"
New-Item -ItemType Directory -Force $adbDir | Out-Null
foreach ($f in "adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll") {
    $src = Join-Path $pt $f
    if (-not (Test-Path $src)) { throw "Missing $src - install Android SDK platform-tools" }
    Copy-Item $src $adbDir -Force
}
Write-Host "adb -> $adbDir ($(& (Join-Path $adbDir 'adb.exe') version | Select-Object -First 1))"

# ---------------------------------------------------------------- libclang
$clangCandidates = @($env:LIBCLANG_PATH, "C:\Program Files\LLVM\bin") | Where-Object { $_ }
$clang = $clangCandidates | Where-Object { Test-Path (Join-Path $_ "libclang.dll") } | Select-Object -First 1
if ($clang) {
    Write-Host "libclang found in $clang"
} else {
    Write-Warning "libclang.dll not found. Install LLVM: winget install --id LLVM.LLVM -e"
}
