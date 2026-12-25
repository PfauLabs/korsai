# Exercises install.ps1 against a local fake of GitHub Releases: no network, no GitHub API.
# Usage: pwsh .github/scripts/test-install.ps1 dist\korsai-<version>-x86_64-pc-windows-msvc.zip

param(
    [Parameter(Mandatory = $true)]
    [string]$BundlePath
)

$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$Installer = Join-Path $RepoRoot "install.ps1"
$ServerPy = Join-Path $RepoRoot ".github\scripts\fake-release-server.py"
$BundleFull = (Resolve-Path $BundlePath).Path
$BundleFile = Split-Path -Leaf $BundleFull

if ($BundleFile -notmatch '^korsai-(.+)-x86_64-pc-windows-msvc\.zip$') {
    throw "Unexpected bundle filename: $BundleFile"
}
$Version = $Matches[1]
$Tag = "v$Version"

$Work = Join-Path ([IO.Path]::GetTempPath()) ("korsai-test-ps1-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $Work -Force | Out-Null

$ServerProc = $null
try {
    $RelRoot = Join-Path $Work "releases"
    $DlDir = Join-Path $RelRoot "download\$Tag"
    New-Item -ItemType Directory -Path $DlDir -Force | Out-Null

    $ServedZip = Join-Path $DlDir $BundleFile
    Copy-Item -LiteralPath $BundleFull -Destination $ServedZip
    $Hash = (Get-FileHash -LiteralPath $ServedZip -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -LiteralPath "$ServedZip.sha256" -Value "$Hash  $BundleFile" -Encoding ASCII

    $PortFile = Join-Path $Work "port.txt"
    $ServerProc = Start-Process -FilePath "python" -ArgumentList @("-I", "`"$ServerPy`"", "`"$RelRoot`"", "`"$Tag`"", "`"$PortFile`"") -PassThru -NoNewWindow
    $Deadline = (Get-Date).AddSeconds(30)
    while (-not (Test-Path -LiteralPath $PortFile)) {
        if ($ServerProc.HasExited) { throw "fake-release-server.py exited before it started (exit $($ServerProc.ExitCode))" }
        if ((Get-Date) -gt $Deadline) { throw "fake-release-server.py did not start in time" }
        Start-Sleep -Milliseconds 100
    }
    $Port = (Get-Content -LiteralPath $PortFile -Raw).Trim()
    $BaseUrl = "http://127.0.0.1:$Port"

    $InstallHome = Join-Path $Work "install-home"

    # 1. Fresh install via /latest redirect
    $env:KORSAI_RELEASES_URL = $BaseUrl
    $env:KORSAI_HOME = $InstallHome
    $env:KORSAI_NO_MODIFY_PATH = "1"
    Remove-Item Env:KORSAI_VERSION -ErrorAction SilentlyContinue

    & $Installer
    $KorsaiExe = Join-Path $InstallHome "bin\korsai.exe"
    if (-not (Test-Path -LiteralPath $KorsaiExe)) { throw "korsai.exe not installed" }
    if (-not (Test-Path -LiteralPath (Join-Path $InstallHome ".korsai-install"))) { throw ".korsai-install marker missing" }
    $VerOut = & $KorsaiExe --version
    if ($LASTEXITCODE -ne 0) { throw "korsai --version failed" }
    Write-Host "PASS fresh install: $VerOut"

    # 2. Re-install over existing marked KORSAI_HOME
    $env:KORSAI_VERSION = $Version
    & $Installer
    Write-Host "PASS upgrade over existing KORSAI_HOME"

    # Keep the other entries of the user's PATH as they are. The real one is restored afterwards.
    $Environment = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey("Environment")
    $Raw = [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames
    $HadPath = $Environment.GetValueNames() -contains "Path"
    if ($HadPath) {
        $OldPath = $Environment.GetValue("Path", "", $Raw)
        $OldKind = $Environment.GetValueKind("Path")
    }
    try {
        $env:KORSAI_NO_MODIFY_PATH = ""
        $Bin = Join-Path $InstallHome "bin"
        $Entries = "%USERPROFILE%\bin;C:\tools"
        foreach ($Case in @(
                @{ Before = $Entries; Kind = "ExpandString"; After = "$Entries;$Bin" },
                @{ Before = "C:\tools"; Kind = "String"; After = "C:\tools;$Bin" },
                @{ Before = "$Entries;$Bin"; Kind = "ExpandString"; After = "$Entries;$Bin" },
                @{ Before = "%KORSAI_HOME%\bin;C:\tools"; Kind = "ExpandString"; After = "%KORSAI_HOME%\bin;C:\tools" })) {
            $Environment.SetValue("Path", $Case.Before, $Case.Kind)
            & $Installer
            $Actual = $Environment.GetValue("Path", "", $Raw)
            $ActualKind = "$($Environment.GetValueKind("Path"))"
            if ($Actual -cne $Case.After -or $ActualKind -ne $Case.Kind) {
                throw "the PATH '$($Case.Before)' became $ActualKind '$Actual'"
            }
        }
        $Environment.DeleteValue("Path")
        & $Installer
        $Actual = $Environment.GetValue("Path", "", $Raw)
        if ($Actual -cne $Bin) { throw "a user without a PATH got '$Actual'" }
        Write-Host "PASS keeps the entries of the PATH"
    } finally {
        $env:KORSAI_NO_MODIFY_PATH = "1"
        if ($HadPath) { $Environment.SetValue("Path", $OldPath, $OldKind) } else { $Environment.DeleteValue("Path", $false) }
        $Environment.Close()
    }

    # 3. Refuse to clobber unrelated non-empty directory
    $ForeignDir = Join-Path $Work "foreign"
    New-Item -ItemType Directory -Path $ForeignDir -Force | Out-Null
    Set-Content -LiteralPath (Join-Path $ForeignDir "keep.txt") -Value "do not delete"
    $env:KORSAI_HOME = $ForeignDir
    $Refused = $false
    try {
        & $Installer
    } catch {
        $Refused = $true
    }
    if (-not $Refused) { throw "install.ps1 should have refused a non-empty foreign KORSAI_HOME" }
    if (-not (Test-Path -LiteralPath (Join-Path $ForeignDir "keep.txt"))) { throw "foreign file was deleted" }
    Write-Host "PASS refuses foreign KORSAI_HOME"

    # 4. Run installed korsai against tests/fixtures/clean
    $FixtureCopy = Join-Path $Work "clean-fixture"
    Copy-Item -Path (Join-Path $RepoRoot "tests\fixtures\clean") -Destination $FixtureCopy -Recurse
    & $KorsaiExe check $FixtureCopy
    if ($LASTEXITCODE -ne 0) { throw "installed korsai failed on tests/fixtures/clean" }
    Write-Host "PASS korsai check on clean fixture"
} finally {
    if ($ServerProc -and -not $ServerProc.HasExited) {
        Stop-Process -Id $ServerProc.Id -Force -ErrorAction SilentlyContinue
    }
    Remove-Item -LiteralPath $Work -Recurse -Force -ErrorAction SilentlyContinue
}
