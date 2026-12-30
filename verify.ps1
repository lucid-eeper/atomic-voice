# verify.ps1 - one command to check that Atomic Voice still builds and its tests pass.
# Run it before calling any change "done":   powershell -ExecutionPolicy Bypass -File .\verify.ps1
# Add -Release to also run `cargo deny check` (licences and security advisories), as before every release.
# It stops at the first failing step and exits with code 1. Only automatic tests run here:
# tests marked "ignored" (real devices, models, PDFs) are left out, so no audio device is opened.
param([switch]$Release)

Set-Location -LiteralPath $PSScriptRoot
$steps = @(@{ Name = 'cargo test'; Args = @('test') }, @{ Name = 'cargo test (mic plugin)'; Args = @('test', '--locked', '--manifest-path', 'apo\Cargo.toml') }, @{ Name = 'cargo test (plugin setup)'; Args = @('test', '--locked', '--manifest-path', 'mic-setup\Cargo.toml') })
if ($Release) { $steps += @{ Name = 'cargo deny check'; Args = @('deny', 'check') } }

foreach ($step in $steps) {
    Write-Host "=== $($step.Name) ==="
    & cargo @($step.Args)
    if ($LASTEXITCODE -ne 0) {
        Write-Host "FAILED: $($step.Name) (exit $LASTEXITCODE)" -ForegroundColor Red
        exit 1
    }
}
Write-Host "=== All checks passed ===" -ForegroundColor Green
exit 0
