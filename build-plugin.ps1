# Builds the plugin, then the program that carries it (mic-setup.exe), and tells the build of the
# app that follows in this window which program it may start as administrator. The order matters:
# plugin -> mic-setup.exe -> AtomicVoice.exe. Always build these three together for a release.
$ErrorActionPreference = 'Stop'
Remove-Item Env:AV_PLUGIN, Env:AV_MIC_SETUP -ErrorAction SilentlyContinue
Push-Location -LiteralPath $PSScriptRoot
try {
    cargo build --release --locked --manifest-path apo\Cargo.toml --lib
    if ($LASTEXITCODE -ne 0) { throw 'building the plugin failed' }
    $env:AV_PLUGIN = (Resolve-Path 'apo\target\release\atomic_voice_apo.dll').ProviderPath
    cargo build --release --locked --manifest-path mic-setup\Cargo.toml
    if ($LASTEXITCODE -ne 0) { throw 'building mic-setup failed' }
    $env:AV_MIC_SETUP = (Resolve-Path 'mic-setup\target\release\mic-setup.exe').ProviderPath
    Get-FileHash $env:AV_PLUGIN, $env:AV_MIC_SETUP | ForEach-Object { Write-Host "$($_.Hash.ToLower())  $(Split-Path -Leaf $_.Path)" }
} finally {
    Pop-Location
}
