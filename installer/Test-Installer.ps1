[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$SetupExecutable,
    [Parameter(Mandatory)][string]$AppExecutable
)

$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Installer smoke tests require a disposable GitHub-hosted Windows runner.'
}
$principal = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Installer smoke tests must run elevated.'
}

$setup = (Resolve-Path -LiteralPath $SetupExecutable).ProviderPath
$source = (Resolve-Path -LiteralPath $AppExecutable).ProviderPath
$distHash = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash
$testDir = Join-Path $env:RUNNER_TEMP ('ai-tool-setup-' + [guid]::NewGuid().ToString('N'))
$installDir = Join-Path $testDir 'Custom AI Tool'
$installedApp = Join-Path $installDir 'AI Tool.exe'
$uninstaller = Join-Path $installDir 'Uninstall AI Tool.exe'
$decoy = Join-Path $testDir 'Ignored upgrade destination'
$payload = Join-Path $installDir 'resources\memory-runtime'
$bgeLicenseBytes = 1141
$payloadHashes = @{
    'onnxruntime.dll' = 'aa7737cc5c987286f09f6f12304fa786ea697b11b4ca7ab59a027ff4ce343a9c'
    'onnxruntime_providers_shared.dll' = '029af27204cff24103c5837a0eb507e4a31ef269116f400c6b25c5457ddc9a32'
    'bge-small-zh-v1.5-int8\model_int8.onnx' = 'b9837c19ce154ff0726d398ee77abbc03a7faf0476c6f93016c84e531be7ebb5'
    'licenses\ONNX-Runtime-LICENSE.txt' = 'c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674'
    'licenses\ONNX-Runtime-ThirdPartyNotices.txt' = 'c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622'
    'licenses\bge-small-zh-v1.5-LICENSE.txt' = '2912a3ad0f29315f966ad2e653a47486b67f7763fa0345a3c8edc64b9b562ff1'
}
$payloadFiles = @(
    'onnxruntime.dll'
    'onnxruntime_providers_shared.dll'
    'bge-small-zh-v1.5-int8\config.json'
    'bge-small-zh-v1.5-int8\model_int8.onnx'
    'bge-small-zh-v1.5-int8\special_tokens_map.json'
    'bge-small-zh-v1.5-int8\tokenizer.json'
    'bge-small-zh-v1.5-int8\tokenizer_config.json'
    'licenses\ONNX-Runtime-LICENSE.txt'
    'licenses\ONNX-Runtime-ThirdPartyNotices.txt'
    'licenses\bge-small-zh-v1.5-LICENSE.txt'
    'NOTICE.txt'
)
$startMenu = [Environment]::GetFolderPath([Environment+SpecialFolder]::CommonPrograms)
$shortcut = Join-Path $startMenu 'AI Tool.lnk'
$regPath = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\AI Tool'
$machineRegistry = [Microsoft.Win32.RegistryKey]::OpenBaseKey(
    [Microsoft.Win32.RegistryHive]::LocalMachine, [Microsoft.Win32.RegistryView]::Registry64)

function Invoke-Setup([string]$Arguments) {
    (Start-Process -FilePath $setup -ArgumentList $Arguments -WindowStyle Hidden -Wait -PassThru).ExitCode
}

function Get-InstallLocation {
    $key = $machineRegistry.OpenSubKey($regPath)
    if ($key) {
        try { $key.GetValue('InstallLocation') } finally { $key.Dispose() }
    }
}

