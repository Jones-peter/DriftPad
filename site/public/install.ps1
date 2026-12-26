# DriftPad installer for Windows (PowerShell 5.1+).
#
#   irm https://jones-peter.github.io/DriftPad/install.ps1 | iex
#   & ([scriptblock]::Create((irm https://jones-peter.github.io/DriftPad/install.ps1))) -Beta
#
# Or download this file and run:
#   powershell -ExecutionPolicy Bypass -File install.ps1 [-Beta] [-Version v1.0.0] [-Silent]
#
# Downloads the NSIS installer from GitHub Releases, verifies it against
# the release's SHA256SUMS.txt, then launches it. No admin rights are
# requested by this script (the installer itself may prompt if needed).
[CmdletBinding()]
param(
    [switch]$Beta,
    [string]$Version = "",
    [switch]$Silent,
    [string]$Repo = $(if ($env:DRIFTPAD_REPO) { $env:DRIFTPAD_REPO } else { "Jones-peter/DriftPad" })
)

$ErrorActionPreference = "Stop"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
$Headers = @{
    "Accept"     = "application/vnd.github+json"
    "User-Agent" = "driftpad-install-ps1"
}

function Get-Release([string]$Path) {
    $uri = "https://api.github.com/repos/$Repo/releases/$Path"
    try {
        return Invoke-RestMethod -Uri $uri -Headers $Headers -UseBasicParsing
    } catch {
        return $null
    }
}

# --- Resolve the release -----------------------------------------------------
# Stable: GitHub's "latest" (newest non-prerelease). Beta: the rolling
# "beta" prerelease, falling back to the legacy "continuous" prerelease
# until the beta workflow (docs/RELEASING.md) is applied.
$channel = if ($Beta) { "beta" } else { "stable" }
if ($Version) {
    $tag = if ($Version.StartsWith("v")) { $Version } else { "v$Version" }
    $release = Get-Release "tags/$tag"
    if (-not $release) {
        throw "Release $tag not found in $Repo (see https://github.com/$Repo/releases)."
    }
} elseif ($Beta) {
    $release = Get-Release "tags/beta"
    if (-not $release) {
        $release = Get-Release "tags/continuous"
        if ($release) {
            Write-Host "Note: no 'beta' prerelease yet; using the legacy 'continuous' build."
        }
    }
    if (-not $release) {
        throw "No beta prerelease found in $Repo yet."
    }
    $tag = $release.tag_name
} else {
    $release = Get-Release "latest"
    if (-not $release) {
        throw "No stable release found in $Repo yet - re-run with -Beta for the prerelease build."
    }
    $tag = $release.tag_name
}

$assets = @($release.assets)
$installer = $assets | Where-Object { $_.name -like "*-setup.exe" } | Select-Object -First 1
if (-not $installer) {
    $installer = $assets | Where-Object { $_.name -like "*.msi" } | Select-Object -First 1
}
if (-not $installer) {
    $names = ($assets | ForEach-Object { $_.name }) -join ", "
    throw "Release $tag has no Windows installer. Assets: $names"
}
$sums = $assets | Where-Object { $_.name -eq "SHA256SUMS.txt" } | Select-Object -First 1

Write-Host "Installing DriftPad $tag ($channel): $($installer.name)"

$workDir = Join-Path ([IO.Path]::GetTempPath()) "driftpad-install"
New-Item -ItemType Directory -Force -Path $workDir | Out-Null
$installerPath = Join-Path $workDir $installer.name

try {
    Invoke-WebRequest -Uri $installer.browser_download_url -OutFile $installerPath `
        -Headers $Headers -UseBasicParsing
} catch {
    throw "Download failed: $($installer.browser_download_url) ($($_.Exception.Message))"
}

# --- Verify SHA-256 ----------------------------------------------------------
if ($env:DRIFTPAD_SKIP_CHECKSUM -eq "1") {
    Write-Warning "DRIFTPAD_SKIP_CHECKSUM=1 - skipping checksum verification."
} else {
    if (-not $sums) {
        throw "Release $tag has no SHA256SUMS.txt; refusing to install unverified (set DRIFTPAD_SKIP_CHECKSUM=1 to override)."
    }
    $sumsPath = Join-Path $workDir "SHA256SUMS.txt"
    Invoke-WebRequest -Uri $sums.browser_download_url -OutFile $sumsPath `
        -Headers $Headers -UseBasicParsing
    $expected = $null
    foreach ($line in Get-Content $sumsPath) {
        $parts = $line -split "\s+"
        if ($parts.Count -ge 2 -and ($parts[1] -eq $installer.name -or $parts[1] -eq "*$($installer.name)")) {
            $expected = $parts[0].ToLowerInvariant()
            break
        }
    }
    if (-not $expected) {
        throw "SHA256SUMS.txt has no entry for $($installer.name); refusing to install."
    }
    $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $installerPath).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        Remove-Item $installerPath -Force -ErrorAction SilentlyContinue
        throw "SHA-256 mismatch for $($installer.name) (expected $expected, got $actual) - download discarded."
    }
    Write-Host "SHA-256 verified."
}

# --- Launch installer --------------------------------------------------------
if ($Silent -and $installer.name -like "*-setup.exe") {
    Write-Host "Running installer silently..."
    $proc = Start-Process -FilePath $installerPath -ArgumentList "/S" -Wait -PassThru
    if ($proc.ExitCode -ne 0) {
        throw "Installer exited with code $($proc.ExitCode)."
    }
    Write-Host "DriftPad $tag installed."
} else {
    Write-Host "Launching installer - follow its prompts to finish."
    Start-Process -FilePath $installerPath
}
Write-Host "Docs: https://jones-peter.github.io/DriftPad/"
