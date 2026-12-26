$ErrorActionPreference = 'Stop'
$makensis = (Get-Command makensis.exe -ErrorAction SilentlyContinue).Source
if (!$makensis) {
    $makensis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe"
    if (!(Test-Path -LiteralPath $makensis)) { throw 'Install NSIS 3 or add makensis.exe to PATH.' }
}

$rustflags = $env:RUSTFLAGS
Push-Location "$PSScriptRoot\.."
try {
    # Keep the installed app independent of a system-wide Visual C++ runtime.
    $env:RUSTFLAGS = "$rustflags -C target-feature=+crt-static"
    cargo build --locked --release -p insights-cli --target-dir target
    if ($LASTEXITCODE) { throw 'Desktop build failed.' }
    $version = & .\target\release\insights.exe --version
    if ($LASTEXITCODE -or $version -notmatch '^insights (\S+)$') { throw 'Cannot determine Insights version.' }
    & $makensis /V2 "/DVERSION=$($Matches[1])" scripts\windows.nsi
    if ($LASTEXITCODE) { throw 'Installer build failed.' }
    Write-Host "Built $PWD\target\release\setup.exe"
} finally {
    $env:RUSTFLAGS = $rustflags
    Pop-Location
}
