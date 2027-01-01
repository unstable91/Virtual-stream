<#
.SYNOPSIS
    Builds a Microsoft Store–compliant MSIX package (`dist\VirtualStream_<ver>_x64.msix`).
.DESCRIPTION
    Packages `unstablevs.exe`, unmodified dynamically linked LGPL-3.0 FFmpeg DLLs,
    Store visual assets, `resources.pri`, Privacy Policy, and full license notices.
    Explicitly EXCLUDES Google Android SDK Platform-Tools (`adb.exe`, `AdbWinApi.dll`,
    `AdbWinUsbApi.dll`) to comply with the Android SDK License Agreement — the app
    detects existing ADB installations or downloads official Platform-Tools directly
    from Google with explicit user consent on first run.
.PARAMETER IdentityName
    Package Identity Name from Microsoft Partner Center (App identity -> Package/Identity/Name).
.PARAMETER Publisher
    Publisher CN from Microsoft Partner Center (App identity -> Package/Identity/Publisher).
.PARAMETER PublisherDisplayName
    Publisher Display Name from Microsoft Partner Center.
.PARAMETER DisplayName
    App Display Name reserved in Microsoft Partner Center.
.PARAMETER ShortName
    Concise Start Menu / tile display name (`Virtual Stream`).
.PARAMETER Version
    4-part MSIX version string (`Major.Minor.Build.Revision`). Defaults to `Cargo.toml` version + `.0`.
.PARAMETER SkipCargoBuild
    Reuse an already-built `target\release\unstablevs.exe`.
.PARAMETER TestSign
    Sign the resulting `.msix` with a local self-signed development certificate for WACK testing.
    DO NOT use `-TestSign` for the final Partner Center upload (Microsoft signs Store packages automatically).
#>
param(
    [string]$IdentityName = "RupeshRanjan.VirtualStream",
    [string]$Publisher = "CN=RupeshRanjan",
    [string]$PublisherDisplayName = "Rupesh Ranjan",
    [string]$DisplayName = "Virtual Stream — Mirror & Control Phone",
    [string]$ShortName = "Virtual Stream",
    [string]$Version = "",
    [switch]$SkipCargoBuild,
    [switch]$TestSign
)

$ErrorActionPreference = "Stop"

$root = Split-Path -Parent $PSScriptRoot
. "$root\scripts\dev-env.ps1"

# Resolve 4-part version from workspace Cargo.toml if not passed
if ([string]::IsNullOrWhiteSpace($Version)) {
    $cargoToml = Get-Content (Join-Path $root "Cargo.toml") -Raw
    if ($cargoToml -match 'version\s*=\s*"(\d+\.\d+\.\d+)"') {
        $Version = "$($Matches[1]).0"
    } else {
        $Version = "0.1.0.0"
    }
}

# Locate Windows 10/11 SDK tools (MakeAppx.exe, MakePri.exe, SignTool.exe)
$sdkBinRoot = "C:\Program Files (x86)\Windows Kits\10\bin"
$sdkArchDir = Get-ChildItem $sdkBinRoot -Directory -ErrorAction SilentlyContinue |
    Where-Object { Test-Path (Join-Path $_.FullName "x64\makeappx.exe") } |
    Sort-Object Name -Descending |
    Select-Object -First 1
if (-not $sdkArchDir) {
    throw "Windows 10/11 SDK (makeappx.exe) not found under $sdkBinRoot"
}
$sdkX64 = Join-Path $sdkArchDir.FullName "x64"
$makeAppx = Join-Path $sdkX64 "makeappx.exe"
$makePri  = Join-Path $sdkX64 "makepri.exe"
$signTool = Join-Path $sdkX64 "signtool.exe"
Write-Host "Using Windows SDK tools: $sdkX64" -ForegroundColor DarkCyan

