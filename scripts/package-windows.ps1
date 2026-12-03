# Build an unsigned, portable Windows x64 release archive.
#
# The archive is named DevBridge-<version>-windows-x64.zip and contains
# DevBridge.exe and README-WINDOWS.txt at its root. It is the release asset
# consumed by the updater.
#
# Usage:
#   ./scripts/package-windows.ps1
#   $env:DEBRIDGE_VERSION = "0.2.0"; $env:DEBRIDGE_SKIP_BUILD = "1"; ./scripts/package-windows.ps1
#
# Environment:
#   DEBRIDGE_VERSION     Version to use in the asset name
#                        (default: the package version in Cargo.toml)
#   DEBRIDGE_SKIP_BUILD  Set to 1 to package an existing target/release/devbridge.exe
#   DEBRIDGE_DIST        Output directory (default: <repo>/dist)
#   CARGO_TARGET_DIR     Cargo target directory override

[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Root = Split-Path -Parent $PSScriptRoot
Set-Location -LiteralPath $Root

function Get-CargoPackageVersion {
    $cargoToml = Join-Path $Root 'Cargo.toml'
    $match = Select-String -LiteralPath $cargoToml -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
    if (-not $match) {
        throw "Could not read the package version from $cargoToml."
    }
    return $match.Matches[0].Groups[1].Value
}

$CargoVersion = Get-CargoPackageVersion
$Version = [string]$env:DEBRIDGE_VERSION
if ([string]::IsNullOrWhiteSpace($Version)) {
    $Version = $CargoVersion
}
if ([string]::IsNullOrWhiteSpace($Version)) {
    throw 'DEBRIDGE_VERSION is empty and Cargo.toml has no package version.'
}
if ($Version -ne $CargoVersion) {
    Write-Warning "DEBRIDGE_VERSION ($Version) differs from Cargo.toml ($CargoVersion); the binary will still report the Cargo.toml version."
}

$SkipBuild = ([string]$env:DEBRIDGE_SKIP_BUILD) -eq '1'

$DistInput = [string]$env:DEBRIDGE_DIST
if ([string]::IsNullOrWhiteSpace($DistInput)) {
    $DistInput = 'dist'
}
if ([System.IO.Path]::IsPathRooted($DistInput)) {
    $Dist = $DistInput
} else {
    $Dist = Join-Path $Root $DistInput
}

$TargetInput = [string]$env:CARGO_TARGET_DIR
if ([string]::IsNullOrWhiteSpace($TargetInput)) {
    $Target = Join-Path $Root 'target'
} elseif ([System.IO.Path]::IsPathRooted($TargetInput)) {
    $Target = $TargetInput
} else {
    $Target = Join-Path $Root $TargetInput
}

$Exe = Join-Path $Target 'release\devbridge.exe'
$Stage = Join-Path $Dist "DevBridge-$Version-windows-x64"
$StageExe = Join-Path $Stage 'DevBridge.exe'
$StageReadme = Join-Path $Stage 'README-WINDOWS.txt'
$Zip = Join-Path $Dist "DevBridge-$Version-windows-x64.zip"

if (-not $SkipBuild) {
    $cargo = Get-Command cargo -ErrorAction SilentlyContinue
    if (-not $cargo) {
        $fallback = Join-Path $HOME '.cargo\bin'
        if (Test-Path -LiteralPath $fallback) {
            $env:PATH = "$fallback;$env:PATH"
            $cargo = Get-Command cargo -ErrorAction SilentlyContinue
        }
    }
    if (-not $cargo) {
        throw 'cargo was not found on PATH. Install Rust 1.100.1 or set DEBRIDGE_SKIP_BUILD=1 to package an existing build.'
    }
    Write-Host "Building devbridge $Version"
    & cargo build --release --locked
    if ($LASTEXITCODE -ne 0) {
        throw "cargo build --release --locked failed with exit code $LASTEXITCODE."
    }
}

if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) {
    throw "Release executable not found at $Exe. Build it with 'cargo build --release --locked' or unset DEBRIDGE_SKIP_BUILD."
}

New-Item -ItemType Directory -Path $Dist -Force | Out-Null
if (Test-Path -LiteralPath $Stage) {
    Remove-Item -LiteralPath $Stage -Recurse -Force
}
if (Test-Path -LiteralPath $Zip) {
    Remove-Item -LiteralPath $Zip -Force
}
New-Item -ItemType Directory -Path $Stage -Force | Out-Null

Copy-Item -LiteralPath $Exe -Destination $StageExe -Force

$readme = @'
DevBridge for Windows
=====================

This archive contains an unsigned portable build of DevBridge __VERSION__ for
64-bit Windows. There is no installer.

Requirements
------------
- 64-bit Windows 10 or newer
- Azure DevOps access through either the Azure CLI (`az login`) or a personal
  access token saved in Settings -> Connections
  Install the CLI with: winget install --id Microsoft.AzureCLI
- Jira (optional): configure an API token in Settings -> Connections

Run
---
1. Extract this archive to a permanent folder, for example:
     %LOCALAPPDATA%\DevBridge
2. Run DevBridge.exe.
3. This build is not code-signed, so Windows SmartScreen may warn that the
   publisher is unknown. Choose "More info" -> "Run anyway" only if you trust
   the download and verified its SHA-256 checksum.
4. If DevBridge reports that the Azure CLI is not signed in, run `az login`
   in a terminal and restart DevBridge.

DevBridge keeps its local cache in %APPDATA%\DevBridge. Azure DevOps and Jira
credentials are never stored in that cache.
'@
$readme = $readme.Replace('__VERSION__', $Version).TrimEnd() + [Environment]::NewLine
Set-Content -LiteralPath $StageReadme -Value $readme -Encoding ASCII

Compress-Archive -LiteralPath @($StageExe, $StageReadme) -DestinationPath $Zip -CompressionLevel Optimal

Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::OpenRead($Zip)
try {
    $names = @($archive.Entries | ForEach-Object { $_.FullName })
} finally {
    $archive.Dispose()
}
foreach ($required in @('DevBridge.exe', 'README-WINDOWS.txt')) {
    if ($names -notcontains $required) {
        throw "Packaged archive $Zip is missing $required at its root."
    }
}

Write-Output $Zip
