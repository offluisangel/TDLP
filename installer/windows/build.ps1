[CmdletBinding()]
param(
    [Parameter()]
    [ValidatePattern('^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.-]+)?$')]
    [string] $Version,

    [Parameter()]
    [string] $MakeNSISPath,

    [Parameter()]
    [string] $InputPath,

    [Parameter()]
    [string] $OutputPath
)

$ErrorActionPreference = 'Stop'
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if (-not $InputPath) {
    $InputPath = Join-Path $repoRoot 'target\x86_64-pc-windows-msvc\release\twitch-dlp-ui.exe'
}
$scriptPath = Join-Path $PSScriptRoot 'tdlp.nsi'

if (-not $Version) {
    $manifest = Get-Content -LiteralPath (Join-Path $repoRoot 'Cargo.toml') -Raw
    $match = [regex]::Match($manifest, '(?m)^version\s*=\s*"([^"]+)"\s*$')
    if (-not $match.Success) { throw 'Could not resolve the application version from Cargo.toml.' }
    $Version = $match.Groups[1].Value
}
if ($Version -notmatch '^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.-]+)?$') {
    throw "Invalid application version: $Version"
}

if (-not $MakeNSISPath) {
    $compiler = Get-Command 'makensis.exe' -ErrorAction SilentlyContinue
    if (-not $compiler) { $compiler = Get-Command 'makensis' -ErrorAction SilentlyContinue }
    if (-not $compiler) { throw 'MakeNSIS was not found on PATH; pass -MakeNSISPath.' }
    $MakeNSISPath = $compiler.Source
}
if (-not (Test-Path -LiteralPath $MakeNSISPath -PathType Leaf)) {
    throw "MakeNSIS executable was not found: $MakeNSISPath"
}
if (-not (Test-Path -LiteralPath $InputPath -PathType Leaf)) {
    throw "Native x64 release executable was not found: $InputPath"
}
$targetExe = (Resolve-Path -LiteralPath $InputPath).ProviderPath
$MakeNSISPath = (Resolve-Path -LiteralPath $MakeNSISPath).ProviderPath
if (-not (Test-Path -LiteralPath $scriptPath -PathType Leaf)) {
    throw "NSIS script was not found: $scriptPath"
}

if (-not $OutputPath) {
    $OutputPath = Join-Path $repoRoot "target\tdlp-$Version-windows-x64-setup.exe"
}
$outputFullPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputPath)
if ([IO.Path]::GetExtension($outputFullPath) -ne '.exe' -or $outputFullPath -in @($targetExe, $MakeNSISPath)) {
    throw 'Specify a separate .exe path for the installer output.'
}
$outputDirectory = Split-Path -Parent $outputFullPath
if (-not (Test-Path -LiteralPath $outputDirectory -PathType Container)) {
    New-Item -ItemType Directory -Path $outputDirectory -Force | Out-Null
}

$defines = @(
    "-DTDLP_EXE=$targetExe",
    "-DTDLP_SETUP=$outputFullPath",
    "-DTDLP_VERSION=$Version"
)
& $MakeNSISPath -WX @defines $scriptPath
if ($LASTEXITCODE -ne 0) {
    throw "MakeNSIS failed with exit code $LASTEXITCODE."
}
if (-not (Test-Path -LiteralPath $outputFullPath -PathType Leaf)) {
    throw "MakeNSIS succeeded but did not create the expected installer: $outputFullPath"
}
Write-Output $outputFullPath
