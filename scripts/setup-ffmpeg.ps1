$ErrorActionPreference = "Stop"

$version = "9.1"
$archiveName = "ffmpeg-9.1-essentials_build.zip"
$archiveUrl = "https://github.com/GyanD/codexffmpeg/releases/download/9.1/$archiveName"
$expectedSha256 = "b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd"
$resourceDirectory = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot "..\src-tauri\resources"))
$ffmpegPath = Join-Path $resourceDirectory "ffmpeg.exe"
$stampPath = Join-Path $resourceDirectory ".ffmpeg-archive-sha256"

function Get-Sha256([string]$Path) {
    $algorithm = [Security.Cryptography.SHA256]::Create()
    $stream = [IO.File]::OpenRead($Path)
    try {
        return [BitConverter]::ToString($algorithm.ComputeHash($stream)).Replace("-", "").ToLowerInvariant()
    }
    finally {
        $stream.Dispose()
        $algorithm.Dispose()
    }
}

if ((Test-Path -LiteralPath $ffmpegPath) -and (Test-Path -LiteralPath $stampPath)) {
    $stamp = Get-Content -LiteralPath $stampPath
    $installedExeSha256 = Get-Sha256 $ffmpegPath
    if ($stamp.Count -eq 2 -and $stamp[0] -eq $expectedSha256 -and $stamp[1] -eq $installedExeSha256) {
        exit 0
    }
}

$tempRoot = [IO.Path]::GetFullPath([IO.Path]::GetTempPath()).TrimEnd("\") + "\"
$tempDirectory = [IO.Path]::GetFullPath((Join-Path $tempRoot ("stillroom-ffmpeg-" + [Guid]::NewGuid().ToString("N"))))
if (-not $tempDirectory.StartsWith($tempRoot, [StringComparison]::OrdinalIgnoreCase)) {
    throw "The FFmpeg temporary path is outside the system temporary directory."
}

New-Item -ItemType Directory -Path $tempDirectory | Out-Null
try {
    $archivePath = Join-Path $tempDirectory $archiveName
    $extractPath = Join-Path $tempDirectory "extracted"
    Invoke-WebRequest -Uri $archiveUrl -OutFile $archivePath

    $actualSha256 = Get-Sha256 $archivePath
    if ($actualSha256 -ne $expectedSha256) {
        throw "FFmpeg archive checksum mismatch: expected $expectedSha256, got $actualSha256."
    }

    Expand-Archive -LiteralPath $archivePath -DestinationPath $extractPath
    $candidate = Get-ChildItem -LiteralPath $extractPath -Filter "ffmpeg.exe" -File -Recurse | Select-Object -First 1
    if (-not $candidate) {
        throw "The verified FFmpeg archive did not contain ffmpeg.exe."
    }
    $versionOutput = & $candidate.FullName -version
    if ($LASTEXITCODE -ne 0 -or $versionOutput[0] -notmatch "ffmpeg version $version") {
        throw "The downloaded executable did not report FFmpeg $version."
    }

    New-Item -ItemType Directory -Force -Path $resourceDirectory | Out-Null
    Copy-Item -LiteralPath $candidate.FullName -Destination $ffmpegPath -Force
    $installedExeSha256 = Get-Sha256 $ffmpegPath
    Set-Content -LiteralPath $stampPath -Value @($expectedSha256, $installedExeSha256) -Encoding ascii
}
finally {
    Remove-Item -LiteralPath $tempDirectory -Recurse -Force
}
