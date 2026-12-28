Unicode true
Name "ZABOR"
OutFile "${HYBRID_OUTPUT}"
BrandingText "ZABOR ${HYBRID_VERSION}"
RequestExecutionLevel admin
SetCompressor zlib
CRCCheck force
ManifestDPIAware true
ManifestSupportedOS all
InstallDir "$PROGRAMFILES64\ZABOR"
ShowInstDetails nevershow
ShowUninstDetails nevershow
VIProductVersion "${HYBRID_NUMERIC_VERSION}"
VIAddVersionKey "ProductName" "ZABOR"
VIAddVersionKey "FileDescription" "ZABOR - Разговорчики"
VIAddVersionKey "CompanyName" "vnkdevelop"
VIAddVersionKey "FileVersion" "${HYBRID_VERSION}"
VIAddVersionKey "ProductVersion" "${HYBRID_VERSION}"
VIAddVersionKey "LegalCopyright" "Copyright © 2026 ZABOR"
VIAddVersionKey "Comments" "ZABOR - Разговорчики"
!include "MUI2.nsh"
!include "x64.nsh"
!include "FileFunc.nsh"
!include "WordFunc.nsh"
!include "nsDialogs.nsh"
!define MUI_ICON "${HYBRID_ICON}"
!define MUI_UNICON "${HYBRID_ICON}"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TEXT "$(HybridWelcome)"
!define MUI_PAGE_CUSTOMFUNCTION_PRE HybridManualPage
!insertmacro MUI_PAGE_WELCOME
!define MUI_PAGE_CUSTOMFUNCTION_PRE HybridManualPage
!insertmacro MUI_PAGE_LICENSE "${HYBRID_AGREEMENT}"
Page custom HybridDataPage HybridDataLeave
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_TEXT "$(HybridFinished)"
!define MUI_FINISHPAGE_RUN "$INSTDIR\ZABOR.exe"
!define MUI_FINISHPAGE_RUN_FUNCTION HybridLaunch
!define MUI_FINISHPAGE_RUN_TEXT "$(HybridRun)"
!define MUI_FINISHPAGE_NOREBOOTSUPPORT
!define MUI_PAGE_CUSTOMFUNCTION_PRE HybridFinishPage
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH
!insertmacro MUI_LANGUAGE "Russian"
!insertmacro MUI_LANGUAGE "English"
LangString HybridWelcome ${LANG_RUSSIAN} "Мастер установит ZABOR на ваш компьютер.$\r$\n$\r$\nБудут созданы ярлыки на рабочем столе и в меню «Пуск».$\r$\n$\r$\nНажмите «Далее», чтобы продолжить."
LangString HybridWelcome ${LANG_ENGLISH} "This wizard will install ZABOR on your computer.$\r$\n$\r$\nDesktop and Start menu shortcuts will be created.$\r$\n$\r$\nClick Next to continue."
LangString HybridFinished ${LANG_RUSSIAN} "Установка ZABOR завершена.$\r$\n$\r$\nНажмите «Готово», чтобы закрыть мастер установки."
LangString HybridFinished ${LANG_ENGLISH} "ZABOR installation is complete.$\r$\n$\r$\nClick Finish to close the setup wizard."
LangString HybridRun ${LANG_RUSSIAN} "Запустить ZABOR"
LangString HybridRun ${LANG_ENGLISH} "Launch ZABOR"
LangString HybridBusy ${LANG_RUSSIAN} "Не удалось освободить папку ZABOR. Закройте приложение или другой мастер установки и повторите попытку."
LangString HybridBusy ${LANG_ENGLISH} "Could not free the ZABOR installation. Close the app or any other setup wizard and try again."
LangString HybridCollision ${LANG_RUSSIAN} "Папка установки ZABOR содержит посторонние файлы или находится по небезопасному пути."
LangString HybridCollision ${LANG_ENGLISH} "The ZABOR installation folder contains unrelated files or its path is unsafe."
LangString HybridRequirements ${LANG_RUSSIAN} "Требуются Windows 10/11 x64 и Microsoft WebView2 Runtime 120 или новее. Автоматическая установка WebView2 не завершилась. Проверьте подключение к интернету и повторите установку."
LangString HybridRequirements ${LANG_ENGLISH} "Windows 10/11 x64 and Microsoft WebView2 Runtime 120 or newer are required. Automatic WebView2 installation did not complete. Check your internet connection and run setup again."
LangString HybridWebviewInstalling ${LANG_RUSSIAN} "Устанавливается Microsoft WebView2 Runtime…"
LangString HybridWebviewInstalling ${LANG_ENGLISH} "Installing Microsoft WebView2 Runtime…"
LangString HybridInstalling ${LANG_RUSSIAN} "установка zabor…"
LangString HybridInstalling ${LANG_ENGLISH} "installing zabor…"
LangString HybridDataTitle ${LANG_RUSSIAN} "Локальные данные"
LangString HybridDataTitle ${LANG_ENGLISH} "Local data"
LangString HybridDataDescription ${LANG_RUSSIAN} "Обнаружена предыдущая установка. Выберите, сохранять ли локальные данные."
LangString HybridDataDescription ${LANG_ENGLISH} "A previous installation was found. Choose whether to keep local data."
LangString HybridDataKeep ${LANG_RUSSIAN} "Сохранить локальные данные пользователя (рекомендуется)"
LangString HybridDataKeep ${LANG_ENGLISH} "Keep local user data (recommended)"
LangString HybridDataExplain ${LANG_RUSSIAN} "Вы можете сохранить сохранённый аккаунт, настройки и локальные данные от предыдущей установки. Если снять флажок, локальные данные приложения будут удалены перед установкой."
LangString HybridDataExplain ${LANG_ENGLISH} "You can keep your saved account, settings, and local data from the previous installation. If unchecked, local application data will be cleared before installation."
LangString HybridDataConfirm ${LANG_RUSSIAN} "Удалить локальные данные пользователя? Сохранённый вход, настройки и локальная история будут очищены."
LangString HybridDataConfirm ${LANG_ENGLISH} "Delete local user data? Saved sign-in, settings, and local history will be cleared."
Var UpdateMode
Var LegacyUpdate
Var ForceRun
Var AppLaunched
Var KeepData
Var HasExistingData
Var DataCheckbox
Var DataDialog
Var ResetResult
Var InstallLease
Var ExistingPath
Var OwnerFile
Var OwnerValue
Var CheckPath
Var Attributes
Var PathCheckOk
Var SearchHandle
Var SearchEntry
Var WebviewAttempted
Var WebviewResult
Var VersionBuffer
Var CheckedHandle
Var InformationBuffer
Var LegacyCmd
Var LegacyDir
Var LegacyExit
Var InstallSizeKB
Var ElectronUninstalled
!include "${HYBRID_INCLUDE}"

