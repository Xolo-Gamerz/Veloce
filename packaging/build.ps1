$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force packaging/payload | Out-Null
Copy-Item veloce.exe packaging/payload/veloce.exe
$version = '0.1.0'
if ($env:GITHUB_REF_NAME -match '^v(\d+\.\d+\.\d+)$') { $version = $Matches[1] }
$exeVersion = & ./veloce.exe --version
if ($LASTEXITCODE -ne 0 -or "$exeVersion" -ne "veloce $version") { throw "Version mismatch: $exeVersion != $version" }
$iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
if (!(Test-Path $iscc)) {
    choco install innosetup --yes --no-progress
    if ($LASTEXITCODE -ne 0) { throw 'Inno Setup installation failed' }
}
if (!(Test-Path $iscc)) { throw 'ISCC unavailable' }
& $iscc "/DAppVersion=$version" packaging/veloce.iss
if ($LASTEXITCODE -ne 0) { throw 'Installer build failed' }
$setup = Resolve-Path packaging/dist/VeloceSetup.exe
$dir = Join-Path $env:RUNNER_TEMP 'veloce-install-smoke'
$proc = Start-Process $setup -ArgumentList @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',"/DIR=`"$dir`"") -Wait -PassThru
if ($proc.ExitCode -ne 0) { throw "Installer failed: $($proc.ExitCode)" }
try {
    foreach ($name in @('veloce.exe','yt-dlp.exe','qjs.exe','unins000.exe')) {
        if (!(Test-Path (Join-Path $dir $name))) { throw "Missing $name" }
    }
    & (Join-Path $dir 'veloce.exe') --version
    if ($LASTEXITCODE -ne 0) { throw 'Installed player failed' }
    & (Join-Path $dir 'yt-dlp.exe') --version
    if ($LASTEXITCODE -ne 0) { throw 'Installed resolver failed' }
    & (Join-Path $dir 'qjs.exe') -e 'console.log("quickjs=PASS")'
    if ($LASTEXITCODE -ne 0) { throw 'Installed JS runtime failed' }
    Write-Host 'veloce_installer=PASS'
} finally {
    $uninstall = Start-Process (Join-Path $dir 'unins000.exe') -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART' -Wait -PassThru
    if ($uninstall.ExitCode -ne 0) { throw 'Uninstall smoke failed' }
}
