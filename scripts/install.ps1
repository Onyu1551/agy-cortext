<#
.SYNOPSIS
  Install or upgrade agy-cortext (and optionally engram) on Windows (x86_64 and arm64).

.DESCRIPTION
  Downloads the latest (or specified) GitHub Release archives from
  Onyu1551/agy-cortext and Gentleman-Programming/engram, verifies SHA-256
  checksums against SHA256SUMS.txt / checksums.txt, installs executables into
  %LOCALAPPDATA%\agy-cortext\bin, registers that folder on the User PATH
  idempotently, and runs `agy plugin validate --strict` + `agy plugin install`.

.PARAMETER FromSource
  Install from the local repository checkout (building target\release\agy-cortext.exe
  if needed) instead of downloading a GitHub Release archive.

.PARAMETER SkipEngram
  Skip downloading/installing engram.exe.

.PARAMETER Version
  Release tag to install (e.g. "v0.3.0") or "latest" (default).

.PARAMETER Repo
  GitHub repository slug (default: "Onyu1551/agy-cortext").

.PARAMETER BinDir
  Target directory for user-writable binaries (default: "%LOCALAPPDATA%\agy-cortext\bin").
#>
[CmdletBinding()]
param(
    [switch]$FromSource,
    [switch]$SkipEngram,
    [string]$Version = "latest",
    [string]$Repo = "Onyu1551/agy-cortext",
    [string]$BinDir = (Join-Path $env:LOCALAPPDATA "agy-cortext\bin")
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

# Enforce TLS 1.2+ on Windows PowerShell 5.1.
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

$UserAgent = "agy-cortext-installer/0.3.0"

function Write-Info([string]$Message) {
    Write-Host "[agy-cortext] $Message" -ForegroundColor Cyan
}

function Ensure-Directory([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) {
        New-Item -ItemType Directory -Force -Path $Path | Out-Null
    }
}

function Assert-RepoSlug([string]$Slug) {
    if ($Slug -notmatch '^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$') {
        throw "Invalid repository slug '$Slug' (expected owner/repo)"
    }
    $parts = $Slug -split '/', 2
    foreach ($part in $parts) {
        if ($part -eq '.' -or $part -eq '..' -or $part.Contains('..')) {
            throw "Invalid repository slug '$Slug'"
        }
    }
}

function Assert-VersionTag([string]$Tag) {
    if ([string]::IsNullOrWhiteSpace($Tag) -or $Tag -eq 'latest') {
        return
    }
    if ($Tag -notmatch '^[A-Za-z0-9._+-]+$' -or $Tag.Contains('..')) {
        throw "Invalid release version tag '$Tag'"
    }
}

function Merge-PathEntries([string]$CurrentPath, [string]$Dir) {
    $normTarget = [IO.Path]::GetFullPath($Dir).TrimEnd('\')
    $entries = @()
    if (-not [string]::IsNullOrWhiteSpace($CurrentPath)) {
        $entries = @($CurrentPath -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    }
    $alreadyPresent = $false
    foreach ($entry in $entries) {
        try {
            if ([IO.Path]::GetFullPath($entry.Trim()).TrimEnd('\').Equals($normTarget, [StringComparison]::OrdinalIgnoreCase)) {
                $alreadyPresent = $true
                break
            }
        } catch {
            if ($entry.Trim().TrimEnd('\').Equals($normTarget, [StringComparison]::OrdinalIgnoreCase)) {
                $alreadyPresent = $true
                break
            }
        }
    }
    $newPath = if ($alreadyPresent) {
        $CurrentPath
    } elseif ($entries.Count -eq 0) {
        $normTarget
    } else {
        @($entries + $normTarget) -join ';'
    }
    return [PSCustomObject]@{
        AlreadyPresent = $alreadyPresent
        NormalizedDir  = $normTarget
        NewPath        = $newPath
    }
}

function Add-ToUserPath([string]$Dir) {
    $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
    $merged = Merge-PathEntries -CurrentPath $userPath -Dir $Dir
    if (-not $merged.AlreadyPresent) {
        [Environment]::SetEnvironmentVariable("Path", $merged.NewPath, "User")
        Write-Info "Added $($merged.NormalizedDir) to User PATH"
    }

    # Ensure current process PATH sees the newly installed binaries immediately.
    $sessionEntries = @($env:PATH -split ';' | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    $inSession = $false
    foreach ($entry in $sessionEntries) {
        if ($entry.Trim().TrimEnd('\').Equals($merged.NormalizedDir, [StringComparison]::OrdinalIgnoreCase)) {
            $inSession = $true
            break
        }
    }
    if (-not $inSession) {
        $env:PATH = "$($merged.NormalizedDir);$env:PATH"
    }
}

function Install-BinaryMoveAside([string]$SourceExe, [string]$DestExe) {
    $destDir = Split-Path -Parent $DestExe
    Ensure-Directory $destDir
    $tmpDest = "$DestExe.tmp.$PID"
    Copy-Item -LiteralPath $SourceExe -Destination $tmpDest -Force

    if (Test-Path -LiteralPath $DestExe) {
        $oldDest = "$DestExe.old.$PID"
        if (Test-Path -LiteralPath $oldDest) {
            Remove-Item -LiteralPath $oldDest -Force -ErrorAction SilentlyContinue
        }
        try {
            Move-Item -LiteralPath $DestExe -Destination $oldDest -Force
        } catch {
            Remove-Item -LiteralPath $tmpDest -Force -ErrorAction SilentlyContinue
            throw "Failed to move existing binary aside ($DestExe): $_"
        }
        try {
            Move-Item -LiteralPath $tmpDest -Destination $DestExe -Force
        } catch {
            # Roll back move-aside on failure.
            Move-Item -LiteralPath $oldDest -Destination $DestExe -Force -ErrorAction SilentlyContinue
            Remove-Item -LiteralPath $tmpDest -Force -ErrorAction SilentlyContinue
            throw "Failed to install new binary ($DestExe): $_"
        }
        Remove-Item -LiteralPath $oldDest -Force -ErrorAction SilentlyContinue
    } else {
        Move-Item -LiteralPath $tmpDest -Destination $DestExe -Force
    }
}

function Get-ReleaseMetadata([string]$RepoSlug, [string]$Tag) {
    Assert-RepoSlug $RepoSlug
    Assert-VersionTag $Tag
    $endpoint = if ($Tag -eq "latest" -or [string]::IsNullOrWhiteSpace($Tag)) {
        "https://api.github.com/repos/$RepoSlug/releases/latest"
    } else {
        "https://api.github.com/repos/$RepoSlug/releases/tags/$Tag"
    }
    $headers = @{ "User-Agent" = $UserAgent; "Accept" = "application/vnd.github+json" }
    if (-not [string]::IsNullOrWhiteSpace($env:GITHUB_TOKEN)) {
        $headers["Authorization"] = "Bearer $($env:GITHUB_TOKEN)"
    }
    return Invoke-RestMethod -Uri $endpoint -Headers $headers -Method Get
}

function Find-ReleaseAsset($Release, [string]$SuffixOrName) {
    $needle = $SuffixOrName.ToLowerInvariant()
    foreach ($asset in $Release.assets) {
        $name = ([string]$asset.name).ToLowerInvariant()
        if ($name -eq $needle -or $name.EndsWith($needle)) {
            return $asset
        }
    }
    throw "Release asset matching '$SuffixOrName' not found in $($Release.tag_name)"
}

function Invoke-DownloadFile([string]$Url, [string]$OutFile) {
    if (-not $Url.StartsWith("https://", [StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing non-HTTPS download URL: $Url"
    }
    $headers = @{ "User-Agent" = $UserAgent }
    Invoke-WebRequest -Uri $Url -OutFile $OutFile -Headers $headers -UseBasicParsing
}

function Assert-Sha256Match([string]$FilePath, [string]$ChecksumsFile, [string]$AssetName) {
    $expected = $null
    foreach ($line in (Get-Content -LiteralPath $ChecksumsFile)) {
        $trimmed = $line.Trim()
        if ([string]::IsNullOrWhiteSpace($trimmed)) { continue }
        $parts = $trimmed -split '\s+', 2
        if ($parts.Count -lt 2) { continue }
        $hash = $parts[0].Trim().ToLowerInvariant()
        $fname = $parts[1].Trim().TrimStart('*') -replace '^\.[\\/]', ''
        if ($fname.Equals($AssetName, [StringComparison]::OrdinalIgnoreCase)) {
            $expected = $hash
            break
        }
    }
    if (-not $expected) {
        throw "Checksum entry for '$AssetName' not found in $ChecksumsFile"
    }
    if ($expected -notmatch '^[0-9a-f]{64}$') {
        throw "Malformed SHA-256 checksum for '${AssetName}': $expected"
    }
    $actual = (Get-FileHash -LiteralPath $FilePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        throw "SHA-256 mismatch for ${AssetName}: expected $expected, got $actual"
    }
    Write-Info "Verified SHA-256 for $AssetName"
}

function Expand-ZipSafe([string]$ZipPath, [string]$DestDir) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    Ensure-Directory $DestDir
    $fullDest = [IO.Path]::GetFullPath($DestDir)
    if (-not $fullDest.EndsWith([IO.Path]::DirectorySeparatorChar)) {
        $fullDest += [IO.Path]::DirectorySeparatorChar
    }
    $archive = [IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        foreach ($entry in $archive.Entries) {
            $rel = $entry.FullName -replace '/', '\'
            if ([string]::IsNullOrWhiteSpace($rel)) { continue }
            $targetPath = [IO.Path]::GetFullPath((Join-Path $fullDest $rel))
            if (-not $targetPath.StartsWith($fullDest, [StringComparison]::OrdinalIgnoreCase)) {
                throw "Refusing zip entry outside destination directory: $($entry.FullName)"
            }
            if ($entry.FullName.EndsWith('/') -or $entry.FullName.EndsWith('\')) {
                Ensure-Directory $targetPath
            } else {
                Ensure-Directory (Split-Path -Parent $targetPath)
                [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $targetPath, $true)
            }
        }
    } finally {
        $archive.Dispose()
    }
}

function Resolve-WindowsTarget([string]$Arch = "") {
    $raw = $Arch
    if ([string]::IsNullOrWhiteSpace($raw)) {
        try {
            $osArch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
            if (-not [string]::IsNullOrWhiteSpace($osArch)) {
                $raw = $osArch
            }
        } catch {
            # Fall back to environment variables on older .NET Framework runtimes.
        }
    }
    if ([string]::IsNullOrWhiteSpace($raw)) {
        $raw = if (-not [string]::IsNullOrWhiteSpace($env:PROCESSOR_ARCHITEW6432)) {
            $env:PROCESSOR_ARCHITEW6432
        } else {
            $env:PROCESSOR_ARCHITECTURE
        }
    }
    $norm = ([string]$raw).Trim().ToUpperInvariant()
    switch ($norm) {
        { $_ -in @("AMD64", "X64", "X86_64") } {
            return [PSCustomObject]@{
                Arch         = "x86_64"
                AgyAsset     = "agy-cortext-windows-x86_64.zip"
                EngramSuffix = "windows_amd64.zip"
            }
        }
        { $_ -in @("ARM64", "AARCH64") } {
            return [PSCustomObject]@{
                Arch         = "arm64"
                AgyAsset     = "agy-cortext-windows-arm64.zip"
                EngramSuffix = "windows_arm64.zip"
            }
        }
        default {
            return $null
        }
    }
}

if ([string]::IsNullOrWhiteSpace($BinDir)) {
    throw "-BinDir cannot be empty"
}
Assert-RepoSlug $Repo
Assert-VersionTag $Version

$winTarget = Resolve-WindowsTarget
if ($null -eq $winTarget -and -not $FromSource) {
    $detectedArch = if (-not [string]::IsNullOrWhiteSpace($env:PROCESSOR_ARCHITEW6432)) {
        $env:PROCESSOR_ARCHITEW6432
    } else {
        $env:PROCESSOR_ARCHITECTURE
    }
    throw "Prebuilt Windows release targets x86_64 (AMD64) and arm64 (ARM64); detected '$detectedArch'. Re-run with -FromSource."
}

Ensure-Directory $BinDir
$tmpDir = Join-Path ([IO.Path]::GetTempPath()) ("agy-cortext-install-" + [Guid]::NewGuid().ToString("N"))
Ensure-Directory $tmpDir

try {
    # 1. Install engram unless -SkipEngram is set.
    if (-not $SkipEngram) {
        if ($null -eq $winTarget) {
            throw "No prebuilt engram archive mapping for architecture '$($env:PROCESSOR_ARCHITECTURE)'. Install engram separately and re-run with -SkipEngram."
        }
        Write-Info "Fetching latest Gentleman-Programming/engram release ($($winTarget.Arch))..."
        $engramRel = Get-ReleaseMetadata -RepoSlug "Gentleman-Programming/engram" -Tag "latest"
        $engramAsset = Find-ReleaseAsset -Release $engramRel -SuffixOrName $winTarget.EngramSuffix
        $engramSums = Find-ReleaseAsset -Release $engramRel -SuffixOrName "checksums.txt"

        $engramZip = Join-Path $tmpDir $engramAsset.name
        $engramSumsPath = Join-Path $tmpDir $engramSums.name
        Invoke-DownloadFile -Url $engramAsset.browser_download_url -OutFile $engramZip
        Invoke-DownloadFile -Url $engramSums.browser_download_url -OutFile $engramSumsPath
        Assert-Sha256Match -FilePath $engramZip -ChecksumsFile $engramSumsPath -AssetName $engramAsset.name

        $engramExtract = Join-Path $tmpDir "engram"
        Expand-ZipSafe -ZipPath $engramZip -DestDir $engramExtract
        $engramExe = Get-ChildItem -Path $engramExtract -Recurse -File -Filter "engram.exe" | Select-Object -First 1
        if (-not $engramExe) {
            throw "engram.exe not found inside $($engramAsset.name)"
        }
        Install-BinaryMoveAside -SourceExe $engramExe.FullName -DestExe (Join-Path $BinDir "engram.exe")
        Write-Info "Installed engram.exe ($($engramRel.tag_name)) to $BinDir"
    }

    # 2. Install agy-cortext binary and locate plugin directory.
    $pluginDir = $null
    if ($FromSource) {
        $repoRoot = Split-Path -Parent $PSScriptRoot
        $releaseExe = Join-Path $repoRoot "target\release\agy-cortext.exe"
        if (-not (Test-Path -LiteralPath $releaseExe)) {
            Write-Info "Building UI and release binary from source in $repoRoot..."
            Push-Location $repoRoot
            try {
                & npm.cmd --prefix ui ci
                if ($LASTEXITCODE -ne 0) { throw "npm ci failed" }
                & npm.cmd --prefix ui run build
                if ($LASTEXITCODE -ne 0) { throw "npm run build failed" }
                & cargo build --release -p agy-cortext-cli
                if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }
            } finally {
                Pop-Location
            }
        }
        Install-BinaryMoveAside -SourceExe $releaseExe -DestExe (Join-Path $BinDir "agy-cortext.exe")
        $pluginDir = $repoRoot
        Write-Info "Installed local agy-cortext.exe to $BinDir"
    } else {
        Write-Info "Fetching $Repo release ($Version, windows-$($winTarget.Arch))..."
        $agyRel = Get-ReleaseMetadata -RepoSlug $Repo -Tag $Version
        $agyAsset = Find-ReleaseAsset -Release $agyRel -SuffixOrName $winTarget.AgyAsset
        $agySums = Find-ReleaseAsset -Release $agyRel -SuffixOrName "SHA256SUMS.txt"

        $agyZip = Join-Path $tmpDir $agyAsset.name
        $agySumsPath = Join-Path $tmpDir $agySums.name
        Invoke-DownloadFile -Url $agyAsset.browser_download_url -OutFile $agyZip
        Invoke-DownloadFile -Url $agySums.browser_download_url -OutFile $agySumsPath
        Assert-Sha256Match -FilePath $agyZip -ChecksumsFile $agySumsPath -AssetName $agyAsset.name

        $agyExtract = Join-Path $tmpDir "agy-cortext"
        Expand-ZipSafe -ZipPath $agyZip -DestDir $agyExtract
        $agyExe = Join-Path $agyExtract "bin\agy-cortext.exe"
        if (-not (Test-Path -LiteralPath $agyExe)) {
            throw "bin\agy-cortext.exe not found inside $($agyAsset.name)"
        }
        Install-BinaryMoveAside -SourceExe $agyExe -DestExe (Join-Path $BinDir "agy-cortext.exe")
        $pluginDir = Join-Path $agyExtract "plugin"
        Write-Info "Installed agy-cortext.exe ($($agyRel.tag_name)) to $BinDir"
    }

    # 3. Register User PATH idempotently.
    Add-ToUserPath -Dir $BinDir

    # 4. Validate and install plugin via Antigravity CLI if available.
    $agyCli = Get-Command "agy" -ErrorAction SilentlyContinue
    if ($agyCli) {
        Write-Info "Validating plugin manifest ($pluginDir)..."
        & agy plugin validate --strict $pluginDir
        if ($LASTEXITCODE -ne 0) {
            throw "agy plugin validate --strict failed"
        }
        Write-Info "Installing agy-cortext plugin into Antigravity..."
        & agy plugin install $pluginDir
        if ($LASTEXITCODE -ne 0) {
            throw "agy plugin install failed"
        }
    } else {
        $manualPluginDir = $pluginDir
        if (-not $FromSource) {
            $persistentPluginDir = Join-Path (Split-Path -Parent $BinDir) "plugin"
            if (Test-Path -LiteralPath $persistentPluginDir) {
                Remove-Item -LiteralPath $persistentPluginDir -Recurse -Force
            }
            Ensure-Directory (Split-Path -Parent $persistentPluginDir)
            Copy-Item -LiteralPath $pluginDir -Destination $persistentPluginDir -Recurse -Force
            $manualPluginDir = $persistentPluginDir
            Write-Info "Copied plugin bundle to persistent directory: $manualPluginDir"
        }
        Write-Warning "'agy' CLI not found on PATH. Run manually after adding 'agy' to PATH:"
        Write-Warning "  agy plugin validate --strict `"$manualPluginDir`""
        Write-Warning "  agy plugin install `"$manualPluginDir`""
    }

    # 5. Summary verification.
    Write-Info "Verification:"
    & (Join-Path $BinDir "agy-cortext.exe") --version
    if (-not $SkipEngram -and (Test-Path -LiteralPath (Join-Path $BinDir "engram.exe"))) {
        & (Join-Path $BinDir "engram.exe") version
    }
    if ($agyCli) {
        & agy plugin list
    }
    Write-Info "Installation complete. Open a new terminal if PATH changes are not yet visible."
} finally {
    if (Test-Path -LiteralPath $tmpDir) {
        Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
