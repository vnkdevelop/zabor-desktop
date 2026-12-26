Unicode true
Name "ZABOR"
OutFile "${HYBRID_OUTPUT}"
BrandingText "ZABOR ${HYBRID_VERSION}"
RequestExecutionLevel user
SetCompressor zlib
CRCCheck force
ManifestDPIAware true
ManifestSupportedOS all
InstallDir "$LOCALAPPDATA\Programs\ZABOR"
ShowInstDetails nevershow
ShowUninstDetails nevershow
VIProductVersion "${HYBRID_NUMERIC_VERSION}"
VIAddVersionKey "ProductName" "ZABOR"
VIAddVersionKey "FileDescription" "ZABOR setup"
VIAddVersionKey "FileVersion" "${HYBRID_VERSION}"
VIAddVersionKey "LegalCopyright" "ZABOR"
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
!define MUI_FINISHPAGE_RUN "$INSTDIR\zabor-hybrid.exe"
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
LangString HybridLegacyLocation ${LANG_RUSSIAN} "Предыдущая версия ZABOR установлена в другой папке. Удалите её через параметры Windows, затем снова запустите установщик."
LangString HybridLegacyLocation ${LANG_ENGLISH} "An earlier version of ZABOR is installed in another folder. Uninstall it from Windows Settings, then run setup again."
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
!include "${HYBRID_INCLUDE}"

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
  SetShellVarContext current
  SetRegView 64
  System::Call 'kernel32::GetUserDefaultUILanguage() i .r9'
  IntOp $9 $9 & 0x3ff
  StrCpy $LANGUAGE ${LANG_ENGLISH}
  StrCmp $9 25 0 +2
  StrCpy $LANGUAGE ${LANG_RUSSIAN}
  !if "${PREFIX}" == "un."
    Call un.TryInstallLease
    StrCmp $InstallLease 0 init_busy
  !endif
  ReadRegStr $ExistingPath HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid" "InstallLocation"
  !if "${PREFIX}" == "un."
    StrCmp $ExistingPath "" init_collision
    StrCmpS $ExistingPath $INSTDIR 0 init_collision
    Call un.CheckPath
    StrCpy $CheckPath "$INSTDIR\.hybrid-owner"
    Call un.CheckRegularFile
    FileOpen $OwnerFile "$INSTDIR\.hybrid-owner" r
    IfErrors init_collision
    FileRead $OwnerFile $OwnerValue
    FileClose $OwnerFile
    StrCmpS $OwnerValue "com.zabor.hybrid" init_ready init_collision
  !else
    StrCpy $INSTDIR "$LOCALAPPDATA\Programs\ZABOR"
    StrCpy $HasExistingData 0
    StrCmp $ExistingPath "" init_check_profiles
    StrCmp $ExistingPath $INSTDIR 0 init_legacy_location
    IfFileExists "$INSTDIR\*.*" 0 init_existing_missing
    StrCpy $HasExistingData 1
    Call CheckPath
    StrCpy $CheckPath "$INSTDIR\.hybrid-owner"
    Call CheckRegularFile
    FileOpen $OwnerFile "$INSTDIR\.hybrid-owner" r
    IfErrors init_existing_corrupt
    FileRead $OwnerFile $OwnerValue
    FileClose $OwnerFile
    StrCmpS $OwnerValue "com.zabor.hybrid" init_ready init_existing_corrupt
    init_existing_missing:
    StrCmp $UpdateMode 1 init_collision init_check_profiles
    init_existing_corrupt:
    StrCmp $UpdateMode 1 init_collision
    init_check_profiles:
    IfFileExists "$APPDATA\zabor-desktop-hybrid\native-profile\*.*" 0 +3
    StrCpy $HasExistingData 1
    Goto init_check_ready
    IfFileExists "$LOCALAPPDATA\zabor-desktop-hybrid\webview\*.*" 0 init_check_ready
    StrCpy $HasExistingData 1
    init_check_ready:
    StrCmp $UpdateMode 1 0 init_ready
    Call CheckPath
    StrCpy $CheckPath "$INSTDIR\.hybrid-owner"
    Call CheckRegularFile
    FileOpen $OwnerFile "$INSTDIR\.hybrid-owner" r
    IfErrors init_collision
    FileRead $OwnerFile $OwnerValue
    FileClose $OwnerFile
    StrCmpS $OwnerValue "com.zabor.hybrid" init_ready init_collision
    init_legacy_location:
    IfFileExists "$ExistingPath\*.*" 0 init_existing_missing
    MessageBox MB_OK|MB_ICONSTOP "$(HybridLegacyLocation)" /SD IDOK
    SetErrorLevel 1
    Quit
  !endif
  init_collision:
  MessageBox MB_OK|MB_ICONSTOP "$(HybridCollision)" /SD IDOK
  SetErrorLevel 1
  Quit
  !if "${PREFIX}" == "un."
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
  StrCpy $KeepData 1
  ${GetParameters} $0
  ${GetOptions} $0 "/UPDATE" $1
  IfErrors +2
  StrCpy $UpdateMode 1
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
  StrCmpS $OwnerValue "com.zabor.hybrid" dir_ready dir_collision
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
Function HybridAcquireInstallLease
  Call TryInstallLease
  StrCmp $InstallLease 0 0 acquired
  StrCmp $UpdateMode 1 busy
  InitPluginsDir
  File "/oname=$PLUGINSDIR\zabor-hybrid-close.exe" "${HYBRID_UPDATER}"
  StrCpy $0 1
  ClearErrors
  ExecWait '$\"$PLUGINSDIR\zabor-hybrid-close.exe$\" --close-installed-hybrid' $0
  IfErrors close_failed
  Delete "$PLUGINSDIR\zabor-hybrid-close.exe"
  StrCmp $0 0 0 busy
  Call TryInstallLease
  StrCmp $InstallLease 0 0 acquired
  busy:
  MessageBox MB_OK|MB_ICONSTOP "$(HybridBusy)" /SD IDOK
  SetErrorLevel 1
  Quit
  close_failed:
  Delete "$PLUGINSDIR\zabor-hybrid-close.exe"
  Goto busy
  acquired:
