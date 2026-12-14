$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force packaging/payload | Out-Null
Copy-Item veloce.exe packaging/payload/veloce.exe
rustc --edition=2024 -C opt-level=2 -C strip=symbols packaging/desktop.rs -o packaging/payload/VeloceDesktop.exe
if ($LASTEXITCODE -ne 0) { throw 'Desktop launcher compilation failed' }
$version = '0.1.0'
if ($env:GITHUB_REF_NAME -match '^v(\d+\.\d+\.\d+)$') { $version = $Matches[1] }
$exeVersion = & ./veloce.exe --version
if ($LASTEXITCODE -ne 0 -or "$exeVersion" -ne "veloce $version") { throw "Version mismatch: $exeVersion != $version" }
function Find-Iscc {
    $cmd = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    foreach ($base in @($env:ProgramFiles, ${env:ProgramFiles(x86)})) {
        foreach ($major in @(6,7)) {
            $candidate = Join-Path $base "Inno Setup $major\ISCC.exe"
            if (Test-Path $candidate) { return $candidate }
        }
    }
    return $null
}
$iscc = Find-Iscc
if (!$iscc) {
    choco install innosetup --yes --no-progress
    if ($LASTEXITCODE -ne 0) { throw 'Inno Setup installation failed' }
    $iscc = Find-Iscc
}
if (!$iscc) { throw 'ISCC unavailable' }
& $iscc "/DAppVersion=$version" packaging/veloce.iss
if ($LASTEXITCODE -ne 0) { throw 'Installer build failed' }
$setup = Resolve-Path packaging/dist/VeloceSetup.exe
$dir = Join-Path $env:RUNNER_TEMP 'veloce-install-smoke'
$proc = Start-Process $setup -ArgumentList @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',"/DIR=`"$dir`"") -Wait -PassThru
if ($proc.ExitCode -ne 0) { throw "Installer failed: $($proc.ExitCode)" }
try {
    foreach ($name in @('veloce.exe','VeloceDesktop.exe','yt-dlp.exe','qjs.exe','unins000.exe')) {
        if (!(Test-Path (Join-Path $dir $name))) { throw "Missing $name" }
    }
    & (Join-Path $dir 'veloce.exe') --version
    if ($LASTEXITCODE -ne 0) { throw 'Installed player failed' }
    & (Join-Path $dir 'yt-dlp.exe') --version
    if ($LASTEXITCODE -ne 0) { throw 'Installed resolver failed' }
    & (Join-Path $dir 'qjs.exe') -e 'console.log("quickjs=PASS")'
    if ($LASTEXITCODE -ne 0) { throw 'Installed JS runtime failed' }
    $report = Join-Path $dir 'console-probe.txt'
    $launcher = Start-Process (Join-Path $dir 'VeloceDesktop.exe') -ArgumentList @('desktop-console-probe',"`"$report`"") -Wait -PassThru
    if ($launcher.ExitCode -ne 0) { throw 'Desktop launcher failed' }
    $deadline = [DateTime]::UtcNow.AddSeconds(10)
    while (!(Test-Path $report) -and [DateTime]::UtcNow -lt $deadline) { Start-Sleep -Milliseconds 100 }
    if (!(Test-Path $report) -or (Get-Content $report -Raw) -ne 'none') { throw 'Desktop child has a console or probe failed' }
    Remove-Item $report
    Write-Host 'installed_console=PASS'
    # Exercise the same no-argument launch used by the Start Menu shortcut.
    # Start-Process -Wait waits for the entire descendant tree, including the GUI.
    # Wait only for the short-lived launcher; the player is inspected separately.
    $launcher = Start-Process (Join-Path $dir 'VeloceDesktop.exe') -PassThru
    if (!$launcher.WaitForExit(5000)) { $launcher.Kill(); throw 'Desktop launcher did not exit' }
    if ($launcher.ExitCode -ne 0) { throw 'Installed desktop startup failed' }
    $player = $null
    try {
        $deadline = [DateTime]::UtcNow.AddSeconds(15)
        do {
            $player = Get-Process veloce -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq (Join-Path $dir 'veloce.exe') } | Select-Object -First 1
            if ($player) { $player.Refresh(); if ($player.MainWindowHandle -ne 0) { break } }
            Start-Sleep -Milliseconds 200
        } while ([DateTime]::UtcNow -lt $deadline)
        if (!$player -or $player.MainWindowHandle -eq 0) { throw 'Installed GUI did not open a window' }
        Write-Host 'installed_gui_window=PASS'
    } finally {
        Get-Process veloce -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq (Join-Path $dir 'veloce.exe') } | Stop-Process -Force
    }
    foreach ($tool in @('yt-dlp.exe','qjs.exe')) {
        $toolPath = Join-Path $dir $tool
        for ($i = 0; $i -lt 3; $i++) {
            $watch = [Diagnostics.Stopwatch]::StartNew()
            if ($tool -eq "qjs.exe") { & $toolPath -e "1+1" | Out-Null }
            else { & $toolPath --version | Out-Null }
            if ($LASTEXITCODE -ne 0) { throw "Dependency timing failed: $tool" }
            $watch.Stop()
            Write-Host "installed_dependency_start_ms tool=$tool attempt=$i elapsed=$($watch.ElapsedMilliseconds)"
        }
    }
    Write-Host 'veloce_installer=PASS'
} finally {
    $uninstall = Start-Process (Join-Path $dir 'unins000.exe') -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait -PassThru
    if ($uninstall.ExitCode -ne 0) { throw 'Uninstall smoke failed' }
}