# Ensure visual PNG/ICO assets exist
$assetsSrc = Join-Path $root "packaging\msix\Assets"
$icoPath   = Join-Path $root "packaging\msix\unstablevs.ico"
if (-not (Test-Path (Join-Path $assetsSrc "StoreLogo.png")) -or -not (Test-Path $icoPath)) {
    Write-Host "[0/4] Generating Microsoft Store PNG & ICO visual assets..." -ForegroundColor Cyan
    Push-Location $root
    try {
        cargo run -p uvs-win --example gen_store_assets
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    } finally {
        Pop-Location
    }
}

if (-not $SkipCargoBuild) {
    Write-Host "[1/4] Building release unstablevs.exe (delay-loaded LGPL FFmpeg + PE metadata)..." -ForegroundColor Cyan
    Get-Process unstablevs -ErrorAction SilentlyContinue | Stop-Process -Force
    Push-Location $root
    try {
        cargo build --release -p uvs-app
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    } finally {
        Pop-Location
    }
} else {
    Write-Host "[1/4] Skipping cargo build (-SkipCargoBuild set)..." -ForegroundColor Yellow
}

$releaseExe = Join-Path $root "target\release\unstablevs.exe"
if (-not (Test-Path $releaseExe)) {
    throw "Missing release binary: $releaseExe"
}

Write-Host "[2/4] Staging Microsoft Store MSIX payload (zero bundled Google ADB binaries)..." -ForegroundColor Cyan
$stageDir = Join-Path $root "target\msix-stage"
if (Test-Path $stageDir) { Remove-Item -Recurse -Force $stageDir }
New-Item -ItemType Directory -Force -Path $stageDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $stageDir "Assets") | Out-Null

# Store-compliant runtime + compliance docs (explicitly NO adb.exe / AdbWin*.dll!)
$stageFiles = @(
    @{ Src = $releaseExe;                                                   Dst = "unstablevs.exe" },
    @{ Src = (Join-Path $root "third_party\ffmpeg\bin\avcodec-63.dll");     Dst = "avcodec-63.dll" },
    @{ Src = (Join-Path $root "third_party\ffmpeg\bin\avutil-61.dll");      Dst = "avutil-61.dll" },
    @{ Src = (Join-Path $root "third_party\ffmpeg\bin\swresample-7.dll");   Dst = "swresample-7.dll" },
    @{ Src = (Join-Path $root "LICENSE");                                   Dst = "LICENSE.txt" },
    @{ Src = (Join-Path $root "NOTICE");                                    Dst = "NOTICE.txt" },
    @{ Src = (Join-Path $root "THIRD_PARTY_LICENSES.md");                   Dst = "THIRD_PARTY_LICENSES.md" },
    @{ Src = (Join-Path $root "LICENSES\FFMPEG-LGPL-3.0.txt");              Dst = "FFMPEG-LGPL-3.0.txt" },
    @{ Src = (Join-Path $root "PRIVACY_POLICY.md");                         Dst = "PRIVACY_POLICY.md" }
)

foreach ($f in $stageFiles) {
    if (-not (Test-Path $f.Src)) {
        throw "Missing required MSIX payload file: $($f.Src)"
    }
    Copy-Item -Force $f.Src (Join-Path $stageDir $f.Dst)
}

# Copy MSIX visual assets (excluding StoreListing_300x300.png which is only for Partner Center web upload)
Get-ChildItem $assetsSrc -Filter "*.png" |
    Where-Object { $_.Name -ne "StoreListing_300x300.png" } |
    ForEach-Object { Copy-Item -Force $_.FullName (Join-Path $stageDir "Assets\$($_.Name)") }

# Render AppxManifest.xml from template
$tplPath = Join-Path $root "packaging\msix\AppxManifest.xml.template"
$manifestXml = (Get-Content $tplPath -Raw) `
    -replace '\{\{IDENTITY_NAME\}\}', [System.Security.SecurityElement]::Escape($IdentityName) `
    -replace '\{\{PUBLISHER\}\}', [System.Security.SecurityElement]::Escape($Publisher) `
    -replace '\{\{PUBLISHER_DISPLAY_NAME\}\}', [System.Security.SecurityElement]::Escape($PublisherDisplayName) `
    -replace '\{\{DISPLAY_NAME\}\}', [System.Security.SecurityElement]::Escape($DisplayName) `
    -replace '\{\{SHORT_NAME\}\}', [System.Security.SecurityElement]::Escape($ShortName) `
    -replace '\{\{VERSION\}\}', $Version