!macro CleanupLegacyInstallations
  SetRegView 64
  StrCpy $ElectronUninstalled 0
  ClearErrors
  ReadRegStr $LegacyCmd HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\78907a04-78f9-5572-a0a0-b54021659577" "QuietUninstallString"
  ReadRegStr $LegacyDir HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\78907a04-78f9-5572-a0a0-b54021659577" "InstallLocation"
  StrCmp $LegacyCmd "" 0 +4
  ReadRegStr $LegacyCmd HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\78907a04-78f9-5572-a0a0-b54021659577" "UninstallString"
  StrCmp $LegacyCmd "" electron_hklm_guid_done
  StrCpy $LegacyCmd '$LegacyCmd /S'
  StrCmp $LegacyDir "" 0 +2
  StrCpy $LegacyCmd '$LegacyCmd --keep-app-data'
  StrCmp $LegacyDir "" +2 0
  StrCpy $LegacyCmd '$LegacyCmd --keep-app-data _?=$LegacyDir'
  ExecWait '$LegacyCmd' $LegacyExit
  StrCpy $ElectronUninstalled 1
  Sleep 500
  StrCmp $LegacyDir "" +3 0
  Delete "$LegacyDir\Uninstall ZABOR.exe"
  RMDir "$LegacyDir"
  electron_hklm_guid_done:
  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\78907a04-78f9-5572-a0a0-b54021659577"

  ClearErrors
  ReadRegStr $LegacyCmd HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\78907a04-78f9-5572-a0a0-b54021659577" "QuietUninstallString"
  ReadRegStr $LegacyDir HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\78907a04-78f9-5572-a0a0-b54021659577" "InstallLocation"
  StrCmp $LegacyCmd "" 0 +4
  ReadRegStr $LegacyCmd HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\78907a04-78f9-5572-a0a0-b54021659577" "UninstallString"
  StrCmp $LegacyCmd "" electron_hkcu_guid_done
  StrCpy $LegacyCmd '$LegacyCmd /S'
  StrCmp $LegacyDir "" 0 +2
  StrCpy $LegacyCmd '$LegacyCmd --keep-app-data'
  StrCmp $LegacyDir "" +2 0
  StrCpy $LegacyCmd '$LegacyCmd --keep-app-data _?=$LegacyDir'
  ExecWait '$LegacyCmd' $LegacyExit
  StrCpy $ElectronUninstalled 1
  Sleep 500
  StrCmp $LegacyDir "" +3 0
  Delete "$LegacyDir\Uninstall ZABOR.exe"
  RMDir "$LegacyDir"
  electron_hkcu_guid_done:
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\78907a04-78f9-5572-a0a0-b54021659577"

  ClearErrors
  ReadRegStr $LegacyCmd HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\ZABOR" "QuietUninstallString"
  ReadRegStr $LegacyDir HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\ZABOR" "InstallLocation"
  StrCmp $LegacyCmd "" 0 +4
  ReadRegStr $LegacyCmd HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\ZABOR" "UninstallString"
  StrCmp $LegacyCmd "" electron_hklm_name_done
  StrCpy $LegacyCmd '$LegacyCmd /S'
  StrCmp $LegacyDir "" 0 +2
  StrCpy $LegacyCmd '$LegacyCmd --keep-app-data'
  StrCmp $LegacyDir "" +2 0
  StrCpy $LegacyCmd '$LegacyCmd --keep-app-data _?=$LegacyDir'
  ExecWait '$LegacyCmd' $LegacyExit
  StrCpy $ElectronUninstalled 1
  Sleep 500
  StrCmp $LegacyDir "" +3 0
  Delete "$LegacyDir\Uninstall ZABOR.exe"
  RMDir "$LegacyDir"
  electron_hklm_name_done:
  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\ZABOR"

  ClearErrors
  ReadRegStr $LegacyCmd HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ZABOR" "QuietUninstallString"
  ReadRegStr $LegacyDir HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ZABOR" "InstallLocation"
  StrCmp $LegacyCmd "" 0 +4
  ReadRegStr $LegacyCmd HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ZABOR" "UninstallString"
  StrCmp $LegacyCmd "" electron_hkcu_name_done
  StrCpy $LegacyCmd '$LegacyCmd /S'
  StrCmp $LegacyDir "" 0 +2
  StrCpy $LegacyCmd '$LegacyCmd --keep-app-data'
  StrCmp $LegacyDir "" +2 0
  StrCpy $LegacyCmd '$LegacyCmd --keep-app-data _?=$LegacyDir'
  ExecWait '$LegacyCmd' $LegacyExit
  StrCpy $ElectronUninstalled 1
  Sleep 500
  StrCmp $LegacyDir "" +3 0
  Delete "$LegacyDir\Uninstall ZABOR.exe"
  RMDir "$LegacyDir"
  electron_hkcu_name_done:
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\ZABOR"

  IfFileExists "$INSTDIR\.hybrid-owner" clean_pf_check_owner clean_pf_leftovers
  clean_pf_check_owner:
  ClearErrors
  FileOpen $OwnerFile "$INSTDIR\.hybrid-owner" r
  IfErrors clean_pf_leftovers
  FileRead $OwnerFile $OwnerValue
  FileClose $OwnerFile
  StrCmpS $OwnerValue "com.zabor.desktop" clean_pf_done clean_pf_leftovers
  clean_pf_leftovers:
  StrCmp $ElectronUninstalled 1 clean_pf_run_delete
  IfFileExists "$INSTDIR\Uninstall ZABOR.exe" clean_pf_exec_uninstall
  IfFileExists "$INSTDIR\resources.pak" clean_pf_run_delete
  IfFileExists "$INSTDIR\LICENSE.electron.txt" clean_pf_run_delete clean_pf_done
  clean_pf_exec_uninstall:
  ExecWait '$\"$INSTDIR\Uninstall ZABOR.exe$\" /allusers /S --keep-app-data _?=$INSTDIR' $LegacyExit
  clean_pf_run_delete:
  Sleep 500
  RMDir /r "$INSTDIR\locales"
  RMDir /r "$INSTDIR\resources"
  RMDir /r "$INSTDIR\swiftshader"
  Delete "$INSTDIR\*.*"
  RMDir "$INSTDIR"
  clean_pf_done:

  ReadRegStr $LegacyDir HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid" "InstallLocation"
  StrCmp $LegacyDir "" 0 +2
  StrCpy $LegacyDir "$LOCALAPPDATA\Programs\ZABOR"
  IfFileExists "$LegacyDir\Uninstall.exe" 0 +3
  ExecWait '$\"$LegacyDir\Uninstall.exe$\" /S _?=$LegacyDir' $LegacyExit
  Sleep 300
  IfFileExists "$LegacyDir\.hybrid-owner" 0 clean_old_hybrid_done
  ClearErrors
  FileOpen $OwnerFile "$LegacyDir\.hybrid-owner" r
  IfErrors clean_old_hybrid_done
  FileRead $OwnerFile $OwnerValue
  FileClose $OwnerFile
  StrCmpS $OwnerValue "com.zabor.hybrid" 0 clean_old_hybrid_done
  RMDir /r "$LegacyDir\legal"
  Delete "$LegacyDir\*.*"
  RMDir "$LegacyDir"
  clean_old_hybrid_done:
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid"

  ReadRegStr $LegacyDir HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid.private" "InstallLocation"
  StrCmp $LegacyDir "" 0 +2
  StrCpy $LegacyDir "$LOCALAPPDATA\Programs\ZABOR Hybrid Private"
  IfFileExists "$LegacyDir\Uninstall.exe" 0 +3
  ExecWait '$\"$LegacyDir\Uninstall.exe$\" /S _?=$LegacyDir' $LegacyExit
  Sleep 300
  IfFileExists "$LegacyDir\.hybrid-owner" 0 clean_old_private_done
  ClearErrors
  FileOpen $OwnerFile "$LegacyDir\.hybrid-owner" r
  IfErrors clean_old_private_done
  FileRead $OwnerFile $OwnerValue
  FileClose $OwnerFile
  StrCmpS $OwnerValue "com.zabor.hybrid.private" 0 clean_old_private_done
  RMDir /r "$LegacyDir\legal"
  Delete "$LegacyDir\*.*"
  RMDir "$LegacyDir"
  clean_old_private_done:
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid.private"

  SetShellVarContext all
  Delete "$SMPROGRAMS\ZABOR (legacy dsp).lnk"
  SetShellVarContext current
  Delete "$SMPROGRAMS\ZABOR (legacy dsp).lnk"
  Delete "$DESKTOP\ZABOR.lnk"
  Delete "$SMPROGRAMS\ZABOR.lnk"
  SetShellVarContext all

  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "zabor-hybrid"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "zabor-desktop"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "electron.app.ZABOR"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "ZABOR"
