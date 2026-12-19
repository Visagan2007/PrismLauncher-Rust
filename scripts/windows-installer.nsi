Unicode true
RequestExecutionLevel user
!include "MUI2.nsh"

!define APP_NAME "Prism Launcher (Rust)"
!define EXE_NAME "PrismLauncher-Rust.exe"
!define UNINSTALLER "Uninstall Prism Launcher Rust.exe"
!define APP_KEY "Software\PrismLauncherRust"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\PrismLauncherRust"
!define PACK_PROGID "PrismLauncherRust.InstanceArchive"
!define LINK_PROGID "PrismLauncherRust.InstallLink"
!define SHORTCUT "${APP_NAME}.lnk"
Var UpdateExtract

Name "${APP_NAME}"
OutFile "${INSTALLER_PATH}"
InstallDir "$LOCALAPPDATA\Programs\PrismLauncher-Rust"
InstallDirRegKey HKCU "${APP_KEY}" "InstallLocation"
ShowInstDetails show
ShowUninstDetails show
SetCompressor /SOLID lzma

!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
  SetShellVarContext current
  StrCpy $UpdateExtract "0"
  ReadEnvStr $R0 "PRISM_PACKAGE_UPDATE_MODE"
  StrCmp $R0 "extract" 0 update_init_done
  ReadEnvStr $R1 "PRISM_PACKAGE_UPDATE_TARGET"
  StrCmp $R1 "" update_init_error
  StrCmp $R1 "$INSTDIR" 0 update_init_error
  StrCpy $UpdateExtract "1"
  Goto update_init_done
update_init_error:
  SetErrorLevel 1
  Abort "Invalid launcher update staging folder."
update_init_done:
  ClearErrors
FunctionEnd

Function un.onInit
  SetShellVarContext current
FunctionEnd

Section "${APP_NAME}" SEC_MAIN
  SectionIn RO
  ClearErrors
  SetOutPath "$INSTDIR"
  File /oname=${EXE_NAME} "${LAUNCHER_PATH}"
  File "${PACKAGE_ROOT}\LICENSE"
  File "${PACKAGE_ROOT}\UPSTREAM-NOTICES.md"
  WriteUninstaller "$INSTDIR\${UNINSTALLER}"
  IfErrors install_failed
  StrCmp $UpdateExtract "1" install_done
  CreateDirectory "$SMPROGRAMS\${APP_NAME}"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\${SHORTCUT}" "$INSTDIR\${EXE_NAME}"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}\Uninstall.lnk" "$INSTDIR\${UNINSTALLER}"
  IfErrors install_failed

  ClearErrors
  WriteRegStr HKCU "${APP_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${EXE_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" "$\"$INSTDIR\${UNINSTALLER}$\""
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" "$\"$INSTDIR\${UNINSTALLER}$\" /S"
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1

  WriteRegStr HKCU "Software\Classes\${PACK_PROGID}" "" "Prism instance archive"
  WriteRegStr HKCU "Software\Classes\${PACK_PROGID}\DefaultIcon" "" "$\"$INSTDIR\${EXE_NAME}$\",0"
  WriteRegStr HKCU "Software\Classes\${PACK_PROGID}\shell\open\command" "" "$\"$INSTDIR\${EXE_NAME}$\" --open-archive $\"%1$\""
  WriteRegStr HKCU "Software\Classes\.mrpack\OpenWithProgids" "${PACK_PROGID}" ""
  WriteRegStr HKCU "Software\Classes\.zip\OpenWithProgids" "${PACK_PROGID}" ""

  WriteRegStr HKCU "Software\Classes\${LINK_PROGID}" "" "URL:Prism modpack install link"
  WriteRegStr HKCU "Software\Classes\${LINK_PROGID}" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\${LINK_PROGID}\shell\open\command" "" "$\"$INSTDIR\${EXE_NAME}$\" --open-archive $\"%1$\""
  WriteRegStr HKCU "Software\Classes\prism-rust" "" "URL:Prism Launcher (Rust)"
  WriteRegStr HKCU "Software\Classes\prism-rust" "URL Protocol" ""
  WriteRegStr HKCU "Software\Classes\prism-rust\shell\open\command" "" "$\"$INSTDIR\${EXE_NAME}$\" --open-archive $\"%1$\""

  WriteRegStr HKCU "${APP_KEY}\Capabilities" "ApplicationName" "${APP_NAME}"
  WriteRegStr HKCU "${APP_KEY}\Capabilities" "ApplicationDescription" "Opens Prism instance archives and modpack install links."
  WriteRegStr HKCU "${APP_KEY}\Capabilities\FileAssociations" ".mrpack" "${PACK_PROGID}"
  WriteRegStr HKCU "${APP_KEY}\Capabilities\FileAssociations" ".zip" "${PACK_PROGID}"
  WriteRegStr HKCU "${APP_KEY}\Capabilities\URLAssociations" "prism-rust" "${LINK_PROGID}"
  WriteRegStr HKCU "${APP_KEY}\Capabilities\URLAssociations" "prismlauncher" "${LINK_PROGID}"
  WriteRegStr HKCU "${APP_KEY}\Capabilities\URLAssociations" "modrinth" "${LINK_PROGID}"
  WriteRegStr HKCU "${APP_KEY}\Capabilities\URLAssociations" "curseforge" "${LINK_PROGID}"
  WriteRegStr HKCU "Software\RegisteredApplications" "${APP_NAME}" "${APP_KEY}\Capabilities"
  IfErrors install_failed
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
  Goto install_done