[System.IO.File]::WriteAllText((Join-Path $stageDir "AppxManifest.xml"), $manifestXml, (New-Object System.Text.UTF8Encoding($false)))

# Hard compliance gate: guarantee zero Android SDK Platform-Tools binaries enter the Store package
$forbidden = @("adb.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll", "fastboot.exe")
foreach ($bad in $forbidden) {
    $hit = Get-ChildItem $stageDir -Recurse -Filter $bad -ErrorAction SilentlyContinue
    if ($hit) {
        throw "COMPLIANCE VIOLATION: Forbidden Android SDK binary '$bad' found in MSIX staging dir!"
    }
}

# Generate a single merged resources.pri so scale-200 & unplated Windows 11 taskbar icons
# resolve natively without emitting separate split resource packs.
if (Test-Path $makePri) {
    Write-Host "[3/4] Generating merged resources.pri for HiDPI & unplated Windows 11 icons..." -ForegroundColor Cyan
    $priConfig = Join-Path $root "target\priconfig.xml"
    & $makePri createconfig /cf $priConfig /dq en-US /o | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "makepri createconfig failed ($LASTEXITCODE)" }
    $cfgXml = Get-Content $priConfig -Raw
    $cfgXml = [regex]::Replace($cfgXml, '(?s)<packaging>.*?</packaging>', '')
    [System.IO.File]::WriteAllText($priConfig, $cfgXml, (New-Object System.Text.UTF8Encoding($false)))
    & $makePri new /pr $stageDir /cf $priConfig /mn (Join-Path $stageDir "AppxManifest.xml") /of (Join-Path $stageDir "resources.pri") /o | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "makepri new failed ($LASTEXITCODE)" }
    Remove-Item $priConfig -Force -ErrorAction SilentlyContinue
} else {
    Write-Host "[3/4] makepri.exe not found; skipping resources.pri generation." -ForegroundColor Yellow
}

Write-Host "[4/4] Packing MSIX archive with MakeAppx.exe..." -ForegroundColor Cyan
$distDir = Join-Path $root "dist"
New-Item -ItemType Directory -Force -Path $distDir | Out-Null
$msixPath = Join-Path $distDir ("VirtualStream_{0}_x64.msix" -f $Version)
if (Test-Path $msixPath) { Remove-Item $msixPath -Force }

& $makeAppx pack /d $stageDir /p $msixPath /o
if ($LASTEXITCODE -ne 0) { throw "makeappx pack failed ($LASTEXITCODE)" }

if ($TestSign) {
    Write-Host "Signing MSIX with local self-signed dev cert for WACK / sideload testing..." -ForegroundColor Yellow
    $cert = Get-ChildItem Cert:\CurrentUser\My | Where-Object { $_.Subject -eq $Publisher -and $_.HasPrivateKey } | Select-Object -First 1
    if (-not $cert) {
        $cert = New-SelfSignedCertificate -Type Custom -Subject $Publisher -KeyUsage DigitalSignature -FriendlyName "UnstableVS Local Dev Test Cert" -CertStoreLocation "Cert:\CurrentUser\My" -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
    }
    & $signTool sign /fd SHA256 /sha1 $cert.Thumbprint $msixPath
    if ($LASTEXITCODE -ne 0) { throw "signtool sign failed ($LASTEXITCODE)" }
}

$fi = Get-Item $msixPath
$hash = (Get-FileHash $msixPath -Algorithm SHA256).Hash
Write-Host ("`nSUCCESS: Built {0} ({1:N1} MB)" -f $fi.FullName, ($fi.Length / 1MB)) -ForegroundColor Green
Write-Host ("SHA-256 : {0}" -f $hash) -ForegroundColor DarkGray
Write-Host ("Identity: {0} | {1} | v{2}" -f $IdentityName, $Publisher, $Version) -ForegroundColor DarkGray