!macroend

!macro HybridSafety PREFIX
Function ${PREFIX}TryInstallLease
  System::Call 'kernel32::SetLastError(i 0)'
  System::Call 'kernel32::CreateMutexW(p 0, i 0, w "Local\ZABOR.Hybrid.InstallLease") p .r8 ?e'
  Pop $9
  StrCpy $InstallLease 0
  StrCmp $8 0 lease_done
  StrCmp $9 0 lease_acquired
  System::Call 'kernel32::CloseHandle(p r8)'
  Goto lease_done
  lease_acquired:
  StrCpy $InstallLease $8
  lease_done:
FunctionEnd
Function ${PREFIX}CheckPath
  StrCpy $CheckPath "$INSTDIR"
  Call ${PREFIX}CheckDirectory
FunctionEnd
Function ${PREFIX}ValidateDirectory
  StrCpy $PathCheckOk 1
  path_next:
  System::Call 'kernel32::GetFileAttributesW(w "$CheckPath") i .r9'
  StrCmp $9 -1 path_parent
  IntOp $Attributes $9 & 0x400
  StrCmp $Attributes 0 0 path_refuse
  IntOp $Attributes $9 & 0x10
  StrCmp $Attributes 0 path_refuse
  path_parent:
  ${GetParent} "$CheckPath" $0
  StrCmp $0 "" path_ready
  StrCmp $0 $CheckPath path_ready
  StrCpy $CheckPath $0
  Goto path_next
  path_refuse:
  StrCpy $PathCheckOk 0
  path_ready:
FunctionEnd
Function ${PREFIX}CheckDirectory
  Call ${PREFIX}ValidateDirectory
  StrCmp $PathCheckOk 1 check_dir_ready
  MessageBox MB_OK|MB_ICONSTOP "$(HybridCollision)" /SD IDOK
  SetErrorLevel 1
  Quit
  check_dir_ready:
FunctionEnd
Function ${PREFIX}ValidateRegularFile
  StrCpy $PathCheckOk 1
  System::Call 'kernel32::GetFileAttributesW(w "$CheckPath") i .r9'
  StrCmp $9 -1 file_ready
  IntOp $Attributes $9 & 0x410
  StrCmp $Attributes 0 0 file_refuse
  System::Call 'kernel32::CreateFileW(w "$CheckPath", i 0x80000000, i 7, p 0, i 3, i 0x00200000, p 0) p .s'
  Pop $CheckedHandle
  StrCmp $CheckedHandle -1 file_refuse
  System::Alloc 52
  Pop $InformationBuffer
  StrCmp $InformationBuffer 0 file_close_refuse
  System::Call 'kernel32::GetFileInformationByHandle(p $CheckedHandle, p $InformationBuffer) i .r9'
  StrCmp $9 0 file_free_refuse
  IntOp $0 $InformationBuffer + 40
  System::Call '*$0(i .r9)'
  StrCmp $9 1 0 file_free_refuse
  System::Free $InformationBuffer
  System::Call 'kernel32::CloseHandle(p $CheckedHandle)'
  Goto file_ready
  file_free_refuse:
  System::Free $InformationBuffer
  file_close_refuse:
  System::Call 'kernel32::CloseHandle(p $CheckedHandle)'
  file_refuse:
  StrCpy $PathCheckOk 0
  file_ready:
