<#
.SYNOPSIS
  Builds the Android server jar, copies it into desktop/uvs-app/assets/, and builds the Rust host.
#>
[CmdletBinding()]
param(
    [switch]$Release,
    [switch]$SkipAndroid
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot "dev-env.ps1")

if (-not $SkipAndroid) {
    Push-Location (Join-Path $root "android")
    try {
        & .\gradlew.bat :server:assembleRelease :companion:assembleDebug --no-daemon
        if ($LASTEXITCODE -ne 0) { throw "Gradle build failed ($LASTEXITCODE)" }
    } finally {
        Pop-Location
    }

    $apk = Join-Path $root "android\server\build\outputs\apk\release\server-release-unsigned.apk"
    if (-not (Test-Path $apk)) {
        $apk = Join-Path $root "android\server\build\outputs\apk\release\server-release.apk"
    }
    if (-not (Test-Path $apk)) { throw "Built server APK not found in android/server/build/outputs/apk/release" }

    $assets = Join-Path $root "desktop\uvs-app\assets"
    New-Item -ItemType Directory -Force $assets | Out-Null
    Copy-Item $apk (Join-Path $assets "uvs-server.jar") -Force
    Write-Host "Copied server jar -> $assets\uvs-server.jar"

    $companionApk = Join-Path $root "android\companion\build\outputs\apk\debug\companion-debug.apk"
    if (-not (Test-Path $companionApk)) {
        throw "Built companion APK not found at $companionApk"
    }
    Copy-Item $companionApk (Join-Path $assets "uvs-companion.apk") -Force
    Write-Host "Copied companion apk -> $assets\uvs-companion.apk"
}

Push-Location $root
try {
    $argsList = @("build", "-p", "uvs-app")
    if ($Release) { $argsList += "--release" }
    & cargo @argsList
    if ($LASTEXITCODE -ne 0) { throw "Cargo build failed ($LASTEXITCODE)" }

    $outDir = Join-Path $root (if ($Release) { "target\release" } else { "target\debug" })
    Copy-Item (Join-Path $root "third_party\ffmpeg\bin\*.dll") $outDir -Force
    Copy-Item (Join-Path $root "third_party\adb\*") $outDir -Force
    Write-Host "Staged runtime DLLs and adb.exe -> $outDir"
} finally {
    Pop-Location
}
