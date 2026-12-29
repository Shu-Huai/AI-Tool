[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$AppExecutable,
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$')][string]$Version,
    [string]$OutputDirectory,
    [string]$NsisArchive,
    [string]$MemoryRuntimeDirectory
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

if (!$MemoryRuntimeDirectory) { $MemoryRuntimeDirectory = Join-Path $repo 'resources\memory-runtime' }
if (!(Test-Path -LiteralPath $MemoryRuntimeDirectory -PathType Container)) {
    throw "Semantic memory runtime directory is missing: $MemoryRuntimeDirectory. Run installer\Fetch-MemoryRuntime.ps1 first."
}
$memoryRuntime = (Resolve-Path -LiteralPath $MemoryRuntimeDirectory).ProviderPath.TrimEnd('\')

# Refuse to package an incomplete or altered semantic memory runtime payload.
$requiredPayload = @(
    'onnxruntime.dll'
    'onnxruntime_providers_shared.dll'
    'bge-small-zh-v1.5-int8\model_int8.onnx'
    'bge-small-zh-v1.5-int8\tokenizer.json'
    'bge-small-zh-v1.5-int8\config.json'
    'bge-small-zh-v1.5-int8\special_tokens_map.json'
    'bge-small-zh-v1.5-int8\tokenizer_config.json'
    'licenses\ONNX-Runtime-LICENSE.txt'
    'licenses\ONNX-Runtime-ThirdPartyNotices.txt'
    'licenses\bge-small-zh-v1.5-LICENSE.txt'
    'NOTICE.txt'
)
foreach ($relative in $requiredPayload) {
    $payloadFile = Join-Path $memoryRuntime $relative
    if (!(Test-Path -LiteralPath $payloadFile -PathType Leaf) -or (Get-Item -LiteralPath $payloadFile).Length -le 0) {
        throw "Memory runtime payload is incomplete: $relative"
    }
}
$licensePins = @{
    'licenses\ONNX-Runtime-LICENSE.txt' = 'c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674'
    'licenses\ONNX-Runtime-ThirdPartyNotices.txt' = 'c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622'
    'licenses\bge-small-zh-v1.5-LICENSE.txt' = '2912a3ad0f29315f966ad2e653a47486b67f7763fa0345a3c8edc64b9b562ff1'
}
$runtimePins = @{
    'onnxruntime.dll' = 'aa7737cc5c987286f09f6f12304fa786ea697b11b4ca7ab59a027ff4ce343a9c'
    'onnxruntime_providers_shared.dll' = '029af27204cff24103c5837a0eb507e4a31ef269116f400c6b25c5457ddc9a32'
    'bge-small-zh-v1.5-int8\model_int8.onnx' = 'b9837c19ce154ff0726d398ee77abbc03a7faf0476c6f93016c84e531be7ebb5'
    'bge-small-zh-v1.5-int8\tokenizer.json' = '48cea5d44424912a6fd1ea647bf4fe50b55ab8b1e5879c3275f80e339e8fae26'
    'bge-small-zh-v1.5-int8\config.json' = 'd4193ead3a810fd694fa8a31d7fc72fbaebc0668b603e398734bf2f6538ff42f'
    'bge-small-zh-v1.5-int8\special_tokens_map.json' = 'b6d346be366a7d1d48332dbc9fdf3bf8960b5d879522b7799ddba59e76237ee3'
    'bge-small-zh-v1.5-int8\tokenizer_config.json' = 'e6f3b96db926a37d4039995fbf5ad17de158dfb8f6343d607e4dbaad18d75f5a'
}
foreach ($pins in @($licensePins, $runtimePins)) {
    foreach ($relative in $pins.Keys) {
        $actual = (Get-FileHash -LiteralPath (Join-Path $memoryRuntime $relative) -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $pins[$relative]) {
            throw "Memory runtime file does not match its pinned SHA-256: $relative"
        }
    }
}
$notice = Get-Content -Raw -LiteralPath (Join-Path $memoryRuntime 'NOTICE.txt') -Encoding UTF8
foreach ($token in @('onnxruntime', '1.31.0', 'bge-small-zh-v1.5', 'licenses/ONNX-Runtime-ThirdPartyNotices.txt')) {
    if ($notice.IndexOf($token, [StringComparison]::Ordinal) -lt 0) {
        throw 'NOTICE.txt is missing required attribution text.'
    }
}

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
        "/DVERSION=$Version" "/DWINDOWS_VERSION=$windowsVersion" "/DMEMORY_RUNTIME_DIR=$memoryRuntime" $source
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