FunctionEnd
Function ${PREFIX}CheckRegularFile
  Call ${PREFIX}ValidateRegularFile
  StrCmp $PathCheckOk 1 check_file_ready
  MessageBox MB_OK|MB_ICONSTOP "$(HybridCollision)" /SD IDOK
  SetErrorLevel 1
  Quit
  check_file_ready:
FunctionEnd
Function ${PREFIX}Initialize
  SetRegView 64
  SetShellVarContext all
  System::Call 'kernel32::GetUserDefaultUILanguage() i .r9'
  IntOp $9 $9 & 0x3ff
  StrCpy $LANGUAGE ${LANG_ENGLISH}
  StrCmp $9 25 0 +2
  StrCpy $LANGUAGE ${LANG_RUSSIAN}
  !if "${PREFIX}" == "un."
    Call un.TryInstallLease
    StrCmp $InstallLease 0 init_busy
    ReadRegStr $ExistingPath HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop" "InstallLocation"
    StrCmp $ExistingPath "" init_collision
    StrCmpS $ExistingPath $INSTDIR 0 init_collision
    Call un.CheckPath
    StrCpy $CheckPath "$INSTDIR\.hybrid-owner"
    Call un.CheckRegularFile
    FileOpen $OwnerFile "$INSTDIR\.hybrid-owner" r
    IfErrors init_collision
    FileRead $OwnerFile $OwnerValue
    FileClose $OwnerFile
    StrCmpS $OwnerValue "com.zabor.desktop" init_ready init_collision
  !else
    StrCpy $INSTDIR "$PROGRAMFILES64\ZABOR"
    StrCpy $HasExistingData 0
    ReadRegStr $ExistingPath HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop" "InstallLocation"
    StrCmp $ExistingPath "" +2
    StrCpy $HasExistingData 1
    ReadRegStr $0 HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\78907a04-78f9-5572-a0a0-b54021659577" "InstallLocation"
    StrCmp $0 "" +2
    StrCpy $HasExistingData 1
    ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid" "InstallLocation"
    StrCmp $0 "" +2
    StrCpy $HasExistingData 1
    ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid.private" "InstallLocation"
    StrCmp $0 "" +2
    StrCpy $HasExistingData 1
    ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\78907a04-78f9-5572-a0a0-b54021659577" "InstallLocation"
    StrCmp $0 "" +2
    StrCpy $HasExistingData 1
    SetShellVarContext current
    IfFileExists "$APPDATA\zabor-desktop\*.*" 0 +2
    StrCpy $HasExistingData 1
    IfFileExists "$APPDATA\zabor-desktop-hybrid\native-profile\*.*" 0 +2
    StrCpy $HasExistingData 1
    IfFileExists "$LOCALAPPDATA\zabor-desktop-hybrid\webview\*.*" 0 +2
    StrCpy $HasExistingData 1
    SetShellVarContext all
    Goto init_ready
  !endif
  !if "${PREFIX}" == "un."
    init_collision:
    MessageBox MB_OK|MB_ICONSTOP "$(HybridCollision)" /SD IDOK
    SetErrorLevel 1
    Quit
    init_busy:
    MessageBox MB_OK|MB_ICONSTOP "$(HybridBusy)" /SD IDOK
    SetErrorLevel 1
    Quit
  !endif
  init_ready:
