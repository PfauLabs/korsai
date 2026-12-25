# Standalone Windows installer for korsai (https://github.com/PfauLabs/korsai).
# Installs a self-contained bundle (no rustup or nightly toolchain required).
#
# Usage:
#   irm https://github.com/PfauLabs/korsai/releases/latest/download/install.ps1 | iex
#   $env:KORSAI_VERSION = "v0.12.1"; irm https://github.com/PfauLabs/korsai/releases/latest/download/install.ps1 | iex
#
# Environment:
#   KORSAI_VERSION         release tag to install (default: latest release)
#   KORSAI_HOME            install prefix (default: %LOCALAPPDATA%\korsai); must be empty,
#                          missing, or an earlier korsai install
#   KORSAI_RELEASES_URL    release base URL (default: https://github.com/PfauLabs/korsai/releases)
#   KORSAI_NO_MODIFY_PATH  set to 1 to skip updating the user PATH environment variable

$ErrorActionPreference = "Stop"

try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {
    # PowerShell 7+ manages TLS automatically.
}

$ReleasesUrl = if ($env:KORSAI_RELEASES_URL) { $env:KORSAI_RELEASES_URL.TrimEnd("/") } else { "https://github.com/PfauLabs/korsai/releases" }
$InstallRoot = if ($env:KORSAI_HOME) { $env:KORSAI_HOME } else { Join-Path $env:LOCALAPPDATA "korsai" }
$Marker = ".korsai-install"
$Target = "x86_64-pc-windows-msvc"

function Fail([string]$Message) {
    throw "korsai: $Message"
}

function Resolve-Version {
    if ($env:KORSAI_VERSION) {
        $v = $env:KORSAI_VERSION.Trim()
        if ($v.StartsWith("v")) { return $v }
        return "v$v"
    }

    $latestUrl = "$ReleasesUrl/latest"
    $location = ""
    try {
        $req = [System.Net.HttpWebRequest]::Create($latestUrl)
        $req.AllowAutoRedirect = $false
        $req.Method = "GET"
        $req.UserAgent = "korsai-installer"
        $resp = $req.GetResponse()
        try {
            $location = $resp.Headers["Location"]
        } finally {
            $resp.Close()
        }
    } catch [System.Net.WebException] {
        if ($_.Exception.Response) {
            $location = $_.Exception.Response.Headers["Location"]
            $_.Exception.Response.Close()
        }
    }

    if (-not $location -or $location -notmatch '/tag/([^/\s]+)$') {
        Fail "could not resolve the latest release from $latestUrl (got '$location'); set `$env:KORSAI_VERSION = 'vX.Y.Z'"
    }
    return $Matches[1]
}

