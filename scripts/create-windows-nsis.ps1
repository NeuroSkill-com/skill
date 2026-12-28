#Requires -Version 5.1
<#
.SYNOPSIS
    The Windows installer (NSIS) for NeuroSkill.
.DESCRIPTION
    Packages the portable folder `cargo xtask assemble` made
    (target/<triple>/release/bundle/native/NeuroSkill/) into
      target/<triple>/release/bundle/nsis/NeuroSkill_<ver>_x64-setup.exe
    Release CI signs it, then zips it: the zip is what the app's updater (and
    the Tauri builds' before it) downloads, checks and runs.

    The installer goes to Program Files\NeuroSkill (where the Tauri builds
    were), closes a running app, removes what the Tauri builds left there
    (skill.exe, the skill-daemon service and executable, the old Run key),
    and makes Start-menu and desktop shortcuts and the uninstall entry.
    Silent (/S) it installs without pages; /RELAUNCH then starts the app,
    as the updater asks.
.PARAMETER Target
    The Rust target triple the folder was built for.
#>
param(
    [string]$Target = "x86_64-pc-windows-msvc"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent (Split-Path -Parent $MyInvocation.MyCommand.Path)
$Conf = Get-Content (Join-Path $Root "app/app.json") -Raw | ConvertFrom-Json
$ProductName = $Conf.productName
$Exe = "$($Conf.executable).exe"
$Version = (Get-Content (Join-Path $Root "VERSION") -TotalCount 1).Trim()

# VIProductVersion must be four numbers: "0.1.4" -> 0.1.4.0, "0.1.4-rc.2" -> 0.1.4.2.
if ($Version -match '^(\d+\.\d+\.\d+)(?:-[A-Za-z]+\.(\d+))?') {
    $VIVersion = "$($Matches[1]).$(if ($Matches[2]) { $Matches[2] } else { '0' })"
} else {
    $VIVersion = "0.0.0.0"
}

$Release = Join-Path $Root "target/$Target/release"
$Folder = Join-Path $Release "bundle/native/$ProductName"
if (-not (Test-Path (Join-Path $Folder $Exe))) {
    throw "$Folder\$Exe not found: run cargo xtask assemble first"
}
$OutDir = Join-Path $Release "bundle/nsis"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$Arch = if ($Target.StartsWith("aarch64")) { "arm64" } else { "x64" }
$Installer = Join-Path $OutDir "${ProductName}_${Version}_${Arch}-setup.exe"
$Icon = Join-Path $Root "app/icons/icon.ico"
$License = Join-Path $Root "LICENSE"
$Key = "Software\Microsoft\Windows\CurrentVersion\Uninstall\$ProductName"
# Windows or Linux (release CI packages on Linux): the host's separator for the
# files makensis reads, and its option prefix (`-` only, off Windows).
$FolderGlob = Join-Path $Folder "*"
$Opt = if ([IO.Path]::DirectorySeparatorChar -eq '\') { "/" } else { "-" }

$nsi = @"
Unicode true
!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

Name "$ProductName"
OutFile "$Installer"
InstallDir "`$PROGRAMFILES64\$ProductName"
InstallDirRegKey HKLM "Software\$ProductName" "InstallDir"
RequestExecutionLevel admin
SetCompressor /SOLID lzma

!define MUI_ICON "$Icon"
!define MUI_UNICON "$Icon"
!define MUI_ABORTWARNING
; The installer runs elevated: start the app through Explorer, as the user.
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "Launch $ProductName"
!define MUI_FINISHPAGE_RUN_FUNCTION LaunchAsUser

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "$License"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

VIProductVersion "$VIVersion"
VIAddVersionKey "ProductName" "$ProductName"
VIAddVersionKey "ProductVersion" "$Version"
VIAddVersionKey "FileVersion" "$Version"
VIAddVersionKey "LegalCopyright" "GPL-3.0-only"
VIAddVersionKey "FileDescription" "$ProductName Installer"

Function LaunchAsUser
  Exec '"`$WINDIR\explorer.exe" "`$INSTDIR\$Exe"'
FunctionEnd

; Close the app (this one, or a Tauri build and its daemon) before copying.
!macro CloseApp
  nsExec::ExecToLog 'taskkill /F /IM $Exe'
  nsExec::ExecToLog 'taskkill /F /IM skill.exe'
  nsExec::ExecToLog 'taskkill /F /IM skill-daemon.exe'
  Sleep 500
!macroend

Section "$ProductName (required)"
  SectionIn RO
  !insertmacro CloseApp
  ; The Tauri builds' separate daemon: its service, its files, its Run key.
  nsExec::ExecToLog 'sc.exe stop com.skill.daemon'
  nsExec::ExecToLog 'sc.exe delete com.skill.daemon'
  Delete "`$INSTDIR\skill.exe"
  Delete "`$INSTDIR\skill-daemon.exe"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "skill"

  SetOutPath "`$INSTDIR"
  File /r "$FolderGlob"
  File "/oname=icon.ico" "$Icon"
  WriteUninstaller "`$INSTDIR\uninstall.exe"

  CreateDirectory "`$SMPROGRAMS\$ProductName"
  CreateShortCut "`$SMPROGRAMS\$ProductName\$ProductName.lnk" "`$INSTDIR\$Exe" "" "`$INSTDIR\icon.ico"
  CreateShortCut "`$SMPROGRAMS\$ProductName\Uninstall.lnk" "`$INSTDIR\uninstall.exe"
  CreateShortCut "`$DESKTOP\$ProductName.lnk" "`$INSTDIR\$Exe" "" "`$INSTDIR\icon.ico"

  WriteRegStr HKLM "Software\$ProductName" "InstallDir" "`$INSTDIR"
  WriteRegStr HKLM "$Key" "DisplayName" "$ProductName"
  WriteRegStr HKLM "$Key" "DisplayVersion" "$Version"
  WriteRegStr HKLM "$Key" "Publisher" "NeuroSkill"
  WriteRegStr HKLM "$Key" "DisplayIcon" "`$INSTDIR\icon.ico"
  WriteRegStr HKLM "$Key" "InstallLocation" "`$INSTDIR"
  WriteRegStr HKLM "$Key" "UninstallString" '"`$INSTDIR\uninstall.exe"'
  WriteRegStr HKLM "$Key" "QuietUninstallString" '"`$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKLM "$Key" "NoModify" 1
  WriteRegDWORD HKLM "$Key" "NoRepair" 1
  `${GetSize} "`$INSTDIR" "/S=0K" `$0 `$1 `$2
  WriteRegDWORD HKLM "$Key" "EstimatedSize" `$0

  ; An update (silent, /RELAUNCH): start the new app.
  `${GetParameters} `$R0
  ClearErrors
  `${GetOptions} `$R0 "/RELAUNCH" `$R1
  `${IfNot} `${Errors}
    Call LaunchAsUser
  `${EndIf}
SectionEnd

Section "Uninstall"
  !insertmacro CloseApp
  RMDir /r "`$INSTDIR"
  RMDir /r "`$SMPROGRAMS\$ProductName"
  Delete "`$DESKTOP\$ProductName.lnk"
  DeleteRegKey HKLM "$Key"
  DeleteRegKey HKLM "Software\$ProductName"
SectionEnd
"@

$nsiPath = Join-Path $OutDir "installer.nsi"
# makensis reads a BOM'd UTF-8 file as Unicode.
[IO.File]::WriteAllText($nsiPath, $nsi, (New-Object System.Text.UTF8Encoding($true)))

$makensis = (Get-Command makensis -ErrorAction SilentlyContinue).Source
if (-not $makensis) {
    $makensis = @("${env:ProgramFiles(x86)}\NSIS\makensis.exe", "$env:ProgramFiles\NSIS\makensis.exe") |
        Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $makensis) { throw "makensis not found (install NSIS)" }
& $makensis "${Opt}V2" $nsiPath
if ($LASTEXITCODE -ne 0) { throw "makensis failed ($LASTEXITCODE)" }
Write-Host "installer=$Installer"
if ($env:GITHUB_OUTPUT) {
    "installer=$Installer" | Out-File -FilePath $env:GITHUB_OUTPUT -Append -Encoding utf8
}
