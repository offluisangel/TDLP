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
  Delete "$SMPROGRAMS\TDLP.lnk"
  Delete "$INSTDIR\twitch-dlp-ui.exe"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
