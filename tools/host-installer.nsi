Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "FileFunc.nsh"
!include "x64.nsh"
!include "nsDialogs.nsh"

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
Var TrustApproved
Var TrustCheckbox
!define MUI_ABORTWARNING
!define MUI_ICON "${APP_ICON}"
!define MUI_UNICON "${APP_ICON}"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${STAGE}\LICENSE.txt"
!insertmacro MUI_PAGE_COMPONENTS
Page custom PublisherTrustPage PublisherTrustLeave
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Russian"
!insertmacro MUI_LANGUAGE "English"

LangString InstallFailure ${LANG_RUSSIAN} "Не удалось настроить драйвер или брандмауэр. Подробности в журнале установки."
LangString InstallFailure ${LANG_ENGLISH} "Driver or firewall setup failed. See the installation log for details."
LangString TrustTitle ${LANG_RUSSIAN} "Доверие издателю драйвера"
LangString TrustTitle ${LANG_ENGLISH} "Driver publisher trust"
LangString TrustText ${LANG_RUSSIAN} "SudoVDA использует самоподписанный сертификат sudovda@su.mk. Это не подпись Microsoft WHQL.$\r$\n$\r$\nДля установки Windows требуется добавить именно этот сертификат подписи кода в доверенные корневые сертификаты и доверенные издатели этого ПК.$\r$\n$\r$\nСертификат и общий драйвер сохраняются после удаления Andromon.$\r$\n$\r$\nSHA-256 сертификата:$\r$\n6ACCDCD519F6179D967DB4EAA20ECF25A732BA30E87F4CFFEBc768B2C13C9007"
LangString TrustText ${LANG_ENGLISH} "SudoVDA uses the self-signed certificate sudovda@su.mk. This is not a Microsoft WHQL signature.$\r$\n$\r$\nInstallation requires adding this exact code-signing certificate to this PC's Trusted Root and Trusted Publishers stores.$\r$\n$\r$\nThe certificate and shared driver remain after uninstalling Andromon.$\r$\n$\r$\nCertificate SHA-256:$\r$\n6ACCDCD519F6179D967DB4EAA20ECF25A732BA30E87F4CFFEBc768B2C13C9007"
LangString TrustCheckboxText ${LANG_RUSSIAN} "Разрешаю доверие этому сертификату для установки SudoVDA"
LangString TrustCheckboxText ${LANG_ENGLISH} "I approve trust in this certificate to install SudoVDA"
LangString TrustRequired ${LANG_RUSSIAN} "Для установки SudoVDA нужно явное согласие на доверие издателю. Сертификаты не изменены."
LangString TrustRequired ${LANG_ENGLISH} "Explicit publisher-trust approval is required to install SudoVDA. Certificates have not been changed."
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
  StrCpy $TrustApproved "0"
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/PORTABLE" $R1
  ${IfNot} ${Errors}
    StrCpy $Portable "1"
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/TRUSTSUDOVDA" $R1
  ${IfNot} ${Errors}
    StrCpy $TrustApproved "1"
  ${EndIf}
FunctionEnd

Function PublisherTrustPage
  ${If} $Portable == "1"
    Abort
  ${EndIf}
  nsExec::ExecToStack '"$SYSDIR\certutil.exe" -store Root 3C918FC73525AD8B1521B6DB26B71F694277CC49'
  Pop $0
  Pop $1
  nsExec::ExecToStack '"$SYSDIR\certutil.exe" -store TrustedPublisher 3C918FC73525AD8B1521B6DB26B71F694277CC49'
  Pop $2
  Pop $1
  ${If} $0 == 0
  ${AndIf} $2 == 0
    Abort
  ${EndIf}
  !insertmacro MUI_HEADER_TEXT "$(TrustTitle)" "SudoVDA · sudovda@su.mk"
  nsDialogs::Create 1018
  Pop $0
  ${NSD_CreateLabel} 0 0 100% 125u "$(TrustText)"
  Pop $0
  ${NSD_CreateCheckbox} 0 128u 100% 30u "$(TrustCheckboxText)"
  Pop $TrustCheckbox
  ${If} $TrustApproved == "1"
    ${NSD_Check} $TrustCheckbox
  ${EndIf}
  nsDialogs::Show
FunctionEnd

Function PublisherTrustLeave
  ${NSD_GetState} $TrustCheckbox $0
  ${If} $0 != ${BST_CHECKED}
    MessageBox MB_ICONINFORMATION "$(TrustRequired)"
    Abort
  ${EndIf}
  StrCpy $TrustApproved "1"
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
  StrCpy $R0 ""
  ${If} $TrustApproved == "1"
    StrCpy $R0 "-ApprovePublisherTrust"
  ${EndIf}
  nsExec::ExecToLog '"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\install-hotplug-vdd.ps1" -MigrateLegacy $R0 -DriverDirectory "$INSTDIR\driver" -ResultPath "$INSTDIR\driver-install-result.json"'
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
  Delete "$INSTDIR\install-hotplug-vdd.ps1"
  Delete "$INSTDIR\switch-hotplug-vdd.ps1"
  Delete "$INSTDIR\configure-firewall.ps1"
  Delete "$INSTDIR\configure-usb.ps1"
  Delete "$INSTDIR\configure-tablet-modes.ps1"
  Delete "$INSTDIR\display-layout.ps1"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\LICENSE-vdd.txt"
  Delete "$INSTDIR\LICENSE-sudovda.txt"
  Delete "$INSTDIR\THIRD_PARTY_NOTICES.txt"
  Delete "$INSTDIR\driver-install-result.json"
  Delete "$INSTDIR\tablet-modes-result.json"
  Delete "$INSTDIR\driver\MttVDD.inf"
  Delete "$INSTDIR\driver\MttVDD.dll"
  Delete "$INSTDIR\driver\MttVDD.cat"
  Delete "$INSTDIR\driver\vdd_settings.xml"
  Delete "$INSTDIR\driver\SudoVDA.inf"
  Delete "$INSTDIR\driver\SudoVDA.dll"
  Delete "$INSTDIR\driver\sudovda.cat"
  Delete "$INSTDIR\driver\sudovda.cer"
  RMDir "$INSTDIR\driver"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DetailPrint "$(RemoveDriverNote)"
SectionEnd
