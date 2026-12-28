#Requires -Version 5.1
<#
.SYNOPSIS
    Installs the NSIS installer on this (clean) Windows machine and checks it.
.DESCRIPTION
    Release CI packages Windows on Linux (release-windows-linux.yml); this is
    the check on real Windows before anything is published:
      * the silent install (/S, as the updater runs it) puts the app, its
        resources, OpenBLAS and the VC++ runtime in Program Files, with an
        uninstall entry for this version;
      * the installed exe has the 8 MB stack, the embedded app manifest and the
        GUI subsystem (no console window: 0.1.5-rc.4 and rc.5 opened one);
      * it starts (--help) with nothing but Windows on PATH, so every DLL it
        loads is in its folder or part of Windows (#115);
      * the silent uninstall removes it.
    dumpbin and mt.exe must be on PATH (a VS developer environment).
.PARAMETER Installer
    The *-setup.exe to test.
.PARAMETER Version
    The version the uninstall entry must show.
#>
param(
    [Parameter(Mandatory)] [string]$Installer,
    [Parameter(Mandatory)] [string]$Version
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$dir = Join-Path $env:ProgramFiles "NeuroSkill"
$exe = Join-Path $dir "neuroskill.exe"

$p = Start-Process $Installer -ArgumentList "/S" -Wait -PassThru
if ($p.ExitCode -ne 0) { throw "installer exited $($p.ExitCode)" }
foreach ($f in @("neuroskill.exe", "libopenblas.dll", "vcruntime140.dll", "vcruntime140_1.dll",
                 "msvcp140.dll", "msvcp140_1.dll", "vcomp140.dll", "uninstall.exe", "resources")) {
    if (-not (Test-Path (Join-Path $dir $f))) { throw "not installed: $f" }
}
# NSIS is 32-bit: its HKLM entry lands in the WOW6432Node view.
$key = @("HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\NeuroSkill",
         "HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\NeuroSkill") |
    Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $key) { throw "no uninstall entry" }
$shown = (Get-ItemProperty $key).DisplayVersion
if ($shown -ne $Version) { throw "the uninstall entry says $shown, not $Version" }
Write-Host "[ok] installed $Version in $dir"

$headers = & dumpbin /headers $exe
$stack = $headers | Select-String 'size of stack reserve'
if ("$stack" -notmatch '\b800000\b') { throw "stack reserve is not 8 MB (0x800000): $stack" }
$subsystem = $headers | Select-String 'subsystem \('
if ("$subsystem" -notmatch 'Windows GUI') { throw "not a GUI program: $subsystem" }
$manifest = Join-Path $env:TEMP "embedded.manifest"
& mt.exe -nologo "-inputresource:$exe;#1" "-out:$manifest"
if ($LASTEXITCODE -ne 0) { throw "no manifest embedded in $exe" }
$embedded = Get-Content -Raw $manifest
foreach ($want in @("com.neuroskill.skill", "Microsoft.Windows.Common-Controls", "PerMonitorV2")) {
    if ($embedded -notmatch [regex]::Escape($want)) { throw "embedded manifest lacks $want (app/manifest.xml)" }
}
Write-Host "[ok] 8 MB stack, GUI subsystem, app/manifest.xml embedded"

# A GUI program writes only where its output is redirected, and Start-Process
# waits for it. Only Windows on PATH: the app's own folder must do the rest.
$out = Join-Path $env:TEMP "neuroskill-help.txt"
$savedPath = $env:PATH
$env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
$h = Start-Process $exe -ArgumentList "--help" -Wait -PassThru -NoNewWindow -RedirectStandardOutput $out
$env:PATH = $savedPath
$text = Get-Content -Raw $out
if ($h.ExitCode -ne 0 -or $text -notmatch "skill-app \[--route") { throw "--help exited $($h.ExitCode): $text" }
Write-Host "[ok] the installed app starts (--help)"

# `_?=` keeps the uninstaller in place, so this waits for it.
$u = Start-Process (Join-Path $dir "uninstall.exe") -ArgumentList "/S", "_?=$dir" -Wait -PassThru
if ($u.ExitCode -ne 0) { throw "uninstaller exited $($u.ExitCode)" }
if (Test-Path $exe) { throw "the uninstall left $exe" }
if (Test-Path $key) { throw "the uninstall left its entry" }
Write-Host "[ok] uninstalled"
