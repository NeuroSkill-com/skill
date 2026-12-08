<#
.SYNOPSIS
    Ensure VC++ Redistributable CRT DLLs are available for app-local bundling.

.DESCRIPTION
    Locates the MSVC CRT redistributable DLLs (vcruntime140.dll, msvcp140.dll,
    etc.) needed for app-local deployment.

    Strategy order:
      1. VCToolsRedistDir env var (set by ilammy/msvc-dev-cmd on CI)
      2. vswhere to find VS install path
      3. Download + install VC++ Redistributable from Microsoft, copy from System32

    The five DLLs are then copied into a folder of their own, and that folder
    is what CRT_REDIST_DIR names (GITHUB_ENV on CI, else the process env).
    The packaging bundles every DLL in CRT_REDIST_DIR, so it must never be a
    shared folder: rc.2 of 0.1.4 pointed it at System32 and shipped 3,433
    Windows system DLLs (1.7 GB) inside the installer.
#>

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$required = @(
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "msvcp140.dll",
    "msvcp140_1.dll",
    "vcomp140.dll"
)

# The folders a CRT folder's DLLs come from: the CRT itself, and its OpenMP
# sibling, which is where the redistributable keeps vcomp140.dll.
function Get-CrtSources($crtDir) {
    $dirs = @($crtDir)
    $openmp = $crtDir -replace '\.CRT$', '.OpenMP'
    if ($openmp -ne $crtDir -and (Test-Path $openmp)) { $dirs += $openmp }
    return $dirs
}

function Find-Dll($dirs, $dll) {
    foreach ($d in $dirs) {
        $f = Join-Path $d $dll
        if (Test-Path $f) { return $f }
    }
    return $null
}

function Test-AllDlls($dir) {
    $dirs = Get-CrtSources $dir
    foreach ($dll in $required) {
        if (-not (Find-Dll $dirs $dll)) { return $false }
    }
    return $true
}

function Find-CrtInRedistRoot($redistRoot) {
    if (-not $redistRoot -or -not (Test-Path $redistRoot)) { return $null }
    # Any toolset: Microsoft.VC143.CRT (VS 2022), and whatever later Visual
    # Studios call theirs (VS 18's is newer than VC143), newest first.
    $dirs = Get-ChildItem $redistRoot -Directory -ErrorAction SilentlyContinue |
              Sort-Object Name -Descending
    foreach ($d in $dirs) {
        $x64 = Join-Path $d.FullName "x64"
        $crts = Get-ChildItem $x64 -Directory -Filter "Microsoft.VC*.CRT" -ErrorAction SilentlyContinue |
                  Sort-Object Name -Descending
        foreach ($c in $crts) {
            if (Test-AllDlls $c.FullName) { return $c.FullName }
        }
    }
    return $null
}

$crtDir = $null

# ── Strategy 1: VCToolsRedistDir (set by ilammy/msvc-dev-cmd) ───────────────
if ($env:VCToolsRedistDir) {
    Write-Host "[info] VCToolsRedistDir = $env:VCToolsRedistDir"
    $crtDir = Find-CrtInRedistRoot $env:VCToolsRedistDir
    if (-not $crtDir) {
        # VCToolsRedistDir itself may be the parent — try going up
        $parent = Split-Path $env:VCToolsRedistDir -Parent
        $crtDir = Find-CrtInRedistRoot $parent
    }
    if ($crtDir -and (Test-AllDlls $crtDir)) {
        Write-Host "[ok] CRT DLLs found via VCToolsRedistDir: $crtDir"
    }
    else {
        Write-Host "[warn] VCToolsRedistDir set but DLLs not found there"
        $crtDir = $null
    }
}

# ── Strategy 2: vswhere ──────────────────────────────────────────────────────
if (-not $crtDir) {
    $pf86 = [Environment]::GetFolderPath("ProgramFilesX86")
    if (-not $pf86) { $pf86 = "C:\Program Files (x86)" }
    $vswhere = Join-Path $pf86 "Microsoft Visual Studio\Installer\vswhere.exe"

    if (Test-Path $vswhere) {
        $vsPath = & $vswhere -latest -property installationPath 2>$null
        if ($vsPath) {
            $redistRoot = Join-Path $vsPath "VC\Redist\MSVC"
            $crtDir = Find-CrtInRedistRoot $redistRoot
            if ($crtDir -and (Test-AllDlls $crtDir)) {
                Write-Host "[ok] CRT DLLs found via vswhere: $crtDir"
            }
            else {
                $crtDir = $null
            }
        }
    }
}

# ── Strategy 3: Download + install VC++ Redistributable ──────────────────────
if (-not $crtDir) {
    Write-Host "[info] Downloading VC++ Redistributable from Microsoft..."

    $tempDir = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { $env:TEMP }
    $vcRedistExe = Join-Path $tempDir "vc_redist.x64.exe"

    Invoke-WebRequest -Uri "https://aka.ms/vs/17/release/vc_redist.x64.exe" `
        -OutFile $vcRedistExe -UseBasicParsing

    if (-not (Test-Path $vcRedistExe)) {
        Write-Error "Failed to download VC++ Redistributable"
        exit 1
    }

    $sizeMB = [math]::Round((Get-Item $vcRedistExe).Length / 1MB, 1)
    Write-Host "[ok] Downloaded ($sizeMB MB)"

    Write-Host "[info] Installing VC++ Redistributable..."
    $proc = Start-Process -FilePath $vcRedistExe `
                -ArgumentList "/install", "/quiet", "/norestart" `
                -Wait -PassThru

    $exitCode = $proc.ExitCode
    if ($exitCode -ne 0 -and $exitCode -ne 1638) {
        Write-Error "VC++ Redistributable install failed (exit $exitCode)"
        exit 1
    }
    Write-Host "[ok] VC++ Redistributable installed (exit $exitCode)"

    Remove-Item $vcRedistExe -Force -ErrorAction SilentlyContinue

    $crtDir = Join-Path $env:SystemRoot "System32"
}

# ── Final verification ───────────────────────────────────────────────────────
$sources = Get-CrtSources $crtDir
$missing = @()
foreach ($dll in $required) {
    if (-not (Find-Dll $sources $dll)) {
        $missing += $dll
    }
}

if ($missing.Count -gt 0) {
    $missingList = $missing -join ", "
    Write-Error "CRT DLLs still missing after all strategies: $missingList"
    exit 1
}

# ── Stage exactly those DLLs in a folder of their own ────────────────────────
$tempRoot = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { $env:TEMP }
$stage = Join-Path $tempRoot "skill-crt-redist"
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path $stage | Out-Null
Write-Host "[ok] All $($required.Count) CRT DLLs verified, staged in ${stage}:"
foreach ($dll in $required) {
    $src = Find-Dll $sources $dll
    Copy-Item $src (Join-Path $stage $dll) -Force
    Write-Host "  $src"
}

# ── Export CRT_REDIST_DIR ────────────────────────────────────────────────────
$env:CRT_REDIST_DIR = $stage

if ($env:GITHUB_ENV) {
    "CRT_REDIST_DIR=$stage" | Out-File -FilePath $env:GITHUB_ENV -Encoding utf8 -Append
}

Write-Host "[ok] CRT_REDIST_DIR=$stage"
