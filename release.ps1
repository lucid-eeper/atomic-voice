param(
    [string]$Version = "",
    [string]$Title = "Release Update",
    [string]$Notes = "Latest Atomic Voice release",
    [switch]$SkipBuild,
    # A finished AtomicVoiceSetup.exe (the one from the GitHub release), so the site and GitHub serve the same file.
    [string]$Installer = ""
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $Root

$cargoPath = Join-Path $Root "Cargo.toml"
$cargoRaw = Get-Content $cargoPath -Raw

if ($Version -ne "") {
    $Version = $Version.TrimStart('v', 'V')
    $cargoRaw = [regex]::Replace($cargoRaw, '(?m)^version\s*=\s*"[^"]+"', "version = `"$Version`"", 1)
    Set-Content -Path $cargoPath -Value $cargoRaw -NoNewline
    Write-Host "Updated Cargo.toml version to $Version" -ForegroundColor Cyan
} else {
    if ($cargoRaw -match '(?m)^version\s*=\s*"([^"]+)"') {
        $Version = $Matches[1]
    } else {
        throw "Could not read version from Cargo.toml"
    }
}

Write-Host "=== Publishing Atomic Voice v$Version ===" -ForegroundColor Cyan

if (-not $SkipBuild) {
    Write-Host "[1/5] Building release binary..." -ForegroundColor Yellow
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }
    cargo build --release --locked --manifest-path apo\Cargo.toml --lib --bins
    if ($LASTEXITCODE -ne 0) { throw "building the mic plugin failed" }
    try {
        Copy-Item -Force (Join-Path $Root "target\release\AtomicVoice.exe") (Join-Path $Root "AtomicVoice.exe") -ErrorAction Stop
        Write-Host "Copied AtomicVoice.exe -> COPIED_OK" -ForegroundColor Green
    } catch {
        Write-Host "AtomicVoice.exe is currently running (COPY_LOCKED); installer will use target\release\AtomicVoice.exe." -ForegroundColor DarkYellow
    }
}

if ($Installer -ne "") {
    New-Item -ItemType Directory -Force (Join-Path $Root "dist") | Out-Null
    Copy-Item -Force $Installer (Join-Path $Root "dist\AtomicVoiceSetup.exe")
    Write-Host "[2/5] Using the finished installer $Installer" -ForegroundColor Yellow
} else {
    Write-Host "[2/5] Compiling Inno Setup installer..." -ForegroundColor Yellow
    $iscc = @(
        "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
        "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
        "C:\Program Files\Inno Setup 6\ISCC.exe"
    ) | Where-Object { Test-Path $_ } | Select-Object -First 1

    if (-not $iscc) {
        throw "ISCC.exe (Inno Setup 6) not found. Install via: winget install JRSoftware.InnoSetup"
    }

    & $iscc "/DMyAppVersion=$Version" (Join-Path $Root "installer\AtomicVoice.iss")
    if ($LASTEXITCODE -ne 0) { throw "ISCC failed" }
}

$setupExe = Join-Path $Root "dist\AtomicVoiceSetup.exe"
if (-not (Test-Path $setupExe)) { throw "Missing $setupExe" }

Write-Host "[3/5] Computing SHA-256 and splitting into 15 MiB chunks..." -ForegroundColor Yellow
$hash = (Get-FileHash -Algorithm SHA256 -Path $setupExe).Hash.ToLower()
$fileInfo = Get-Item $setupExe
$totalSize = [int64]$fileInfo.Length

$chunksDir = Join-Path $Root "cloud\public\chunks"
if (Test-Path $chunksDir) {
    Remove-Item -Recurse -Force $chunksDir
}
New-Item -ItemType Directory -Path $chunksDir -Force | Out-Null

$chunkSize = 15 * 1024 * 1024
$buffer = New-Object byte[] $chunkSize
$chunkNames = New-Object System.Collections.Generic.List[string]
$fs = [System.IO.File]::OpenRead($setupExe)
try {
    $idx = 0
    while ($true) {
        $readTotal = 0
        while ($readTotal -lt $chunkSize) {
            $n = $fs.Read($buffer, $readTotal, $chunkSize - $readTotal)
            if ($n -le 0) { break }
            $readTotal += $n
        }
        if ($readTotal -le 0) { break }
        $partName = ("v{0}-part{1:D2}" -f $Version, $idx)
        $partPath = Join-Path $chunksDir $partName
        $outFs = [System.IO.File]::Create($partPath)
        try {
            $outFs.Write($buffer, 0, $readTotal)
        } finally {
            $outFs.Dispose()
        }
        $chunkNames.Add($partName)
        $idx++
    }
} finally {
    $fs.Dispose()
}

Write-Host "[4/5] Writing cloud/public/latest.json ($($chunkNames.Count) chunks, $([math]::Round($totalSize / 1MB, 2)) MB)..." -ForegroundColor Yellow
# Sign version, SHA-256, size and notes with the update key. The app refuses unsigned
# manifests. The key lives only on this PC (back it up; without it no update can ship).
$signKey = Join-Path $env:USERPROFILE ".atomic-voice-release\update-signing.pk8"
if (-not (Test-Path $signKey)) { throw "Update signing key not found at $signKey. Restore it from your backup; do not make a new one (installed apps only accept the old key)." }
$voiceCli = Join-Path $Root "target\release\voice-cli.exe"
if (-not (Test-Path $voiceCli)) { throw "Missing $voiceCli (run cargo build --release)" }
$notesFile = Join-Path $env:TEMP "atomic-voice-notes.txt"
[System.IO.File]::WriteAllText($notesFile, $Notes, (New-Object System.Text.UTF8Encoding($false)))
$sig = (& $voiceCli sign-update --key $signKey --version $Version --sha256 $hash.ToLower() --size $totalSize --notes-file $notesFile | Select-Object -Last 1)
Remove-Item $notesFile -ErrorAction SilentlyContinue
if ($LASTEXITCODE -ne 0 -or $sig -notmatch '^[0-9a-f]{128}$') { throw "Signing the manifest failed: $sig" }

$manifest = [ordered]@{
    version = $Version
    sha256 = $hash
    size = $totalSize
    chunks = @($chunkNames)
    url = "https://voice.lucideeper.com/download/AtomicVoiceSetup.exe"
    notes = $Notes
    sig = $sig
    released_at = (Get-Date).ToUniversalTime().ToString("o")
}
$manifestJson = $manifest | ConvertTo-Json -Depth 4
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[System.IO.File]::WriteAllText((Join-Path $Root "cloud\public\latest.json"), $manifestJson, $utf8NoBom)

$changelogPath = Join-Path $Root "cloud\public\changelog.json"
$changelogList = New-Object System.Collections.Generic.List[object]
if (Test-Path $changelogPath) {
    # Read as UTF-8: PowerShell 5.1 otherwise reads it as ANSI and re-encodes every non-ASCII
    # character on each release, which snowballed the v0.2.8 plus-minus sign into thousands of junk characters.
    $existing = [System.IO.File]::ReadAllText($changelogPath, [System.Text.Encoding]::UTF8) | ConvertFrom-Json
    foreach ($entry in $existing) {
        if ($entry.version -ne "v$Version") {
            $changelogList.Add($entry)
        }
    }
}
$items = @($Notes -split '\s*;\s*' | Where-Object { $_.Trim() -ne '' })
if ($items.Count -eq 0) { $items = @($Notes) }
$newEntry = [PSCustomObject]@{
    version = "v$Version"
    title = $Title
    items = $items
}
$changelogList.Insert(0, $newEntry)
$changelogJson = ConvertTo-Json -InputObject $changelogList.ToArray() -Depth 4
[System.IO.File]::WriteAllText($changelogPath, $changelogJson, $utf8NoBom)

Write-Host "[5/5] Deploying to Cloudflare Workers..." -ForegroundColor Yellow
Push-Location (Join-Path $Root "cloud")
try {
    # wrangler prints warnings on stderr; with "Stop" PowerShell 5.1 treats those as failures.
    # Only its exit code decides.
    $ErrorActionPreference = "Continue"
    npx wrangler deploy 2>&1 | ForEach-Object { "$_" }
    $deployExit = $LASTEXITCODE
    $ErrorActionPreference = "Stop"
    if ($deployExit -ne 0) { throw "wrangler deploy failed ($deployExit)" }
} finally {
    Pop-Location
}

Write-Host "Checking both download addresses..." -ForegroundColor Yellow
$curl = Join-Path $env:SystemRoot "System32\curl.exe"
foreach ($base in @("https://voice.lucideeper.com", "https://atomic-voice.quietpost-7k2.workers.dev")) {
    $ok = $false
    for ($try = 1; $try -le 6 -and -not $ok; $try++) {
        $live = (& $curl -fsSL "$base/latest.json?t=$([DateTimeOffset]::UtcNow.ToUnixTimeSeconds())") -join "`n" | ConvertFrom-Json
        if ($live.version -eq $Version -and $live.sig -eq $sig) {
            $tmp = Join-Path $env:TEMP "av-release-check.exe"
            & $curl -fsSL -o $tmp "$base/download/AtomicVoiceSetup.exe?v=$Version"
            $got = (Get-FileHash -Algorithm SHA256 $tmp).Hash.ToLower()
            Remove-Item $tmp -ErrorAction SilentlyContinue
            if ($got -eq $hash.ToLower()) { $ok = $true; Write-Host "  $base OK" -ForegroundColor Green }
        }
        if (-not $ok) { Start-Sleep -Seconds 10 }
    }
    if (-not $ok) { throw "$base is not serving v$Version correctly yet. Check it before announcing the release." }
}

Write-Host "=== Released Atomic Voice v$Version to https://voice.lucideeper.com ===" -ForegroundColor Green
