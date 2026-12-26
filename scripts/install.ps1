# AccordCode installer/updater for Windows (PowerShell 5+).
# Verifies SHA-256 from a release manifest and atomically replaces the binary.
param(
    [string]$Version = "",
    [string]$Target = "",
    [string]$InstallDir = $(Join-Path $env:LOCALAPPDATA "AccordCode\bin"),
    [string]$Manifest = $env:ACCORDCODE_UPDATE_MANIFEST,
    [string]$BaseUrl = "",
    [switch]$Help
)

$ErrorActionPreference = "Stop"

if ($Help) {
    Write-Host "Usage: install.ps1 [-Version 0.2.0] [-Target TRIPLE] [-InstallDir DIR] [-Manifest URL|PATH] [-BaseUrl URL]"
    exit 0
}

if (-not $Target) {
    $arch = switch ($env:PROCESSOR_ARCHITECTURE) {
        "AMD64" { "x86_64" }
        "ARM64" { "aarch64" }
        default { throw "Unsupported architecture $env:PROCESSOR_ARCHITECTURE; pass -Target" }
    }
    $Target = "$arch-pc-windows-msvc"
}

if (-not $Manifest) {
    if ($BaseUrl) {
        $Manifest = if ($Version) { "$BaseUrl/manifest-$Version.json" } else { "$BaseUrl/manifest.json" }
    } else {
        throw "Pass -Manifest URL|PATH, -BaseUrl URL, or set ACCORDCODE_UPDATE_MANIFEST"
    }
}

function Assert-ReleaseUrl([string]$url) {
    if ($url -match '^https://') { return }
    if ($url -match '^http://(127\.0\.0\.1|localhost|\[::1\])([:/]|$)') { return }
    throw "Insecure or unsupported URL: $url"
}

$temp = Join-Path ([System.IO.Path]::GetTempPath()) ("accordcode-install-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $temp | Out-Null
try {
    $manifestFile = Join-Path $temp "manifest.json"
    if ($Manifest -match '^https?://') {
        Assert-ReleaseUrl $Manifest
        Invoke-WebRequest -Uri $Manifest -OutFile $manifestFile -UseBasicParsing -TimeoutSec 30
    } else {
        Copy-Item -LiteralPath $Manifest -Destination $manifestFile
    }
    $data = Get-Content -Raw -LiteralPath $manifestFile | ConvertFrom-Json
    $entry = $data.targets.$Target
    if (-not $entry) { throw "No release target $Target in manifest" }
    Assert-ReleaseUrl $entry.url
    if ($entry.sha256 -notmatch '^[0-9a-fA-F]{64}$') { throw "Manifest sha256 is invalid" }

    $staged = Join-Path $InstallDir (".accordcode.download." + $PID + ".exe")
    $targetExe = Join-Path $InstallDir "accordcode.exe"
    $backup = Join-Path $InstallDir (".accordcode.backup." + $PID + ".exe")
    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    try {
        if ($entry.url -match '^https?://') {
            Invoke-WebRequest -Uri $entry.url -OutFile $staged -UseBasicParsing -TimeoutSec 120
        } else {
            Copy-Item -LiteralPath $entry.url -Destination $staged
        }
        if ($entry.size -and ((Get-Item -LiteralPath $staged).Length -ne [int64]$entry.size)) {
            throw "Downloaded binary size mismatch"
        }
        $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $staged).Hash.ToLowerInvariant()
        if ($actual -ne $entry.sha256.ToLowerInvariant()) {
            throw "SHA-256 mismatch; existing binary left unchanged"
        }
        $existed = Test-Path -LiteralPath $targetExe
        if ($existed) {
            if ((Get-Item -LiteralPath $targetExe).LinkType) { throw "Refusing to replace symlinked target" }
            Move-Item -LiteralPath $targetExe -Destination $backup -Force
        }
        try {
            Move-Item -LiteralPath $staged -Destination $targetExe -Force
        } catch {
            if ($existed) { Move-Item -LiteralPath $backup -Destination $targetExe -Force }
            throw "Cannot install binary; previous version restored"
        }
        if ($existed) { Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue }
        Write-Host "Installed AccordCode $($data.version) ($Target) to $targetExe"
    } finally {
        Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue
    }
} finally {
    Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
}
