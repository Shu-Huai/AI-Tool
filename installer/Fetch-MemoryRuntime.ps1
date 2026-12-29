[CmdletBinding()]
param([string]$Destination)

# Fetches the pinned offline semantic-search runtime payload for AI Tool.
#
# Downloads the ONNX Runtime 1.31.0 wheel (only the runtime DLLs and license
# texts are extracted from it) plus the bge-small-zh-v1.5 int8 ONNX model
# files. Every artifact is checked against its pinned byte size and SHA-256
# before it is moved into place. Existing files that already match the pins
# are kept and no download is attempted for them.
#
# Usage: pwsh -NoProfile -File installer/Fetch-MemoryRuntime.ps1 [-Destination <dir>]

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
if (!$Destination) { $Destination = Join-Path $repo 'resources\memory-runtime' }
$Destination = [IO.Path]::GetFullPath($Destination)

$wheel = @{ Size = 14888841; Sha256 = '09d56445c1753e66e0912de69d3f0184016ad9a191dcd6925bf5dd570d2bfbe5'
    Urls = @('https://files.pythonhosted.org/packages/be/ed/b12cea136ccd7b03d924f46b8393faf7ceac21115c0c50e729faa248cf23/onnxruntime-1.31.0-cp312-cp312-win_amd64.whl',
             'https://pypi.tuna.tsinghua.edu.cn/packages/be/ed/b12cea136ccd7b03d924f46b8393faf7ceac21115c0c50e729faa248cf23/onnxruntime-1.31.0-cp312-cp312-win_amd64.whl') }
$direct = @(
    @{ Path = 'bge-small-zh-v1.5-int8/model_int8.onnx'; Size = 23903394; Sha256 = 'b9837c19ce154ff0726d398ee77abbc03a7faf0476c6f93016c84e531be7ebb5'; Urls = @('https://hf-mirror.com/Xenova/bge-small-zh-v1.5/resolve/main/onnx/model_int8.onnx', 'https://huggingface.co/Xenova/bge-small-zh-v1.5/resolve/main/onnx/model_int8.onnx') }
    @{ Path = 'bge-small-zh-v1.5-int8/tokenizer.json'; Size = 439125; Sha256 = '48cea5d44424912a6fd1ea647bf4fe50b55ab8b1e5879c3275f80e339e8fae26'; Urls = @('https://hf-mirror.com/Xenova/bge-small-zh-v1.5/resolve/main/tokenizer.json', 'https://huggingface.co/Xenova/bge-small-zh-v1.5/resolve/main/tokenizer.json') }
    @{ Path = 'bge-small-zh-v1.5-int8/config.json'; Size = 716; Sha256 = 'd4193ead3a810fd694fa8a31d7fc72fbaebc0668b603e398734bf2f6538ff42f'; Urls = @('https://hf-mirror.com/Xenova/bge-small-zh-v1.5/resolve/main/config.json', 'https://huggingface.co/Xenova/bge-small-zh-v1.5/resolve/main/config.json') }
    @{ Path = 'bge-small-zh-v1.5-int8/special_tokens_map.json'; Size = 125; Sha256 = 'b6d346be366a7d1d48332dbc9fdf3bf8960b5d879522b7799ddba59e76237ee3'; Urls = @('https://hf-mirror.com/Xenova/bge-small-zh-v1.5/resolve/main/special_tokens_map.json', 'https://huggingface.co/Xenova/bge-small-zh-v1.5/resolve/main/special_tokens_map.json') }
    @{ Path = 'bge-small-zh-v1.5-int8/tokenizer_config.json'; Size = 367; Sha256 = 'e6f3b96db926a37d4039995fbf5ad17de158dfb8f6343d607e4dbaad18d75f5a'; Urls = @('https://hf-mirror.com/Xenova/bge-small-zh-v1.5/resolve/main/tokenizer_config.json', 'https://huggingface.co/Xenova/bge-small-zh-v1.5/resolve/main/tokenizer_config.json') }
)
$wheelFiles = @(
    @{ Entry = 'onnxruntime/capi/onnxruntime.dll'; Path = 'onnxruntime.dll'; Size = 19288928; Sha256 = 'aa7737cc5c987286f09f6f12304fa786ea697b11b4ca7ab59a027ff4ce343a9c' }
    @{ Entry = 'onnxruntime/capi/onnxruntime_providers_shared.dll'; Path = 'onnxruntime_providers_shared.dll'; Size = 21856; Sha256 = '029af27204cff24103c5837a0eb507e4a31ef269116f400c6b25c5457ddc9a32' }
    @{ Entry = 'onnxruntime/LICENSE'; Path = 'licenses/ONNX-Runtime-LICENSE.txt'; Size = 1094; Sha256 = 'c250d6278f0b47a6439fb7592b08b58a55eb9f535aa49a1db63211c3f982b674' }
    @{ Entry = 'onnxruntime/ThirdPartyNotices.txt'; Path = 'licenses/ONNX-Runtime-ThirdPartyNotices.txt'; Size = 344457; Sha256 = 'c53a76501ef60db6f865f20599f220761201ac4057683acefdab37d861b86622' }
)
$localLicense = @{ Source = (Join-Path $PSScriptRoot 'licenses\bge-small-zh-v1.5-LICENSE.txt'); Path = 'licenses/bge-small-zh-v1.5-LICENSE.txt'; Size = 1141; Sha256 = '2912a3ad0f29315f966ad2e653a47486b67f7763fa0345a3c8edc64b9b562ff1' }