install_failed:
  SetErrorLevel 1
  Abort "Prism Launcher (Rust) could not finish installing. Close any running copy and try again."
install_done:
SectionEnd

Section /o "Desktop shortcut" SEC_DESKTOP
  StrCmp $UpdateExtract "1" desktop_done
  SetOutPath "$INSTDIR"
  ClearErrors
  CreateShortcut "$DESKTOP\${SHORTCUT}" "$INSTDIR\${EXE_NAME}"
  IfErrors 0 desktop_done
  SetErrorLevel 1
  Abort "The desktop shortcut could not be created."
desktop_done:
SectionEnd

Section "Uninstall"
  ClearErrors
  Delete "$INSTDIR\${EXE_NAME}"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\UPSTREAM-NOTICES.md"
  IfErrors uninstall_failed

  ReadRegStr $0 HKCU "${APP_KEY}" "InstallLocation"
  StrCmp $0 "$INSTDIR" 0 remove_uninstaller
  ClearErrors
  Delete "$DESKTOP\${SHORTCUT}"
  Delete "$SMPROGRAMS\${APP_NAME}\${SHORTCUT}"
  Delete "$SMPROGRAMS\${APP_NAME}\Uninstall.lnk"
  RMDir "$SMPROGRAMS\${APP_NAME}"
  DeleteRegValue HKCU "Software\Classes\.mrpack\OpenWithProgids" "${PACK_PROGID}"
  DeleteRegValue HKCU "Software\Classes\.zip\OpenWithProgids" "${PACK_PROGID}"
  DeleteRegKey HKCU "Software\Classes\${PACK_PROGID}"
  DeleteRegKey HKCU "Software\Classes\${LINK_PROGID}"
  ReadRegStr $0 HKCU "Software\Classes\prism-rust\shell\open\command" ""
  StrCmp $0 "$\"$INSTDIR\${EXE_NAME}$\" --open-archive $\"%1$\"" 0 +2
  DeleteRegKey HKCU "Software\Classes\prism-rust"
  DeleteRegValue HKCU "Software\RegisteredApplications" "${APP_NAME}"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "${APP_KEY}"
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'

remove_uninstaller:
  ClearErrors
  Delete "$INSTDIR\${UNINSTALLER}"
  IfErrors uninstall_failed
  RMDir "$INSTDIR"
  SetErrorLevel 0
  Goto uninstall_done

uninstall_failed:
  SetErrorLevel 1
  Abort "Prism Launcher (Rust) could not finish uninstalling. Close any running copy and try again."
uninstall_done:
SectionEnd
