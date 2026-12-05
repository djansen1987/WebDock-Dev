# Builds a versioned release binary and Windows installer.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

cargo build --release
if ($LASTEXITCODE -ne 0) { throw 'cargo build failed' }
$version = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages |
    Where-Object { $_.name -eq 'webdock-dev' } | Select-Object -ExpandProperty version
if (-not $version) { throw 'Could not determine package version' }
New-Item -ItemType Directory -Force -Path "$PSScriptRoot\dist" | Out-Null
Copy-Item "$PSScriptRoot\target\release\webdock-dev.exe" "$PSScriptRoot\dist\WebDock-Dev-$version.exe"

$iscc = (Get-Command iscc -ErrorAction SilentlyContinue).Source
if (-not $iscc) {
    $iscc = @(
        "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $iscc) { throw 'Inno Setup 6 not found. Install it with: winget install JRSoftware.InnoSetup' }

& $iscc "/DAppVersion=$version" installer\setup.iss
if ($LASTEXITCODE -ne 0) { throw 'Inno Setup compile failed' }
Write-Host "Application: $PSScriptRoot\dist\WebDock-Dev-$version.exe"
Write-Host "Installer: $PSScriptRoot\dist\WebDock-Dev-Setup-$version.exe"
