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

    if ((Invoke-Setup "/S /UPDATE /D=$decoy") -ne 0) { throw 'Silent update failed.' }
    if ((Get-InstallLocation) -ne $installDir -or (Test-Path -LiteralPath $decoy)) {
        throw 'Silent update failed to reuse the registered directory.'
    }
    if ((Get-FileHash -LiteralPath $installedApp -Algorithm SHA256).Hash -ne $distHash) {
        throw 'Silent update did not replace the old executable.'
    }

    New-Item -ItemType Directory -Force -Path $userData | Out-Null
    Set-Content -LiteralPath $sentinel -Value 'Preserve user data' -NoNewline -Encoding ascii
    $userFile = Join-Path $installDir 'Keep this.txt'
    Set-Content -LiteralPath $userFile -Value 'Preserve other files' -NoNewline -Encoding ascii
    $exitCode = (Start-Process -FilePath $uninstaller -ArgumentList '/S' -WindowStyle Hidden -Wait -PassThru).ExitCode
    if ($exitCode -ne 0 -or (Get-InstallLocation) -or (Test-Path -LiteralPath $shortcut) -or
        (Test-Path -LiteralPath $installedApp) -or (Test-Path -LiteralPath $uninstaller)) {
        throw 'Uninstall did not remove its registration, shortcut and executables.'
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
