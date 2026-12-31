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
$otherDir = Join-Path $scratch 'alternate destination'
$staleDir = Join-Path $scratch 'stale copy'
$uninstaller = Join-Path $installDir 'uninstall.exe'
# NSIS requires /D= and _?= values with spaces to be unquoted and last.
function Invoke-Setup([string] $Program, [string] $Arguments) {
    $process = Start-Process -FilePath $Program -ArgumentList $Arguments -Wait -PassThru
    if ($process.ExitCode -ne 0) { throw "Setup command exited $($process.ExitCode): $Program" }
}

function Assert-Registration([string] $Directory) {
    if ((Get-ItemProperty -LiteralPath $uninstallKey).InstallLocation -ne $Directory) {
        throw 'Windows uninstall entry does not point to the registered TDLP directory.'
    }
    if (-not (Test-Path -LiteralPath $shortcut)) { throw 'TDLP shortcut is missing.' }
    $shell = New-Object -ComObject WScript.Shell
    if ($shell.CreateShortcut($shortcut).TargetPath -ne (Join-Path $Directory 'twitch-dlp-ui.exe')) {
        throw 'TDLP shortcut does not point to the registered executable.'
    }
}

New-Item -ItemType Directory -Path $scratch | Out-Null
try {
    Invoke-Setup $installer "/S /D=$installDir"
    $exe = Join-Path $installDir 'twitch-dlp-ui.exe'
    foreach ($path in @($exe, $uninstaller, (Join-Path $installDir 'LICENSE'), $shortcut, $uninstallKey)) {
        if (-not (Test-Path -LiteralPath $path)) { throw "Missing installed item: $path" }
    }
    Assert-Registration $installDir

    Invoke-Setup $installer "/S /D=$otherDir"
    if (Test-Path -LiteralPath $otherDir) { throw 'Updating TDLP created a second install directory.' }
    Assert-Registration $installDir

    New-Item -ItemType Directory -Path $staleDir | Out-Null
    $staleUninstaller = Join-Path $staleDir 'uninstall.exe'
    Copy-Item -LiteralPath $uninstaller -Destination $staleUninstaller
    Invoke-Setup $staleUninstaller "/S _?=$staleDir"
    Assert-Registration $installDir
    $helpText = & $exe --help
    if ($LASTEXITCODE -ne 0 -or -not ($helpText -match '^Usage: tdlp')) {
        throw 'The installed executable could not display its usage.'
    }
    Set-Content -LiteralPath (Join-Path $installDir 'unowned.txt') -Value 'Keep this file.'
} finally {
    foreach ($directory in @($otherDir, $installDir)) {
        $ownedUninstaller = Join-Path $directory 'uninstall.exe'
        if (Test-Path -LiteralPath $ownedUninstaller) {
            $copy = Join-Path $scratch 'tdlp-uninstall.exe'
            Copy-Item -LiteralPath $ownedUninstaller -Destination $copy -Force
            Invoke-Setup $copy "/S _?=$directory"
        }
    }
}

foreach ($path in @((Join-Path $installDir 'twitch-dlp-ui.exe'), $uninstaller, $shortcut, $uninstallKey)) {
    if (Test-Path -LiteralPath $path) { throw "Uninstall left a TDLP-owned item: $path" }
}
if ((Get-Content -LiteralPath (Join-Path $installDir 'unowned.txt') -Raw).Trim() -ne 'Keep this file.') {
    throw 'The uninstaller modified a file it does not own.'
}
Remove-Item -LiteralPath $scratch -Recurse
'Installer smoke passed: install, in-place update, stale-uninstaller protection, executable startup, and uninstall.'