FunctionEnd
!macroend
!insertmacro HybridSafety ""
!insertmacro HybridSafety "un."
Function .onInit
  StrCpy $UpdateMode 0
  StrCpy $LegacyUpdate 0
  StrCpy $ForceRun 0
  StrCpy $AppLaunched 0
  StrCpy $KeepData 1
  ${GetParameters} $0
  ${GetOptions} $0 "/UPDATE" $1
  IfErrors +2
  StrCpy $UpdateMode 1
  ${GetOptions} $0 "--updated" $1
  IfErrors +3
  StrCpy $UpdateMode 1
  StrCpy $LegacyUpdate 1
  ${GetOptions} $0 "--force-run" $1
  IfErrors +2
  StrCpy $ForceRun 1
  ${GetOptions} $0 "--keep-app-data" $1
  IfErrors +2
  StrCpy $KeepData 1
  ${GetOptions} $0 "--delete-app-data" $1
  IfErrors +2
  StrCpy $KeepData 0
  ${If} $UpdateMode == 1
    SetAutoClose true
  ${EndIf}
  Call Initialize
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "$(HybridRequirements)" /SD IDOK
    SetErrorLevel 1
    Quit
  ${EndIf}
  System::Alloc 284
  Pop $VersionBuffer
  StrCmp $VersionBuffer 0 os_failed
  System::Call '*$VersionBuffer(i 284)'
  System::Call 'ntdll::RtlGetVersion(p $VersionBuffer) i .r9'
  StrCmp $9 0 0 os_failed
  System::Call '*$VersionBuffer(i, i .r8, i, i .r7)'
  System::Free $VersionBuffer
  StrCpy $VersionBuffer 0
  IntCmp $8 10 0 os_failed 0
  IntCmp $7 19041 os_ready os_failed os_ready
  os_failed:
  System::Free $VersionBuffer
  MessageBox MB_OK|MB_ICONSTOP "$(HybridRequirements)" /SD IDOK
  SetErrorLevel 1
  Quit
  os_ready:
FunctionEnd
Function HybridEnsureWebview
  webview_discover:
  ReadRegStr $0 HKCU "Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  StrCmp $0 "" 0 webview_version
  SetRegView 32
  ReadRegStr $0 HKLM "Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  SetRegView 64
  StrCmp $0 "" 0 webview_version
  ReadRegStr $0 HKLM "Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  webview_version:
  ${WordFind} "$0" "." "+1" $1
  IntCmp $1 120 webview_ready webview_missing webview_ready
  webview_missing:
  StrCmp $WebviewAttempted 1 webview_failed
  StrCpy $WebviewAttempted 1
  InitPluginsDir
  File "/oname=$PLUGINSDIR\MicrosoftEdgeWebview2Setup.exe" "${HYBRID_WEBVIEW_BOOTSTRAPPER}"
  DetailPrint "$(HybridWebviewInstalling)"
  ExecWait '$\"$PLUGINSDIR\MicrosoftEdgeWebview2Setup.exe$\" /silent /install' $WebviewResult
  Delete "$PLUGINSDIR\MicrosoftEdgeWebview2Setup.exe"
  Goto webview_discover
  webview_failed:
  MessageBox MB_OK|MB_ICONSTOP "$(HybridRequirements)" /SD IDOK
  SetErrorLevel 1
  Quit
  webview_ready:
FunctionEnd
Function un.onInit
  Call un.Initialize
  StrCmp $ExistingPath "" 0 +3
  SetErrorLevel 1
  Quit
FunctionEnd
Function HybridManualPage
  StrCmp $UpdateMode 1 0 +2
  Abort
FunctionEnd
Function HybridDataPage
  StrCmp $UpdateMode 1 0 +2
  Abort
  StrCmp $HasExistingData 0 0 +2
  Abort
  !insertmacro MUI_HEADER_TEXT "$(HybridDataTitle)" "$(HybridDataDescription)"
  nsDialogs::Create 1018
  Pop $DataDialog
  StrCmp $DataDialog error 0 +2
  Abort
  ${NSD_CreateLabel} 0 0 100% 65u "$(HybridDataExplain)"
  Pop $0
  ${NSD_CreateCheckbox} 0 75u 100% 35u "$(HybridDataKeep)"
  Pop $DataCheckbox
  ${If} $KeepData == 1
    ${NSD_Check} $DataCheckbox
  ${EndIf}
  nsDialogs::Show