function Test-InstallRootSafe([string]$Root) {
    if (-not (Test-Path -LiteralPath $Root)) {
        return
    }
    $item = Get-Item -LiteralPath $Root -Force
    if (-not $item.PSIsContainer -or ($item.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        Fail "refusing to replace ${Root}: it is not a directory. Set KORSAI_HOME to a dedicated directory."
    }
    if (Test-Path -LiteralPath (Join-Path $Root $Marker) -PathType Leaf) {
        return
    }
    $hasLayout = (Test-Path -LiteralPath (Join-Path $Root "bin\korsai.exe") -PathType Leaf) -and
                 (Test-Path -LiteralPath (Join-Path $Root "bin\korsai-driver.exe") -PathType Leaf) -and
                 (Test-Path -LiteralPath (Join-Path $Root "lib\rustlib") -PathType Container)
    if ($hasLayout) {
        return
    }
    $entries = @(Get-ChildItem -LiteralPath $Root -Force)
    if ($entries.Count -eq 0) {
        return
    }
    Fail "refusing to replace ${Root}: it is not empty and holds no korsai install ($Marker is missing). Set KORSAI_HOME to an empty or dedicated directory."
}

function Download-File([string]$Url, [string]$OutFile) {
    $prevProgress = $ProgressPreference
    $ProgressPreference = "SilentlyContinue"
    try {
        Invoke-WebRequest -Uri $Url -OutFile $OutFile -UseBasicParsing
    } finally {
        $ProgressPreference = $prevProgress
    }
}

function Verify-Sha256([string]$ArchivePath, [string]$ShaPath) {
    $raw = (Get-Content -LiteralPath $ShaPath -Raw).Trim()
    $expected = ($raw -split '\s+')[0].ToLowerInvariant()
    if (-not $expected) {
        Fail "checksum file $ShaPath is empty"
    }
    $actual = (Get-FileHash -LiteralPath $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($expected -ne $actual) {
        Fail "checksum mismatch (expected $expected, got $actual)"
    }
}

# [Environment] would read the PATH with its variables filled in and write it back like that, so
# that %JAVA_HOME%\bin no longer follows JAVA_HOME. The registry has the entries as they are.
function Add-ToUserPath([string]$Dir) {
    if ($env:KORSAI_NO_MODIFY_PATH -eq "1") {
        return $false
    }
    $normDir = $Dir.TrimEnd("\")
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Environment")
    try {
        $kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
        if ($key.GetValueNames() -contains "Path") { $kind = $key.GetValueKind("Path") }
        $userPath = [string]$key.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $exists = $false
        foreach ($p in ([Environment]::ExpandEnvironmentVariables($userPath) -split ';')) {
            if ($p.Trim().TrimEnd("\").Equals($normDir, [StringComparison]::OrdinalIgnoreCase)) {
                $exists = $true
                break
            }
        }
        if (-not $exists) {
            $parts = @($userPath -split ';' | Where-Object { $_.Trim() -ne "" })
            $key.SetValue("Path", (($parts + $Dir) -join ';'), $kind)
        }
    } finally {
        $key.Close()
    }
    if (-not $exists) {
        # Programs hear about a change from [Environment] alone, so make one: delete a variable
        # that does not exist. A plain $null would arrive as an empty string.
        [Environment]::SetEnvironmentVariable("KORSAI_PATH_CHANGED", [NullString]::Value, "User")
    }

    $procParts = @($env:Path -split ';' | Where-Object { $_ -and $_.Trim() -ne "" })
    $inProc = $false
    foreach ($p in $procParts) {
        if ($p.Trim().TrimEnd("\").Equals($normDir, [StringComparison]::OrdinalIgnoreCase)) {
            $inProc = $true
            break
        }
    }
    if (-not $inProc) {
        $env:Path = "$Dir;$env:Path"
    }
    return (-not $exists)
}

function Main {
    $tag = Resolve-Version
    $version = $tag.TrimStart("v")
    $bundle = "korsai-$version-$Target"
    $baseUrl = "$ReleasesUrl/download/$tag"

    Test-InstallRootSafe -Root $InstallRoot

    $tmpDir = Join-Path ([IO.Path]::GetTempPath()) ("korsai-install-" + [Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null
    $stageDir = $null

    try {
        $zipPath = Join-Path $tmpDir "$bundle.zip"
        $shaPath = Join-Path $tmpDir "$bundle.zip.sha256"

        Write-Host "Installing korsai $tag ($Target)..."
        try {
            Download-File -Url "$baseUrl/$bundle.zip" -OutFile $zipPath
        } catch {
            Fail "could not download $baseUrl/$bundle.zip; check that release $tag exists and ships $Target"
        }
        try {
            Download-File -Url "$baseUrl/$bundle.zip.sha256" -OutFile $shaPath
        } catch {
            Fail "could not download $baseUrl/$bundle.zip.sha256"
        }

        Verify-Sha256 -ArchivePath $zipPath -ShaPath $shaPath

        $parent = Split-Path -Parent $InstallRoot
        if ($parent -and -not (Test-Path -LiteralPath $parent)) {
            New-Item -ItemType Directory -Path $parent -Force | Out-Null
        }

        $stageParent = if ($parent) { $parent } else { $tmpDir }
        $stageDir = Join-Path $stageParent (".korsai-stage-" + [Guid]::NewGuid().ToString("N"))
        Expand-Archive -LiteralPath $zipPath -DestinationPath $stageDir -Force

        $bundleDir = Join-Path $stageDir $bundle
        if (-not (Test-Path -LiteralPath (Join-Path $bundleDir "bin\korsai.exe") -PathType Leaf)) {
            Fail "archive $bundle.zip does not contain $bundle\bin\korsai.exe"
        }
        Set-Content -LiteralPath (Join-Path $bundleDir $Marker) -Value $tag -Encoding ASCII

        $backupDir = $null
        if (Test-Path -LiteralPath $InstallRoot) {
            $backupDir = Join-Path $stageParent (".korsai-old-" + [Guid]::NewGuid().ToString("N"))
            Move-Item -LiteralPath $InstallRoot -Destination $backupDir
        }
        try {
            Move-Item -LiteralPath $bundleDir -Destination $InstallRoot
        } catch {
            if ($backupDir -and (Test-Path -LiteralPath $backupDir)) {
                Move-Item -LiteralPath $backupDir -Destination $InstallRoot -ErrorAction SilentlyContinue
            }
            throw
        }
        if ($backupDir -and (Test-Path -LiteralPath $backupDir)) {
            Remove-Item -LiteralPath $backupDir -Recurse -Force -ErrorAction SilentlyContinue
        }

        $binDir = Join-Path $InstallRoot "bin"
        $korsaiExe = Join-Path $binDir "korsai.exe"
        $installed = & $korsaiExe --version
        if ($LASTEXITCODE -ne 0) {
            Fail "installed binary failed to run: $korsaiExe --version"
        }

        $addedPath = Add-ToUserPath -Dir $binDir
        Write-Host "Installed $installed to $korsaiExe"
        if ($addedPath) {
            Write-Host "Added $binDir to your user PATH. Open a new terminal if another shell does not see korsai yet."
        }
    } finally {
        if ($stageDir -and (Test-Path -LiteralPath $stageDir)) {
            Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue
        }
        Remove-Item -LiteralPath $tmpDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Main