function Assert-InstalledPayload([string]$Root) {
    if (!(Test-Path -LiteralPath $Root -PathType Container)) { throw 'Memory runtime payload directory is missing.' }
    $Root = (Resolve-Path -LiteralPath $Root).ProviderPath.TrimEnd('\')
    $installed = @(Get-ChildItem -LiteralPath $Root -Recurse -File | ForEach-Object {
        $_.FullName.Substring($Root.Length).TrimStart('\')
    } | Sort-Object)
    $expected = @($payloadFiles | Sort-Object)
    if ($installed.Count -ne 11 -or ($installed -join '|') -cne ($expected -join '|')) {
        throw "Installed memory runtime payload does not contain exactly the 11 expected files: $($installed -join ', ')"
    }
    foreach ($relative in $payloadHashes.Keys) {
        $actual = (Get-FileHash -LiteralPath (Join-Path $Root $relative) -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $payloadHashes[$relative]) {
            throw "Installed memory runtime file does not match its pinned SHA-256: $relative"
        }
    }
    if ((Get-Item -LiteralPath (Join-Path $Root 'licenses\bge-small-zh-v1.5-LICENSE.txt')).Length -ne $bgeLicenseBytes) {
        throw 'Installed bge-small-zh-v1.5 license has the wrong byte count.'
    }
    $notice = Get-Content -Raw -LiteralPath (Join-Path $Root 'NOTICE.txt') -Encoding UTF8
    if ($notice.IndexOf('onnxruntime', [StringComparison]::Ordinal) -lt 0 -or
        $notice.IndexOf('bge-small-zh-v1.5', [StringComparison]::Ordinal) -lt 0) {
        throw 'Installed NOTICE.txt is missing required attribution text.'
    }
}

if ((Get-InstallLocation) -or (Test-Path -LiteralPath $shortcut)) {
    throw 'The runner already contains an AI Tool installation.'
}

$userData = Join-Path $env:APPDATA 'AI Tool'
$sentinel = Join-Path $userData ([guid]::NewGuid().ToString('N') + '.txt')
try {
    if ((Invoke-Setup '/S /UPDATE') -eq 0) { throw 'Update unexpectedly accepted a missing installation.' }

    if ((Invoke-Setup "/S /D=$installDir") -ne 0) { throw 'Fresh installation failed.' }
    if ((Get-InstallLocation) -ne $installDir) { throw 'Wrong 64-bit InstallLocation.' }
    if ((Get-FileHash -LiteralPath $installedApp -Algorithm SHA256).Hash -ne $distHash) {
        throw 'Installed application bytes differ from the release build.'
    }
    if (!(Test-Path -LiteralPath $shortcut -PathType Leaf)) { throw 'Start menu shortcut is missing.' }
    Assert-InstalledPayload $payload

    Set-Content -LiteralPath $installedApp -Value 'Older application bytes' -NoNewline -Encoding ascii
    $oldHash = (Get-FileHash -LiteralPath $installedApp -Algorithm SHA256).Hash
    $locked = [IO.File]::Open($installedApp, 'Open', 'Read', 'Read')
    try {
        if ((Invoke-Setup '/S /UPDATE') -eq 0) { throw 'Update unexpectedly accepted a locked executable.' }
        if ((Get-FileHash -LiteralPath $installedApp -Algorithm SHA256).Hash -ne $oldHash) {
            throw 'Failed update altered the installed executable.'
        }
    }
    finally { $locked.Dispose() }

    $lockedPayload = [IO.File]::Open((Join-Path $payload 'onnxruntime.dll'), 'Open', 'Read', 'Read')
    try {
        $code = Invoke-Setup '/S /UPDATE'
        if ($code -eq 0) { throw 'Update unexpectedly accepted a locked memory runtime file.' }
        if ((Get-FileHash -LiteralPath $installedApp -Algorithm SHA256).Hash -ne $oldHash) {
            throw 'Failed update altered the installed executable when the payload was locked.'
        }
        Assert-InstalledPayload $payload
    }
    finally { $lockedPayload.Dispose() }

    if ((Invoke-Setup "/S /UPDATE /D=$decoy") -ne 0) { throw 'Silent update failed.' }
    if ((Get-InstallLocation) -ne $installDir -or (Test-Path -LiteralPath $decoy)) {
        throw 'Silent update failed to reuse the registered directory.'
    }
    if ((Get-FileHash -LiteralPath $installedApp -Algorithm SHA256).Hash -ne $distHash) {
        throw 'Silent update did not replace the old executable.'
    }
    Assert-InstalledPayload $payload

    New-Item -ItemType Directory -Force -Path $userData | Out-Null
    Set-Content -LiteralPath $sentinel -Value 'Preserve user data' -NoNewline -Encoding ascii
    $userFile = Join-Path $installDir 'Keep this.txt'
    Set-Content -LiteralPath $userFile -Value 'Preserve other files' -NoNewline -Encoding ascii
    $exitCode = (Start-Process -FilePath $uninstaller -ArgumentList '/S' -WindowStyle Hidden -Wait -PassThru).ExitCode
    if ($exitCode -ne 0 -or (Get-InstallLocation) -or (Test-Path -LiteralPath $shortcut) -or
        (Test-Path -LiteralPath $installedApp) -or (Test-Path -LiteralPath $uninstaller) -or
        (Test-Path -LiteralPath $payload) -or (Test-Path -LiteralPath (Join-Path $installDir 'resources'))) {
        throw 'Uninstall did not remove its registration, shortcut, executables and memory runtime payload.'
    }
    if (!(Test-Path -LiteralPath $sentinel -PathType Leaf) -or !(Test-Path -LiteralPath $userFile -PathType Leaf)) {
        throw 'Uninstall removed user data or unrelated files.'
    }
    Write-Host 'Installer smoke tests passed.'
}
finally {
    $machineRegistry.Dispose()
    if (Test-Path -LiteralPath $sentinel -PathType Leaf) { Remove-Item -LiteralPath $sentinel -Force }
    if (Test-Path -LiteralPath $testDir -PathType Container) {
        $resolvedTestDir = (Resolve-Path -LiteralPath $testDir).ProviderPath
        if ($resolvedTestDir -eq $testDir -and (Split-Path -Parent $resolvedTestDir) -eq $env:RUNNER_TEMP) {
            Remove-Item -LiteralPath $resolvedTestDir -Recurse -Force
        }
    }
}
