; The Ragon desktop app's Windows installer (DESKTOP_PARITY Phase 3 item 12): NSIS, per
; user (no administrator, as install.ps1), unsigned like the rest of the Windows preview. It installs
; the packaged app (Forge's out\Ragon-win32-<arch>) under %LOCALAPPDATA%\Programs\Ragon\App,
; beside install.ps1's bin, adds a Start menu entry and the uninstaller Windows lists in Apps.
; Built by windows.yml:
;   makensis /DVERSION=0.9.0 /DARCH=arm64 /DSOURCE=<packaged app folder> /DOUTFILE=<installer.exe> installer.nsi
; VERSION may carry a pre-release part (0.9.0-rc.1); Windows' file version takes four numbers only,
; so it is made from NUMERIC_VERSION (0.9.0.0, or 0.9.8.1 for a patch release of a release), which
; defaults to VERSION with a fourth number 0.

!include "MUI2.nsh"
!include "FileFunc.nsh"

!ifndef VERSION
  !error "VERSION is required"
!endif
!ifndef ARCH
  !error "ARCH is required"
!endif
!ifndef SOURCE
  !error "SOURCE (the packaged app's folder) is required"
!endif
!ifndef NUMERIC_VERSION
  !define NUMERIC_VERSION "${VERSION}.0"
!endif
!ifndef OUTFILE
  !define OUTFILE "Ragon-Setup-${VERSION}-${ARCH}.exe"
!endif

!define PRODUCT "Ragon"
!define EXE "Ragon.exe"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Ragon"

Name "${PRODUCT}"
OutFile "${OUTFILE}"
Unicode true
RequestExecutionLevel user
; Drawn at the display's scaling, not stretched from 96 DPI (blurred text at 150 %).
ManifestDPIAware true
InstallDir "$LOCALAPPDATA\Programs\Ragon\App"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
SetCompressor /SOLID lzma
VIProductVersion "${NUMERIC_VERSION}"
VIAddVersionKey "ProductName" "${PRODUCT}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${NUMERIC_VERSION}"
VIAddVersionKey "FileDescription" "${PRODUCT} desktop app installer"
VIAddVersionKey "CompanyName" "Dreamference"
VIAddVersionKey "LegalCopyright" "Copyright (C) 2026 Dreamference contributors. AGPL-3.0-or-later."

!define MUI_ICON "${SOURCE}\..\..\resources\icon.ico"
!define MUI_UNICON "${SOURCE}\..\..\resources\icon.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${EXE}"
; No folder page: the app always goes in the one per-user place, which the install empties first
; (a chosen folder could be one that holds other things).
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
; The app's data (%LOCALAPPDATA%\dev.dreamference.ragon: the window state, the preferences,
; Chromium's profile) and ragon's (%USERPROFILE%\.ragon: threads, settings) are the user's, kept
; for a reinstall; the confirmation page and the log say so, and where they are.
!define MUI_UNCONFIRMPAGE_TEXT_TOP "${PRODUCT} will be removed from your computer. Your data stays: the app's in %LOCALAPPDATA%\dev.dreamference.ragon, your threads and settings in %USERPROFILE%\.ragon. Delete those folders yourself to remove it too."
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; The uninstaller closes the running app. A running app holds its files (Ragon.exe and its helpers, the bundled ragon.exe serving it), and
; Windows refuses to delete a file in use: RMDir /r then leaves part of the old app behind, without an
; error. So the folder is moved aside whole first, which succeeds only once nothing in it is in use, and
; then deleted. The app is asked to close (taskkill without /F closes its windows; it quits when the
; last one closes, stopping its ragon.exe); after 10 s whatever still runs from the folder, and only
; from it (never the ragon.exe install.ps1 put in ..\bin, which a terminal may be running), is ended;
; after 10 s more the install stops with a message (exit code 2 when silent) instead of mixing two
; versions. Retrying also outlasts a scanner holding a new file for a moment.
; A folder without the app in it is never touched: $0 is "moved" when $INSTDIR is now $INSTDIR.old.
!macro FREE_APP_FOLDER UN
Function ${UN}FreeAppFolder
  StrCpy $0 "absent"
  IfFileExists "$INSTDIR\${EXE}" 0 free_done
  ; The installer's own working folder must not be inside the one it moves.
  SetOutPath "$TEMP"
  ; What an earlier run could not finish deleting.
  RMDir /r "$INSTDIR.old"
  nsExec::Exec '"$SYSDIR\taskkill.exe" /im "${EXE}"'
  Pop $1
  StrCpy $2 0
  free_try:
    ClearErrors
    Rename "$INSTDIR" "$INSTDIR.old"
    IfErrors 0 free_moved
    IntOp $2 $2 + 1
    IntCmp $2 20 free_force
    IntCmp $2 40 free_failed
    Sleep 500
    Goto free_try
  free_force:
    DetailPrint "${PRODUCT} did not close; ending what still runs from $INSTDIR."
    ; By path, through the environment (a user name with a quote in it stays data); WMI gives every
    ; process's path whatever its architecture, which a 32-bit installer's Get-Process would not.
    System::Call 'kernel32::SetEnvironmentVariable(t "RAGON_APP_FOLDER", t "$INSTDIR") i .r1'
    nsExec::Exec '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "$$folder = $$env:RAGON_APP_FOLDER.TrimEnd([char]92) + [char]92; Get-CimInstance Win32_Process | Where-Object { $$_.ExecutablePath -and $$_.ExecutablePath.StartsWith($$folder, [StringComparison]::OrdinalIgnoreCase) } | ForEach-Object { Stop-Process -Id $$_.ProcessId -Force -ErrorAction SilentlyContinue }"'
    Pop $1
    Sleep 500
    Goto free_try
  free_failed:
    DetailPrint "Files in $INSTDIR are still in use."
    MessageBox MB_OK|MB_ICONSTOP "${PRODUCT} is still running, or another program is using its files in $INSTDIR. Close it, then run this again." /SD IDOK
    Abort "Files in $INSTDIR are still in use."
  free_moved:
    StrCpy $0 "moved"
  free_done:
FunctionEnd
!macroend
!insertmacro FREE_APP_FOLDER "un."

Section "Install"
  SetShellVarContext current
  ; Check the executable path again in setup, including when setup is invoked directly.
  System::Call 'kernel32::SetEnvironmentVariable(t "RAGON_APP_FOLDER", t "$INSTDIR") i .r1'
  nsExec::Exec '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "$$ErrorActionPreference = $\'Stop$\'; $$prefix = [IO.Path]::GetFullPath($$env:RAGON_APP_FOLDER).TrimEnd([char]92) + [char]92; if (Get-CimInstance Win32_Process | Where-Object { $$_.ExecutablePath -and $$_.ExecutablePath.StartsWith($$prefix, [StringComparison]::OrdinalIgnoreCase) } | Select-Object -First 1) { exit 20 }"'
  Pop $0
  StrCmp $0 "20" install_deferred
  StrCmp $0 "0" 0 install_probe_failed
  StrCpy $3 ""
  IfFileExists "$INSTDIR\${EXE}" 0 install_files
  SetOutPath "$TEMP"
  ${GetParent} "$INSTDIR" $2
  ClearErrors
  GetTempFileName $3 "$2"
  IfErrors install_probe_failed
  Delete "$3"
  IfErrors install_probe_failed
  Rename "$INSTDIR" "$3"
  IfErrors install_deferred
  Goto install_files
  install_probe_failed:
    SetErrorLevel 1
    Abort "Desktop app process check failed."
  install_deferred:
    SetErrorLevel 20
    MessageBox MB_OK|MB_ICONINFORMATION "Close Ragon and rerun the installer." /SD IDOK
    Quit
  install_files:
  SetOutPath "$INSTDIR"
  File /r "${SOURCE}\*.*"
  WriteUninstaller "$INSTDIR\Uninstall Ragon.exe"
  StrCmp $3 "" +3
    RMDir /r "$3"
    RMDir /r "$INSTDIR.old"
  CreateShortCut "$SMPROGRAMS\${PRODUCT}.lnk" "$INSTDIR\${EXE}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${PRODUCT}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Dreamference"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${EXE}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\Uninstall Ragon.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall Ragon.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  ; The CA of each node already pinned (~\.ragon\nodes\<id>\ca.pem, written by ragon at first
  ; contact) goes into the current user's trust store, never the machine's (AUTH spec 6).
  FindFirst $1 $2 "$PROFILE\.ragon\nodes\*"
  ca_next:
    StrCmp $2 "" ca_done
    IfFileExists "$PROFILE\.ragon\nodes\$2\ca.pem" 0 ca_skip
      nsExec::Exec '"$SYSDIR\certutil.exe" -user -addstore Root "$PROFILE\.ragon\nodes\$2\ca.pem"'
    ca_skip:
    FindNext $1 $2
    Goto ca_next
  ca_done:
  FindClose $1
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  Call un.FreeAppFolder
  Delete "$SMPROGRAMS\${PRODUCT}.lnk"
  StrCmp $0 "moved" 0 remove_in_place
    RMDir /r "$INSTDIR.old"
    Goto removed
  remove_in_place:
    RMDir /r "$INSTDIR"
  removed:
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  ; The links the app registered for itself (ragon://, ragon://) go with it; ~\.ragon stays.
  DeleteRegKey HKCU "Software\Classes\ragon"
  DeleteRegKey HKCU "Software\Classes\ragon"
  DetailPrint "Kept your data: $LOCALAPPDATA\dev.dreamference.ragon (the app) and $PROFILE\.ragon (threads, settings)."
SectionEnd
