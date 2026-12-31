[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string] $InstallerPath
)

$ErrorActionPreference = 'Stop'
$uninstallKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\TDLP'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'TDLP.lnk'
if ((Test-Path -LiteralPath $uninstallKey) -or (Test-Path -LiteralPath $shortcut)) {
    throw 'TDLP is already registered for this user. Run this smoke test on a disposable Windows user or runner.'
}

$installer = (Resolve-Path -LiteralPath $InstallerPath).ProviderPath
$scratch = Join-Path ([IO.Path]::GetTempPath()) ('TDLP installer test ' + [guid]::NewGuid())
$installDir = Join-Path $scratch 'app'
$uninstaller = Join-Path $installDir 'uninstall.exe'
# NSIS requires /D= and _?= values with spaces to be unquoted and last.
function Invoke-Setup([string] $Program, [string] $Arguments) {
    $process = Start-Process -FilePath $Program -ArgumentList $Arguments -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "Setup command exited $($process.ExitCode): $Program" }
}

New-Item -ItemType Directory -Path $scratch | Out-Null
try {
    Invoke-Setup $installer "/S /D=$installDir"
    $exe = Join-Path $installDir 'twitch-dlp-ui.exe'
    foreach ($path in @($exe, $uninstaller, (Join-Path $installDir 'LICENSE'), $shortcut, $uninstallKey)) {
        if (-not (Test-Path -LiteralPath $path)) { throw "Missing installed item: $path" }
    }
    if ((Get-ItemProperty -LiteralPath $uninstallKey).InstallLocation -ne $installDir) {
        throw 'Windows uninstall entry does not point to the installed TDLP directory.'
    }
    $helpText = & $exe --help
    if ($LASTEXITCODE -ne 0 -or -not ($helpText -match '^Usage: tdlp')) {
        throw 'The installed executable could not display its usage.'
    }
    Set-Content -LiteralPath (Join-Path $installDir 'unowned.txt') -Value 'Keep this file.'
} finally {
    if (Test-Path -LiteralPath $uninstaller) {
        $copy = Join-Path $scratch 'tdlp-uninstall.exe'
        Copy-Item -LiteralPath $uninstaller -Destination $copy
        Invoke-Setup $copy "/S _?=$installDir"
    }
}

foreach ($path in @((Join-Path $installDir 'twitch-dlp-ui.exe'), $uninstaller, $shortcut, $uninstallKey)) {
    if (Test-Path -LiteralPath $path) { throw "Uninstall left a TDLP-owned item: $path" }
}
if ((Get-Content -LiteralPath (Join-Path $installDir 'unowned.txt') -Raw).Trim() -ne 'Keep this file.') {
    throw 'The uninstaller modified a file it does not own.'
}
Remove-Item -LiteralPath $scratch -Recurse
'Installer smoke passed: executable starts; uninstall removes only TDLP-owned files and registration.'
