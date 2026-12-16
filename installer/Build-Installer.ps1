[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$AppExecutable,
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$')][string]$Version,
    [string]$OutputDirectory,
    [string]$NsisArchive
)

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$binary = (Resolve-Path -LiteralPath $AppExecutable).ProviderPath
$versionParts = ($Version -split '-', 2)[0].Split('.')
foreach ($part in $versionParts) {
    if ([uint32]$part -gt [uint16]::MaxValue) {
        throw "Version component exceeds the Windows version resource limit: $part"
    }
}
$windowsVersion = ($versionParts -join '.') + '.0'

if (!$OutputDirectory) { $OutputDirectory = Join-Path $repo 'target\distribution' }
New-Item -ItemType Directory -Force -Path $OutputDirectory | Out-Null
$output = (Resolve-Path -LiteralPath $OutputDirectory).ProviderPath
$assetName = 'AI-Tool-Setup-x64.exe'
$asset = Join-Path $output $assetName

# Keep the official portable compiler reproducible and verify it before extraction.
$tools = Join-Path $repo 'target\installer-tools'
New-Item -ItemType Directory -Force -Path $tools | Out-Null
$tools = (Resolve-Path -LiteralPath $tools).ProviderPath
if (!$NsisArchive) { $NsisArchive = Join-Path $tools 'nsis-3.12.zip' }
$compilerWork = Join-Path $tools ([guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $compilerWork | Out-Null
try {
    if (!(Test-Path -LiteralPath $NsisArchive -PathType Leaf)) {
        $NsisArchive = Join-Path $compilerWork 'nsis-3.12.zip'
        $nsisUrl = 'https://downloads.sourceforge.net/project/nsis/NSIS%203/3.12/nsis-3.12.zip'
        # SourceForge serves an HTML download page to PowerShell's default user agent.
        & curl.exe --fail --location --silent --show-error --retry 3 --retry-delay 2 --max-time 300 --output $NsisArchive $nsisUrl
        if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $NsisArchive -PathType Leaf)) {
            throw "Could not download the NSIS 3.12 archive. curl exit code: $LASTEXITCODE"
        }
    }
    $nsisSha256 = '56581f90db321581c5381193d796fffcf2d24b2f8fed2160a6c6a3baa67f2c4f'
    if ((Get-FileHash -LiteralPath $NsisArchive -Algorithm SHA256).Hash -ne $nsisSha256) {
        throw 'The NSIS 3.12 archive did not match its pinned SHA-256.'
    }

    Expand-Archive -LiteralPath $NsisArchive -DestinationPath $compilerWork
    $compiler = Join-Path $compilerWork 'nsis-3.12\Bin\makensis.exe'
    $builtAsset = Join-Path $compilerWork $assetName
    $icon = Join-Path $repo 'assets\app.ico'
    $source = Join-Path $PSScriptRoot 'AI-Tool.nsi'
    & $compiler /V3 /WX /INPUTCHARSET UTF8 "/DAPP_BINARY=$binary" "/DAPP_ICON=$icon" "/DSETUP_EXE=$builtAsset" `
        "/DVERSION=$Version" "/DWINDOWS_VERSION=$windowsVersion" $source
    if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $builtAsset -PathType Leaf)) {
        throw "NSIS did not produce the setup executable. Exit code: $LASTEXITCODE"
    }

    Copy-Item -LiteralPath $builtAsset -Destination $asset -Force
    $hash = (Get-FileHash -LiteralPath $asset -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -LiteralPath "$asset.sha256" -Value "$hash  $assetName" -Encoding ascii
    Write-Host "$Version Windows x64 setup: $asset"
    Write-Host "SHA-256: $hash"
}
finally {
    $resolvedWork = (Resolve-Path -LiteralPath $compilerWork).ProviderPath
    if ($resolvedWork -eq $compilerWork -and (Split-Path -Parent $resolvedWork) -eq $tools) {
        Remove-Item -LiteralPath $resolvedWork -Recurse -Force
    }
}
