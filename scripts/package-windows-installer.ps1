# Build the DevBridge Windows installer after the portable Windows package.
#
# Usage:
#   ./scripts/package-windows-installer.ps1
#   $env:DEBRIDGE_VERSION = "0.2.0"; ./scripts/package-windows-installer.ps1
#
# Environment:
#   DEBRIDGE_VERSION  Version used in the installer name (default: Cargo.toml)
#   ISCC_PATH         Optional path to Inno Setup's ISCC.exe
#
# The release workflow runs package-windows.ps1 first, then this script. The
# portable package is required because the installer also ships its README.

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
    Write-Warning "DEBRIDGE_VERSION ($Version) differs from Cargo.toml ($CargoVersion)."
}

$Exe = Join-Path $Root 'target\release\devbridge.exe'
if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) {
    throw "Release executable not found at $Exe. Run cargo build --release --locked first."
}

$StageReadme = Join-Path $Root "dist\DevBridge-$Version-windows-x64\README-WINDOWS.txt"
if (-not (Test-Path -LiteralPath $StageReadme -PathType Leaf)) {
    throw "Portable Windows package not found at $StageReadme. Run ./scripts/package-windows.ps1 first."
}

$Iscc = [string]$env:ISCC_PATH
if ([string]::IsNullOrWhiteSpace($Iscc)) {
    $candidates = @(
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe')
    )
    $command = Get-Command iscc.exe -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($command) {
        $candidates += $command.Source
    }
    $Iscc = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
}
if ([string]::IsNullOrWhiteSpace($Iscc)) {
    throw 'Inno Setup 6 (ISCC.exe) was not found. Install it with: choco install innosetup -y'
}

$Script = Join-Path $PSScriptRoot 'installer-windows.iss'
Write-Host "Building Windows installer for DevBridge $Version"
& $Iscc "/DVersion=$Version" $Script
if ($LASTEXITCODE -ne 0) {
    throw "Inno Setup failed with exit code $LASTEXITCODE."
}

$Setup = Join-Path $Root "dist\DevBridge-$Version-windows-x64-setup.exe"
if (-not (Test-Path -LiteralPath $Setup -PathType Leaf)) {
    throw "Installer was not produced at $Setup."
}

Write-Output $Setup
