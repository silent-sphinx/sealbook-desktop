# Builds a portable .zip for 64-bit Windows into target\package.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
Set-Location (Join-Path $PSScriptRoot '..')

if (-not $env:SEALBOOK_VERSION) {
    $env:SEALBOOK_VERSION = ((cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages | Where-Object name -eq 'sealbook-desktop').version
}
$version = $env:SEALBOOK_VERSION
$out = 'target\package'
$stage = Join-Path $out 'Sealbook'
$zip = Join-Path $out "Sealbook-$version-windows-x64.zip"

# Link the C runtime statically, so the Visual C++ redistributable is not needed.
$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --release --locked

if (Test-Path $out) { Remove-Item $out -Recurse -Force }
New-Item $stage -ItemType Directory -Force | Out-Null
Copy-Item 'target\release\sealbook-desktop.exe' (Join-Path $stage 'Sealbook.exe')
Copy-Item '..\sealbook\LICENSE', '..\sealbook\NOTICE' $stage
Copy-Item 'assets\fonts\OFL.txt' (Join-Path $stage 'Inter-OFL.txt')
Compress-Archive -Path $stage -DestinationPath $zip
Remove-Item $stage -Recurse -Force

Write-Host "Built $zip"
