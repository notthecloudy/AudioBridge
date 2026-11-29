$ErrorActionPreference = 'Stop'
$env:CMAKE_POLICY_VERSION_MINIMUM = '3.5'

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'Rust/Cargo is required. Install it with rustup.rs.'
}

$target = 'x86_64-pc-windows-msvc'
$installed = rustup target list --installed
if ($installed -notcontains $target) {
    rustup target add $target
}

cargo build --release --target $target -p audiobridge-daemon

$root = Resolve-Path (Join-Path $PSScriptRoot '..')
$out = Join-Path $root 'dist\windows-x64'
New-Item -ItemType Directory -Force -Path $out | Out-Null
Copy-Item (Join-Path $root "target\$target\release\audiobridge-daemon.exe") (Join-Path $out 'audiobridge.exe') -Force
Copy-Item (Join-Path $root 'README.md') (Join-Path $out 'README.md') -Force

$archive = Join-Path $root 'dist\audiobridge-windows-x64.zip'
if (Test-Path $archive) { Remove-Item $archive -Force }
Compress-Archive -Path (Join-Path $out '*') -DestinationPath $archive
Write-Host "Created $archive"
