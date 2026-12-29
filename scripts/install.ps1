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
if (!$Version -or $Version -eq 'latest') {
    $response = (Invoke-WebRequest -UseBasicParsing -Method Head -Uri "$releases/latest").BaseResponse
    $uri = if ($response.ResponseUri) { $response.ResponseUri } else { $response.RequestMessage.RequestUri }
    $Version = $uri.Segments[-1]
}
if ($Version -cnotmatch '^v?([0-9]+\.[0-9]+\.[0-9]+)$') {
    throw 'Expected a release version such as v0.3.0.'
}
$url = "$releases/download/v$($Matches[1])"
$asset = 'propolis-windows-x86_64.exe'
if (!$InstallDir) { $InstallDir = Join-Path $HOME '.local\bin' }
$directory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($InstallDir)
[void] [IO.Directory]::CreateDirectory($directory)
$exe = Join-Path $directory 'propolis.exe'
$staged = Join-Path $directory ('.propolis-' + [guid]::NewGuid() + '.tmp')

# PowerShell 5.1 launched from a different shell may lack Get-FileHash.
function Get-PropolisDigest([string] $Path) {
    $stream = [IO.File]::OpenRead($Path)
    $sha = [Security.Cryptography.SHA256]::Create()
    try { [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '') }
    finally { $stream.Dispose(); $sha.Dispose() }
}

try {
    Invoke-WebRequest -UseBasicParsing -Uri "$url/SHA256SUMS" -OutFile $staged
    $pattern = '^([0-9a-fA-F]{64})  ' + [regex]::Escape($asset) + '$'
    $hashes = @(foreach ($line in [IO.File]::ReadLines($staged)) {
        if ($line -cmatch $pattern) { $Matches[1] }
    })
    if ($hashes.Count -ne 1) { throw "Expected one SHA256SUMS entry for $asset." }
    $expected = $hashes[0]
    if ([IO.File]::Exists($exe) -and (Get-PropolisDigest $exe) -eq $expected) {
        return $exe
    }
    Invoke-WebRequest -UseBasicParsing -Uri "$url/$asset" -OutFile $staged
    if ((Get-PropolisDigest $staged) -ne $expected) {
        throw "SHA-256 mismatch for $asset. Installation cancelled."
    }
    if ([IO.File]::Exists($exe)) {
        # Running services retain their old executable until they exit. Reuse
        # one backup name so repeated updates don't accumulate old versions.
        $backup = Join-Path $directory '.propolis.exe.previous'
        [IO.File]::Replace($staged, $exe, $backup)
        Remove-Item -LiteralPath $backup -ErrorAction SilentlyContinue
    } else {
        [IO.File]::Move($staged, $exe)
    }
    $exe
} finally {
    [IO.File]::Delete($staged)
}
