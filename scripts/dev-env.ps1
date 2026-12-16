<#
.SYNOPSIS
  Dot-source this script to configure the current PowerShell session for building UnstableVS:
    . .\scripts\dev-env.ps1
#>
$root = Split-Path -Parent $PSScriptRoot
$tp = Join-Path $root "third_party"

$env:FFMPEG_DIR = Join-Path $tp "ffmpeg"
if (-not $env:LIBCLANG_PATH -and (Test-Path "C:\Program Files\LLVM\bin\libclang.dll")) {
    $env:LIBCLANG_PATH = "C:\Program Files\LLVM\bin"
}
if (-not $env:ANDROID_HOME) {
    $env:ANDROID_HOME = Join-Path $env:LOCALAPPDATA "Android\Sdk"
}
if (-not $env:JAVA_HOME -or -not (Test-Path (Join-Path $env:JAVA_HOME "bin\java.exe"))) {
    $jdk = Get-ChildItem "C:\Program Files\Java" -Directory -Filter "jdk-*" -ErrorAction SilentlyContinue |
        Sort-Object Name -Descending | Select-Object -First 1
    if ($jdk) { $env:JAVA_HOME = $jdk.FullName }
}

$paths = @((Join-Path $tp "ffmpeg\bin"), (Join-Path $tp "adb"))
foreach ($p in $paths) {
    if (($env:PATH -split ';') -notcontains $p) { $env:PATH = "$p;$env:PATH" }
}

Write-Host "FFMPEG_DIR    = $env:FFMPEG_DIR"
Write-Host "LIBCLANG_PATH = $env:LIBCLANG_PATH"
Write-Host "ANDROID_HOME  = $env:ANDROID_HOME"
Write-Host "JAVA_HOME     = $env:JAVA_HOME"