FunctionEnd
Section "zabor"
  ClearErrors
  StrCpy $INSTDIR "$LOCALAPPDATA\Programs\ZABOR"
  Call HybridValidateInstallDirectory
  Call HybridAcquireInstallLease
  Call HybridValidateInstallDirectory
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
  FileWrite $OwnerFile "com.zabor.hybrid"
  FileClose $OwnerFile
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortcut "$DESKTOP\ZABOR.lnk" "$INSTDIR\zabor-hybrid.exe" "" "$INSTDIR\zabor-hybrid.exe" 0
  CreateShortcut "$SMPROGRAMS\ZABOR.lnk" "$INSTDIR\zabor-hybrid.exe" "" "$INSTDIR\zabor-hybrid.exe" 0
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid" "DisplayName" "ZABOR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid" "DisplayVersion" "${HYBRID_VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid" "DisplayIcon" "$INSTDIR\zabor-hybrid.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid" "UninstallString" '$\"$INSTDIR\Uninstall.exe$\"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid" "QuietUninstallString" '$\"$INSTDIR\Uninstall.exe$\" /S'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid" "NoRepair" 1
  IfErrors install_failed
  SetErrorLevel 0
  Goto install_ready
  install_failed:
  SetErrorLevel 1
  Abort
  install_ready:
SectionEnd
Function HybridLaunch
  System::Call 'kernel32::CloseHandle(p $InstallLease)'
  StrCpy $InstallLease 0
  SetOutPath "$INSTDIR"
  Exec '$\"$INSTDIR\zabor-hybrid.exe$\"'
FunctionEnd
Function .onGUIEnd
  System::Call 'kernel32::CloseHandle(p $InstallLease)'
FunctionEnd
Section "Uninstall"
  ClearErrors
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
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "zabor-hybrid"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid"
  SetErrorLevel 0
SectionEnd
