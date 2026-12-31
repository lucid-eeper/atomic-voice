# Tests the uninstall part of AtomicVoice.iss with a stand-in: another app id, a throw-away folder
# and a program that only writes down how it was started. The installed app, its settings and the
# sound are never touched, and Windows asks nothing. Usage: test-uninstall.ps1
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$repo = Split-Path -Parent $here
$work = Join-Path $env:TEMP "av-uninstall-stand-in-$PID"
New-Item -ItemType Directory $work | Out-Null
$app = "$work\app"; $log = "$work\started.txt"
$id = '{AAAAAAAA-0000-4000-8000-' + ('{0:X12}' -f $PID) + '}'
$entry = "Software\Microsoft\Windows\CurrentVersion\Uninstall\${id}_is1"
function Check($what, $ok) { if ($ok) { "ok   $what" } else { "FAIL $what"; $script:bad++ } }
# Start-Process -Wait can wait for ever here: Windows PowerShell sometimes misses the end of a
# program that only starts another one.
function Run($exe, $with) {
    $p = if ($with) { Start-Process $exe $with -PassThru } else { Start-Process $exe -PassThru }
    if (-not $p.WaitForExit(60000)) { throw "still running after a minute: $exe" }
    Start-Sleep -Milliseconds 800
}
$bad = 0
try {
    # The stand-in: exit code 0, or 1 while the file "broken" is there.
    $src = 'fn main() { use std::io::Write; if std::env::current_exe().unwrap().parent().unwrap().join("mic-setup.exe").exists() { write!(std::fs::OpenOptions::new().create(true).append(true).open(r"LOG").unwrap(), "fresh: ").unwrap(); } let a: Vec<String> = std::env::args().skip(1).collect(); writeln!(std::fs::OpenOptions::new().create(true).append(true).open(r"LOG").unwrap(), "{}", a.join(" ")).unwrap(); std::process::exit(std::path::Path::new(r"WORK\broken").exists() as i32) }'
    [IO.File]::WriteAllText("$work\s.rs", $src.Replace('LOG', $log).Replace('WORK', $work))
    rustc -o "$work\AtomicVoice.exe" "$work\s.rs"
    if ($LASTEXITCODE) { throw 'rustc failed' }

    Set-Content "$work\mic-setup.exe" 'x'

    # The real script without everything that reaches outside its folder.
    $iss = [IO.File]::ReadAllText("$here\AtomicVoice.iss") -replace "`r`n", "`n"
    $code = $iss.Substring($iss.IndexOf('[Code]'))
    $iscc = "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    if (-not (Test-Path $iscc)) { $iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe" }
    # "on" finds a key that every Windows has in place of the plugins' notes.
    # "answer" is a setup whose question is answered with Uninstall.
    foreach ($v in @{ n = 'off'; k = 'SOFTWARE\No Such Key' }, @{ n = 'on'; k = 'SOFTWARE\Microsoft' }, @{ n = 'answer'; k = 'SOFTWARE\No Such Key' }) {
        $text = @"
[Setup]
AppId={$id
AppName=Atomic Voice stand-in
AppVersion=1
DefaultDirName=$app
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=$work
OutputBaseFilename=setup-$($v.n)
DisableProgramGroupPage=yes
[Files]
Source: "$work\AtomicVoice.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "$work\mic-setup.exe"; Flags: dontcopy

"@ + $code.Replace('SOFTWARE\Atomic Voice\Mic', $v.k).Replace('SOFTWARE\Atomic Voice\Headphones', $v.k)
        $text = $text.Replace('{#MyAppVersion}', '2.0.0')
        if ($v.n -eq 'answer') { $text = $text -replace 'case TaskDialogMsgBox\(.*\) of', 'case IDNO of' }
        [IO.File]::WriteAllText("$work\$($v.n).iss", $text)
        & $iscc /Q "$work\$($v.n).iss"
        if ($LASTEXITCODE) { throw 'ISCC failed' }
    }
    function Install($n) {
        if (Test-Path $log) { Remove-Item $log }
        Run "$work\setup-$n.exe" '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART'
        New-Item -ItemType Directory -Force "$app\modules\x" | Out-Null
        Set-Content "$app\modules\x\model.onnx" 'x'
    }
    function Started { if (Test-Path $log) { @(Get-Content $log) -join ',' } else { '' } }
    function Gone { for ($i = 0; $i -lt 50 -and ((Test-Path "HKCU:\$entry") -or (Test-Path "$app\AtomicVoice.exe")); $i++) { Start-Sleep -Milliseconds 100 }; $i -lt 50 }

    Install off
    $k = Get-ItemProperty "HKCU:\$entry"
    Check 'Installed apps opens our window' ($k.UninstallString -eq "`"$app\AtomicVoice.exe`" --uninstall")
    Check 'winget still finds the quiet one' ($k.QuietUninstallString -eq "`"$app\unins000.exe`" /SILENT")
    # As an update does, over an older version that registered Inno's own window.
    Set-ItemProperty "HKCU:\$entry" UninstallString "`"$app\unins000.exe`""
    Install off
    Check 'an update registers our window' ((Get-ItemProperty "HKCU:\$entry").UninstallString -like '*--uninstall')
    Run "$app\unins000.exe"
    Start-Sleep -Milliseconds 500
    Check 'started by hand, it hands over and removes nothing' ((Started) -eq '--uninstall' -and (Test-Path "$app\AtomicVoice.exe") -and (Test-Path "HKCU:\$entry"))
    Remove-Item $log
    Run "$app\unins000.exe" '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART'
    Check 'silent: gone, without any window of ours' ((Gone) -and (Started) -eq '')
    Check 'downloads stay' (Test-Path "$app\modules\x\model.onnx")

    Install on
    Run "$app\unins000.exe" '/VERYSILENT /SUPPRESSMSGBOXES /NORESTART'
    Check 'silent with plugins on: asks once for both' ((Gone) -and (Started) -eq '--take-off all')

    # A broken installation: the program and Inno's uninstaller are not programs any more.
    Install off
    foreach ($f in 'AtomicVoice.exe', 'unins000.exe') { Set-Content "$app\$f" 'broken' }
    foreach ($how in @('off', "/VERYSILENT /SUPPRESSMSGBOXES /OPENUNINSTALLER /DIR=`"$app`""), @('answer', '/SUPPRESSMSGBOXES')) {
        if (Test-Path $log) { Remove-Item $log }
        Run "$work\setup-$($how[0]).exe" $how[1]
        Check "broken, $($how[0]): the setup opens its own copy and installs nothing" ((Started) -eq "fresh: --uninstall-from $app fresh" -and (Get-Content "$app\AtomicVoice.exe") -eq 'broken')
    }
    # An update or repair over it, silently, as the app and winget do.
    Install off
    Check 'silent over a broken one: repaired, no question' ((Get-Item "$app\AtomicVoice.exe").Length -gt 1000 -and (Get-Item "$app\unins000.exe").Length -gt 1000 -and (Started) -eq '')

    Install on
    $env:AV_STAND_IN = $app; $env:AV_ENTRY = $entry
    Push-Location $repo
    $out = cargo test --offline --lib inno_does_the_rest -- --ignored | Out-String
    Pop-Location
    Check 'the window lets Inno do the rest' ($out -match '1 passed')
    Check 'and the plugins are not asked for again' ((Started) -eq '')
} finally {
    if (Test-Path "$app\unins000.exe") { Run "$app\unins000.exe" '/VERYSILENT /SUPPRESSMSGBOXES /LEAVEPARTS'; Start-Sleep 1 }
    Remove-Item -Recurse -Force -LiteralPath $work -ErrorAction SilentlyContinue
}
if ($bad) { exit 1 }
'all passed'
