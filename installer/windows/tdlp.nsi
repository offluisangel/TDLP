Unicode true

!ifndef TDLP_EXE
  !error "Pass -DTDLP_EXE=<path to the Windows release executable>."
!endif
!ifndef TDLP_SETUP
  !error "Pass -DTDLP_SETUP=<path for the resulting installer>."
!endif
!ifndef TDLP_VERSION
  !error "Pass -DTDLP_VERSION=<release version>."
!endif

!include "MUI2.nsh"

Name "TDLP ${TDLP_VERSION}"
OutFile "${TDLP_SETUP}"
InstallDir "$LOCALAPPDATA\Programs\TDLP"
RequestExecutionLevel user
ShowInstDetails show
ShowUninstDetails show

!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\TDLP"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
  SetRegView 64
  ReadRegStr $0 HKCU "${UNINSTALL_KEY}" "InstallLocation"
  StrCmp $0 "" done
  ; An existing per-user installation owns the only shortcut and uninstall entry.
  StrCpy $INSTDIR $0
  done:
  ClearErrors
FunctionEnd

Section "TDLP"
  SetShellVarContext current
  SetRegView 64
  SetOutPath "$INSTDIR"
  File /oname=twitch-dlp-ui.exe "${TDLP_EXE}"
  File "..\..\LICENSE"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortCut "$SMPROGRAMS\TDLP.lnk" "$INSTDIR\twitch-dlp-ui.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "TDLP"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${TDLP_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\twitch-dlp-ui.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '$\"$INSTDIR\uninstall.exe$\"'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  SetRegView 64
  IfFileExists "$INSTDIR\twitch-dlp-ui.exe" 0 remove_other_files
  ClearErrors
  Delete "$INSTDIR\twitch-dlp-ui.exe"
  IfErrors in_use
  remove_other_files:
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  ReadRegStr $0 HKCU "${UNINSTALL_KEY}" "InstallLocation"
  StrCmp $0 $INSTDIR 0 done
  Delete "$SMPROGRAMS\TDLP.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  done:
  ClearErrors
  Goto finish
  in_use:
  SetErrorLevel 1
  Abort "Close TDLP and run uninstall again."
  finish:
SectionEnd