FunctionEnd
Function HybridDataLeave
  ${NSD_GetState} $DataCheckbox $KeepData
  StrCmp $KeepData 1 data_ready
  MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "$(HybridDataConfirm)" IDYES data_ready
  Abort
  data_ready:
FunctionEnd
Function HybridFinishPage
  StrCmp $UpdateMode 1 0 finish_manual
  Call HybridLaunch
  SetAutoClose true
  Abort
  finish_manual:
FunctionEnd
Function HybridValidateInstallDirectory
  StrCpy $CheckPath "$INSTDIR"
  Call ValidateDirectory
  StrCmp $PathCheckOk 1 0 dir_collision
  IfFileExists "$INSTDIR\*.*" 0 dir_ready
  ClearErrors
  FindFirst $SearchHandle $SearchEntry "$INSTDIR\*"
  IfErrors dir_ready
  dir_scan:
  StrCmp $SearchEntry "" dir_empty
  StrCmp $SearchEntry "." dir_next
  StrCmp $SearchEntry ".." dir_next
  FindClose $SearchHandle
  IfFileExists "$INSTDIR\.hybrid-owner" 0 dir_collision
  StrCpy $CheckPath "$INSTDIR\.hybrid-owner"
  Call ValidateRegularFile
  StrCmp $PathCheckOk 1 0 dir_collision
  ClearErrors
  FileOpen $OwnerFile "$INSTDIR\.hybrid-owner" r
  IfErrors dir_collision
  FileRead $OwnerFile $OwnerValue
  FileClose $OwnerFile
  StrCmpS $OwnerValue "com.zabor.desktop" dir_ready dir_collision
  dir_next:
  ClearErrors
  FindNext $SearchHandle $SearchEntry
  IfErrors dir_empty
  Goto dir_scan
  dir_empty:
  FindClose $SearchHandle
  Goto dir_ready
  dir_collision:
  MessageBox MB_OK|MB_ICONSTOP "$(HybridCollision)" /SD IDOK
  SetErrorLevel 1
  Quit
  dir_ready:
FunctionEnd
Function HybridCloseRunning
  InitPluginsDir
  File "/oname=$PLUGINSDIR\zabor-hybrid-close.exe" "${HYBRID_UPDATER}"
  StrCpy $0 1
  ClearErrors
  ExecWait '$\"$PLUGINSDIR\zabor-hybrid-close.exe$\" --close-installed-hybrid' $0
  IfErrors close_done
  Delete "$PLUGINSDIR\zabor-hybrid-close.exe"
  close_done:
FunctionEnd
Function HybridAcquireInstallLease
  Call TryInstallLease
  StrCmp $InstallLease 0 0 acquired
  Call HybridCloseRunning
  Call TryInstallLease
  StrCmp $InstallLease 0 0 acquired
  MessageBox MB_OK|MB_ICONSTOP "$(HybridBusy)" /SD IDOK
  SetErrorLevel 1
  Quit
  acquired:
FunctionEnd
Section "zabor"
  ClearErrors
  SetRegView 64
  SetShellVarContext all
  StrCpy $INSTDIR "$PROGRAMFILES64\ZABOR"
  Call HybridCloseRunning
  !insertmacro CleanupLegacyInstallations
  Call HybridValidateInstallDirectory
  Call HybridAcquireInstallLease
  Call HybridEnsureWebview
  ClearErrors
  Call CheckPath
  SetOverwrite on
  StrCpy $CheckPath "$INSTDIR\Uninstall.exe"
  Call CheckRegularFile
  StrCpy $CheckPath "$DESKTOP\ZABOR.lnk"
  Call CheckRegularFile
  StrCpy $CheckPath "$SMPROGRAMS\ZABOR.lnk"
  Call CheckRegularFile
  SetDetailsPrint textonly
  DetailPrint "$(HybridInstalling)"
  SetDetailsPrint none
  !insertmacro HybridExtract
  SetDetailsPrint textonly
  StrCmp $UpdateMode 1 data_preserved
  StrCmp $KeepData 1 data_preserved
  InitPluginsDir
  File "/oname=$PLUGINSDIR\zabor-hybrid-reset.exe" "${HYBRID_UPDATER}"
  ExecWait '$\"$PLUGINSDIR\zabor-hybrid-reset.exe$\" --reset-hybrid-data' $ResetResult
  Delete "$PLUGINSDIR\zabor-hybrid-reset.exe"
  StrCmp $ResetResult 0 0 install_failed
  data_preserved:
  ClearErrors
  FileOpen $OwnerFile "$INSTDIR\.hybrid-owner" w
  FileWrite $OwnerFile "com.zabor.desktop"
  FileClose $OwnerFile
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  SetShellVarContext all
  CreateShortcut "$DESKTOP\ZABOR.lnk" "$INSTDIR\ZABOR.exe" "" "$INSTDIR\ZABOR.exe" 0 SW_SHOWNORMAL "" "ZABOR - Разговорчики"
  CreateShortcut "$SMPROGRAMS\ZABOR.lnk" "$INSTDIR\ZABOR.exe" "" "$INSTDIR\ZABOR.exe" 0 SW_SHOWNORMAL "" "ZABOR - Разговорчики"
  ${GetSize} "$INSTDIR" "/S=0K" $InstallSizeKB $1 $2
  ClearErrors
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop" "DisplayName" "ZABOR ${HYBRID_VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop" "DisplayVersion" "${HYBRID_VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop" "Publisher" "vnkdevelop"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop" "Comments" "ZABOR - Разговорчики"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop" "DisplayIcon" "$INSTDIR\ZABOR.exe"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop" "UninstallString" '$\"$INSTDIR\Uninstall.exe$\"'
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop" "QuietUninstallString" '$\"$INSTDIR\Uninstall.exe$\" /S'
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop" "NoModify" 1
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop" "NoRepair" 1
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop" "EstimatedSize" $InstallSizeKB
  IfErrors install_failed
  IfSilent 0 install_ready
  StrCmp $UpdateMode 1 silent_launch
  StrCmp $ForceRun 1 silent_launch install_ready
  silent_launch:
  Call HybridLaunch
  install_ready:
  SetErrorLevel 0
  Goto section_done
  install_failed:
  SetErrorLevel 1
  Abort
  section_done:
SectionEnd
Function HybridLaunch
  StrCmp $AppLaunched 1 launch_done
  StrCpy $AppLaunched 1
  System::Call 'kernel32::CloseHandle(p $InstallLease)'
  StrCpy $InstallLease 0
  StrCmp $LegacyUpdate 1 0 launch_exec
  InitPluginsDir
  File "/oname=$PLUGINSDIR\zabor-hybrid-splash.exe" "${HYBRID_UPDATER}"
  ExecWait '$\"$PLUGINSDIR\zabor-hybrid-splash.exe$\" --close-legacy-splash' $0
  Delete "$PLUGINSDIR\zabor-hybrid-splash.exe"
  launch_exec:
  SetOutPath "$INSTDIR"
  InitPluginsDir
  File "/oname=$PLUGINSDIR\zabor-hybrid-launch.exe" "${HYBRID_UPDATER}"
  StrCpy $0 1
  ClearErrors
  ExecWait '$\"$PLUGINSDIR\zabor-hybrid-launch.exe$\" --launch-installed' $0
  Delete "$PLUGINSDIR\zabor-hybrid-launch.exe"
  StrCmp $0 0 launch_done
  Exec '$\"$WINDIR\explorer.exe$\" $\"$INSTDIR\ZABOR.exe$\"'
  launch_done:
FunctionEnd
Function .onGUIEnd
  System::Call 'kernel32::CloseHandle(p $InstallLease)'
FunctionEnd
Section "Uninstall"
  ClearErrors
  SetRegView 64
  SetShellVarContext all
  Call un.CheckPath
  SetDetailsPrint none
  !insertmacro HybridRemove
  SetDetailsPrint textonly
  StrCpy $CheckPath "$DESKTOP\ZABOR.lnk"
  Call un.CheckRegularFile
  StrCpy $CheckPath "$SMPROGRAMS\ZABOR.lnk"
  Call un.CheckRegularFile
  Delete "$INSTDIR\.hybrid-owner"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$DESKTOP\ZABOR.lnk"
  Delete "$SMPROGRAMS\ZABOR.lnk"
  SetShellVarContext current
  Delete "$DESKTOP\ZABOR.lnk"
  Delete "$SMPROGRAMS\ZABOR.lnk"
  SetShellVarContext all
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "ZABOR"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "zabor-hybrid"
  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.desktop"
  SetErrorLevel 0
SectionEnd
