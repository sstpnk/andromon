Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"

Name "Andromon Host"
OutFile "${OUTPUT_FILE}"
InstallDir "$PROGRAMFILES64\Andromon"
!ifdef PORTABLE_TEST
RequestExecutionLevel user
!else
RequestExecutionLevel admin
!endif
SetCompressor /SOLID lzma
VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=1033 "ProductName" "Andromon Host"
VIAddVersionKey /LANG=1033 "FileDescription" "Andromon Host Setup"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Andromon contributors"

Var Portable
!define MUI_ABORTWARNING
!define MUI_ICON "${APP_ICON}"
!define MUI_UNICON "${APP_ICON}"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${STAGE}\LICENSE.txt"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Russian"
!insertmacro MUI_LANGUAGE "English"

LangString InstallFailure ${LANG_RUSSIAN} "Не удалось настроить драйвер или брандмауэр. Подробности в журнале установки."
LangString InstallFailure ${LANG_ENGLISH} "Driver or firewall setup failed. See the installation log for details."
LangString RemoveDriverNote ${LANG_RUSSIAN} "Общий Virtual Display Driver и настройки пользователя сохранены."
LangString RemoveDriverNote ${LANG_ENGLISH} "The shared Virtual Display Driver and user settings were preserved."
LangString CloseHost ${LANG_RUSSIAN} "Закройте запущенный Andromon Host и повторите установку или удаление."
LangString CloseHost ${LANG_ENGLISH} "Close the running Andromon Host and retry installation or removal."
LangString AutostartSection ${LANG_RUSSIAN} "Запускать при входе в Windows"
LangString AutostartSection ${LANG_ENGLISH} "Start when signing in to Windows"
LangString UsbResetFailure ${LANG_RUSSIAN} "Не удалось вернуть настройки USB. Подключите планшет и выполните в хосте USB → Отменить настройку USB, затем повторите удаление."
LangString UsbResetFailure ${LANG_ENGLISH} "USB settings could not be restored. Connect the tablet, use USB → Reset USB setup in the host, then retry uninstalling."

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "Andromon Host requires 64-bit Windows."
    Abort
  ${EndIf}
  SetRegView 64
  SetShellVarContext all
  StrCpy $Portable "0"
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/PORTABLE" $R1
  ${IfNot} ${Errors}
    StrCpy $Portable "1"
  ${EndIf}
FunctionEnd

Function CheckHostClosed
  IfFileExists "$INSTDIR\andromon-host.exe" 0 check_done
  ClearErrors
  FileOpen $0 "$INSTDIR\andromon-host.exe" a
  ${If} ${Errors}
    IfSilent +2
    MessageBox MB_ICONSTOP "$(CloseHost)"
    SetErrorLevel 1
    Abort
  ${EndIf}
  FileClose $0
  check_done:
FunctionEnd

Section "Andromon Host" MainSection
  SectionIn RO
  Call CheckHostClosed
  SetOutPath "$INSTDIR"
  File /r "${STAGE}\*"
  ${If} $Portable == "1"
    Goto install_done
  ${EndIf}
  nsExec::ExecToLog '"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\install-vdd.ps1" -DriverDirectory "$INSTDIR\driver" -ResultPath "$INSTDIR\driver-install-result.json"'
  Pop $0
  ${If} $0 == 3010
    SetRebootFlag true
  ${ElseIf} $0 != 0
    IfSilent +2
    MessageBox MB_ICONSTOP "$(InstallFailure)"
    SetErrorLevel 1
    Abort
  ${EndIf}
  nsExec::ExecToLog '"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\configure-firewall.ps1" -ExecutablePath "$INSTDIR\andromon-host.exe"'
  Pop $0
  ${If} $0 != 0
    IfSilent +2
    MessageBox MB_ICONSTOP "$(InstallFailure)"
    SetErrorLevel 1
    Abort
  ${EndIf}
  CreateDirectory "$SMPROGRAMS\Andromon"
  CreateShortcut "$SMPROGRAMS\Andromon\Andromon Host.lnk" "$INSTDIR\andromon-host.exe"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Andromon" "DisplayName" "Andromon Host"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Andromon" "DisplayIcon" "$INSTDIR\andromon-host.exe,0"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Andromon" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Andromon" "Publisher" "Andromon contributors"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Andromon" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Andromon" "UninstallString" '$\"$INSTDIR\Uninstall.exe$\"'
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Andromon" "NoModify" 1
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Andromon" "NoRepair" 1
  install_done:
SectionEnd

Section /o "$(AutostartSection)" Autostart
  ${If} $Portable == "0"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Run" "Andromon" '$\"$INSTDIR\andromon-host.exe$\" tray'
  ${EndIf}
SectionEnd

Section "Uninstall"
  SetRegView 64
  SetShellVarContext all
  IfFileExists "$INSTDIR\andromon-host.exe" 0 uninstall_start
  ClearErrors
  FileOpen $0 "$INSTDIR\andromon-host.exe" a
  ${If} ${Errors}
    IfSilent +2
    MessageBox MB_ICONSTOP "$(CloseHost)"
    SetErrorLevel 1
    Abort
  ${EndIf}
  FileClose $0
  uninstall_start:
  nsExec::ExecToLog '"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\configure-usb.ps1" -ExecutablePath "$INSTDIR\andromon-host.exe" -ResultPath "$TEMP\andromon-usb-uninstall.json" -Remove'
  Pop $0
  ${If} $0 != 0
    IfSilent +2
    MessageBox MB_ICONSTOP "$(UsbResetFailure)"
    SetErrorLevel 1
    Abort
  ${EndIf}
  nsExec::ExecToLog '"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\configure-firewall.ps1" -ExecutablePath "$INSTDIR\andromon-host.exe" -Remove'
  Pop $0
  ${If} $0 != 0
    IfSilent +2
    MessageBox MB_ICONSTOP "$(InstallFailure)"
    SetErrorLevel 1
    Abort
  ${EndIf}
  Delete "$SMPROGRAMS\Andromon\Andromon Host.lnk"
  RMDir "$SMPROGRAMS\Andromon"
  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Andromon"
  DeleteRegValue HKLM "Software\Microsoft\Windows\CurrentVersion\Run" "Andromon"
  Delete "$INSTDIR\andromon-host.exe"
  Delete "$INSTDIR\install-vdd.ps1"
  Delete "$INSTDIR\configure-firewall.ps1"
  Delete "$INSTDIR\configure-usb.ps1"
  Delete "$INSTDIR\configure-tablet-modes.ps1"
  Delete "$INSTDIR\display-layout.ps1"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\LICENSE-vdd.txt"
  Delete "$INSTDIR\THIRD_PARTY_NOTICES.txt"
  Delete "$INSTDIR\driver-install-result.json"
  Delete "$INSTDIR\tablet-modes-result.json"
  Delete "$INSTDIR\driver\MttVDD.inf"
  Delete "$INSTDIR\driver\MttVDD.dll"
  Delete "$INSTDIR\driver\MttVDD.cat"
  Delete "$INSTDIR\driver\vdd_settings.xml"
  RMDir "$INSTDIR\driver"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DetailPrint "$(RemoveDriverNote)"
SectionEnd
