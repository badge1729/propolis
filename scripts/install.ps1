# Windows x64, PowerShell 5.1+. Only the absolute executable path goes to stdout.
param(
    [string] $Version = $env:PROPOLIS_VERSION,
    [string] $InstallDir = $env:PROPOLIS_INSTALL_DIR
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
if (($env:PROCESSOR_ARCHITEW6432, $env:PROCESSOR_ARCHITECTURE) -notcontains 'AMD64') {
    throw 'The Propolis Windows release requires x64.'
}

$releases = 'https://github.com/badge1729/propolis/releases'
$latest = !$Version -or $Version -eq 'latest'
if ($latest) {
    $response = (Invoke-WebRequest -UseBasicParsing -Method Head -Uri "$releases/latest" -TimeoutSec 180).BaseResponse
    $uri = if ($response.ResponseUri) { $response.ResponseUri } else { $response.RequestMessage.RequestUri }
    $Version = $uri.Segments[-1]
}
if ($Version -cnotmatch '^v?([0-9]+\.[0-9]+\.[0-9]+)$') {
    throw 'Expected a release version such as v0.5.0.'
}
if ($env:PROPOLIS_RESOLVE_ONLY -eq '1') { return $Matches[1] }
$releaseVersion = $Matches[1]
$url = "$releases/download/v$releaseVersion"
$asset = 'propolis-windows-x86_64.exe'
if (!$InstallDir) { $InstallDir = Join-Path $HOME '.local\bin' }
$directory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($InstallDir)
[void] [IO.Directory]::CreateDirectory($directory)
$exe = Join-Path $directory 'propolis.exe'
$staged = Join-Path $directory ('.propolis-' + [guid]::NewGuid() + '.exe')

# PowerShell 5.1 launched from a different shell may lack Get-FileHash.
function Get-PropolisDigest([string] $Path) {
    $stream = [IO.File]::OpenRead($Path)
    $sha = [Security.Cryptography.SHA256]::Create()
    try { [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '') }
    finally { $stream.Dispose(); $sha.Dispose() }
}

try {
    Invoke-WebRequest -UseBasicParsing -Uri "$url/SHA256SUMS" -OutFile $staged -TimeoutSec 180
    $pattern = '^([0-9a-fA-F]{64})  ' + [regex]::Escape($asset) + '$'
    $hashes = @(foreach ($line in [IO.File]::ReadLines($staged)) {
        if ($line -cmatch $pattern) { $Matches[1] }
    })
    if ($hashes.Count -ne 1) { throw "Expected one SHA256SUMS entry for $asset." }
    $expected = $hashes[0]
    if ([IO.File]::Exists($exe)) {
        if (([IO.File]::GetAttributes($exe) -band [IO.FileAttributes]::ReparsePoint) -or (Get-PropolisDigest $exe) -ne $expected) {
            throw "A different executable exists at $exe. For v0.5.0 or newer, run propolis update. For older versions use -InstallDir with an empty directory."
        }
    } else {
        Invoke-WebRequest -UseBasicParsing -Uri "$url/$asset" -OutFile $staged -TimeoutSec 180
        if ((Get-PropolisDigest $staged) -ne $expected) {
            throw "SHA-256 mismatch for $asset. Installation cancelled."
        }
        if ((& $staged --version) -cne "propolis $releaseVersion" -or $LASTEXITCODE -ne 0) {
            throw "Expected Propolis $releaseVersion. Installation cancelled."
        }
        # Move refuses to replace a file created by a concurrent installer.
        [IO.File]::Move($staged, $exe)
    }
    if ($releaseVersion -notin '0.5.0', '0.5.1') {
        $channel = if ($latest) { 'latest' } else { $releaseVersion }
        & $exe install-channel $channel | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'Could not configure Propolis. Close active sessions and retry.' }
    }
    $exe
} finally {
    [IO.File]::Delete($staged)
}