function Test-Pinned([string]$Path, $Spec) {
    if (!(Test-Path -LiteralPath $Path -PathType Leaf)) { return $false }
    if ((Get-Item -LiteralPath $Path).Length -ne $Spec.Size) { return $false }
    $actual = (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
    return ($actual -eq $Spec.Sha256)
}

function Invoke-Download($Spec, [string]$Path, [string]$Label) {
    if (Test-Pinned $Path $Spec) {
        Write-Host "$Label already present"
        return
    }
    $parent = Split-Path -Parent $Path
    if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
    $part = "$Path.part-" + [guid]::NewGuid().ToString('N')
    try {
        foreach ($url in $Spec.Urls) {
            if (Test-Path -LiteralPath $part) { Remove-Item -LiteralPath $part -Force }
            Write-Host "Downloading $Label ..."
            & curl.exe --fail --location --silent --show-error --retry 3 --retry-delay 2 --max-time 600 --output $part $url
            $code = $LASTEXITCODE
            if ($code -eq 0 -and (Test-Pinned $part $Spec)) {
                Move-Item -LiteralPath $part -Destination $Path -Force
                Write-Host "Downloaded and verified $Label"
                return
            }
            if (Test-Path -LiteralPath $part) { Remove-Item -LiteralPath $part -Force }
            if ($code -eq 0) {
                Write-Host "Checksum or size mismatch for $Label from $url"
            } else {
                Write-Host "Download failed for $Label from $url (curl exit code $code)"
            }
        }
        throw "Could not fetch $Label from any source."
    } finally {
        if (Test-Path -LiteralPath $part) { Remove-Item -LiteralPath $part -Force }
    }
}

$notice = @'
AI Tool 本地语义检索运行时 NOTICE
=================================

本目录由 installer/Fetch-MemoryRuntime.ps1 生成，包含 AI Tool 长期记忆语义检索所使用的离线运行时文件、第三方许可证与来源声明。

一、ONNX Runtime 1.31.0
-----------------------
本软件包含 ONNX Runtime 1.31.0（Windows x64 运行时 DLL），提取自 PyPI 分发的官方 Python wheel（onnxruntime-1.31.0-cp312-cp312-win_amd64.whl），仅使用其中的运行时 DLL 与许可证文本。
来源：
- https://github.com/microsoft/onnxruntime
- https://pypi.org/project/onnxruntime/1.31.0/
许可证与第三方声明：
- licenses/ONNX-Runtime-LICENSE.txt
- licenses/ONNX-Runtime-ThirdPartyNotices.txt

二、bge-small-zh-v1.5（int8 量化 ONNX 模型）
-------------------------------------------
文本嵌入模型 bge-small-zh-v1.5（Xenova 转换的 int8 量化 ONNX 格式）来源于以下 Hugging Face 仓库：
- https://huggingface.co/BAAI/bge-small-zh-v1.5
- https://huggingface.co/Xenova/bge-small-zh-v1.5
模型许可证（MIT）：
- licenses/bge-small-zh-v1.5-LICENSE.txt

三、运行时文件 SHA-256 校验值
-----------------------------
b9837c19ce154ff0726d398ee77abbc03a7faf0476c6f93016c84e531be7ebb5  bge-small-zh-v1.5-int8/model_int8.onnx
48cea5d44424912a6fd1ea647bf4fe50b55ab8b1e5879c3275f80e339e8fae26  bge-small-zh-v1.5-int8/tokenizer.json
d4193ead3a810fd694fa8a31d7fc72fbaebc0668b603e398734bf2f6538ff42f  bge-small-zh-v1.5-int8/config.json
b6d346be366a7d1d48332dbc9fdf3bf8960b5d879522b7799ddba59e76237ee3  bge-small-zh-v1.5-int8/special_tokens_map.json
e6f3b96db926a37d4039995fbf5ad17de158dfb8f6343d607e4dbaad18d75f5a  bge-small-zh-v1.5-int8/tokenizer_config.json
aa7737cc5c987286f09f6f12304fa786ea697b11b4ca7ab59a027ff4ce343a9c  onnxruntime.dll
029af27204cff24103c5837a0eb507e4a31ef269116f400c6b25c5457ddc9a32  onnxruntime_providers_shared.dll
'@

try {
    if (!(Test-Path -LiteralPath $Destination -PathType Container)) {
        New-Item -ItemType Directory -Force -Path $Destination | Out-Null
    }

    # 1. Direct model files (hf-mirror first, huggingface.co as fallback).
    foreach ($spec in $direct) {
        $target = Join-Path $Destination $spec.Path
        Invoke-Download $spec $target $spec.Path
    }

    # 2. ONNX Runtime wheel: extract the two DLLs and the two license texts.
    $needWheel = $false
    foreach ($spec in $wheelFiles) {
        $target = Join-Path $Destination $spec.Path
        if (!(Test-Pinned $target $spec)) { $needWheel = $true; break }
    }
    if (!$needWheel) {
        foreach ($spec in $wheelFiles) {
            Write-Host "$($spec.Path) already present"
        }
    } else {
        $tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
        $tempDir = Join-Path $tempRoot ('ai-tool-ort-' + [guid]::NewGuid().ToString('N'))
        try {
            New-Item -ItemType Directory -Force -Path $tempDir | Out-Null
            $wheelPath = Join-Path $tempDir 'ort.whl'
            Invoke-Download $wheel $wheelPath 'onnxruntime wheel'
            Add-Type -AssemblyName System.IO.Compression.FileSystem
            $zip = [IO.Compression.ZipFile]::OpenRead($wheelPath)
            try {
                foreach ($spec in $wheelFiles) {
                    $entry = $zip.GetEntry($spec.Entry)
                    if ($null -eq $entry) { throw "Wheel entry not found: $($spec.Entry)" }
                    $out = Join-Path $Destination $spec.Path
                    $parent = Split-Path -Parent $out
                    if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
                    $part = "$out.part-" + [guid]::NewGuid().ToString('N')
                    try {
                        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $part, $true)
                        if (!(Test-Pinned $part $spec)) {
                            throw "Extracted $($spec.Entry) failed verification."
                        }
                        Move-Item -LiteralPath $part -Destination $out -Force
                        Write-Host "Extracted and verified $($spec.Path)"
                    } finally {
                        if (Test-Path -LiteralPath $part) { Remove-Item -LiteralPath $part -Force }
                    }
                }
            } finally {
                $zip.Dispose()
            }
        } finally {
            # Only remove our own temp directory, verified to live under the system temp root.
            $resolved = [IO.Path]::GetFullPath($tempDir)
            if ($resolved.StartsWith($tempRoot, [StringComparison]::OrdinalIgnoreCase) -and
                (Split-Path -Leaf $resolved).StartsWith('ai-tool-ort-', [StringComparison]::Ordinal) -and
                (Test-Path -LiteralPath $resolved)) {
                Remove-Item -LiteralPath $resolved -Recurse -Force
            }
        }
    }

    # 3. Local bge license: the source copy is pinned and must verify before use.
    $licenseSrc = $localLicense.Source
    if (!(Test-Pinned $licenseSrc $localLicense)) {
        throw "Local license source is missing or does not match its pinned size/SHA-256: $licenseSrc"
    }
    $licenseDst = Join-Path $Destination $localLicense.Path
    if (Test-Pinned $licenseDst $localLicense) {
        Write-Host "$($localLicense.Path) already present"
    } else {
        $parent = Split-Path -Parent $licenseDst
        if ($parent) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
        Copy-Item -LiteralPath $licenseSrc -Destination $licenseDst -Force
        if (!(Test-Pinned $licenseDst $localLicense)) {
            throw "Copied license failed verification: $($localLicense.Path)"
        }
        Write-Host "$($localLicense.Path) copied"
    }

    # 4. NOTICE.txt: always rewritten as UTF-8 without BOM, then content-checked.
    $noticePath = Join-Path $Destination 'NOTICE.txt'
    [IO.File]::WriteAllText($noticePath, $notice, [Text.UTF8Encoding]::new($false))
    $noticeBytes = [IO.File]::ReadAllBytes($noticePath)
    if ($noticeBytes.Length -ge 3 -and $noticeBytes[0] -eq 0xEF -and $noticeBytes[1] -eq 0xBB -and $noticeBytes[2] -eq 0xBF) {
        throw "NOTICE.txt must be UTF-8 without BOM."
    }
    $written = [IO.File]::ReadAllText($noticePath, [Text.Encoding]::UTF8)
    $requiredNoticeTokens = @(
        'ONNX Runtime 1.31.0',
        'https://github.com/microsoft/onnxruntime',
        'https://pypi.org/project/onnxruntime/1.31.0/',
        'licenses/ONNX-Runtime-LICENSE.txt',
        'licenses/ONNX-Runtime-ThirdPartyNotices.txt',
        'bge-small-zh-v1.5',
        'https://huggingface.co/BAAI/bge-small-zh-v1.5',
        'https://huggingface.co/Xenova/bge-small-zh-v1.5',
        'licenses/bge-small-zh-v1.5-LICENSE.txt'
    )
    foreach ($spec in $direct) { $requiredNoticeTokens += $spec.Sha256 }
    foreach ($spec in $wheelFiles) {
        if ($spec.Path.EndsWith('.dll')) { $requiredNoticeTokens += $spec.Sha256 }
    }
    foreach ($token in $requiredNoticeTokens) {
        if ($written.IndexOf($token, [StringComparison]::Ordinal) -lt 0) {
            throw "NOTICE.txt is missing required content: $token"
        }
    }
    Write-Host "NOTICE.txt written"

    Write-Host "Memory runtime ready: $Destination"
} catch {
    Write-Host "Fetch-MemoryRuntime failed: $($_.Exception.Message)"
    exit 1
}
