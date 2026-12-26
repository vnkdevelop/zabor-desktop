Unicode true
Name "ZABOR Hybrid Private"
OutFile "${PRIVATE_OUTPUT}"
RequestExecutionLevel user
SetCompressor zlib
CRCCheck force
ManifestDPIAware true
ManifestSupportedOS all
InstallDir "$LOCALAPPDATA\Programs\ZABOR Hybrid Private"
AutoCloseWindow false
ShowInstDetails nevershow
ShowUninstDetails nevershow
VIProductVersion "${PRIVATE_NUMERIC_VERSION}"
VIAddVersionKey "ProductName" "ZABOR Hybrid Private"
VIAddVersionKey "FileDescription" "Unsigned local private client installer"
VIAddVersionKey "FileVersion" "${PRIVATE_VERSION}"
VIAddVersionKey "LegalCopyright" "ZABOR"
Icon "${PRIVATE_ICON}"
UninstallIcon "${PRIVATE_ICON}"
!include "MUI2.nsh"
!define MUI_ICON "${PRIVATE_ICON}"
!define MUI_UNICON "${PRIVATE_ICON}"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TITLE "$(PrivateWelcomeTitle)"
!define MUI_WELCOMEPAGE_TEXT "$(PrivateWelcomeText)"
!insertmacro MUI_PAGE_WELCOME
!define MUI_PAGE_CUSTOMFUNCTION_SHOW PrivateDirectoryShow
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE PrivateDirectoryLeave
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
Page custom PrivateActivationPage PrivateActivationLeave
!define MUI_FINISHPAGE_TITLE "$(PrivateFinishTitle)"
!define MUI_FINISHPAGE_TEXT "$(PrivateFinishText)"
!define MUI_FINISHPAGE_RUN "$INSTDIR\zabor-hybrid-private.exe"
!define MUI_FINISHPAGE_RUN_TEXT "$(PrivateRunText)"
!define MUI_FINISHPAGE_RUN_FUNCTION PrivateLaunch
!define MUI_FINISHPAGE_NOREBOOTSUPPORT
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH
!insertmacro MUI_LANGUAGE "Russian"
!insertmacro MUI_LANGUAGE "English"
LangString PrivateWelcomeTitle ${LANG_RUSSIAN} "установка ZABOR Hybrid Private"
LangString PrivateWelcomeTitle ${LANG_ENGLISH} "install ZABOR Hybrid Private"
LangString PrivateWelcomeText ${LANG_RUSSIAN} "мастер установит ZABOR Hybrid Private для текущего пользователя.$\r$\n$\r$\nбудут созданы ярлыки на рабочем столе и в меню «Пуск».$\r$\n$\r$\nобычные ZABOR и ZABOR Beta, их настройки и профили не изменяются.$\r$\n$\r$\nна новом компьютере потребуется private-допуск владельца beta. пароль аккаунта вводится уже в приложении."
LangString PrivateWelcomeText ${LANG_ENGLISH} "this wizard installs ZABOR Hybrid Private for the current user.$\r$\n$\r$\ndesktop and Start menu shortcuts will be created.$\r$\n$\r$\nZABOR, ZABOR Beta and their profiles remain unchanged.$\r$\n$\r$\na new computer needs the beta owner's private admission. enter your account password later in the application."
LangString PrivateFinishTitle ${LANG_RUSSIAN} "ZABOR Hybrid Private установлен"
LangString PrivateFinishTitle ${LANG_ENGLISH} "ZABOR Hybrid Private is installed"
LangString PrivateFinishText ${LANG_RUSSIAN} "приложение готово к запуску.$\r$\n$\r$\nярлыки находятся на рабочем столе и в меню «Пуск».$\r$\n$\r$\nнажмите «Готово», чтобы открыть приложение и войти в аккаунт ZABOR."
LangString PrivateFinishText ${LANG_ENGLISH} "the application is ready.$\r$\n$\r$\nshortcuts are available on the desktop and in the Start menu.$\r$\n$\r$\nclick Finish to open the application and sign in to ZABOR."
LangString PrivateRunText ${LANG_RUSSIAN} "запустить ZABOR Hybrid Private"
LangString PrivateRunText ${LANG_ENGLISH} "launch ZABOR Hybrid Private"
LangString PrivateActivationTitle ${LANG_RUSSIAN} "настройка private-допуска"
LangString PrivateActivationTitle ${LANG_ENGLISH} "private admission setup"
LangString PrivateActivationText ${LANG_RUSSIAN} "программа установлена. настройте допуск, чтобы перейти к запуску приложения.$\r$\n$\r$\nнажмите «Далее». Windows попросит канал (dev или official) и private-допуск владельца beta. это НЕ пароль аккаунта ZABOR.$\r$\n$\r$\nесли допуск уже сохранён, повторный ввод не требуется. репозиторий, Node.js, Python и команды на этом компьютере не нужны."
LangString PrivateActivationText ${LANG_ENGLISH} "the application is installed. configure admission to continue.$\r$\n$\r$\nclick Next. Windows will ask for the channel (dev or official) and the beta owner's private admission, NOT your ZABOR account password.$\r$\n$\r$\nexisting admission is reused. no checkout, Node.js, Python or commands are needed on this computer."
LangString PrivateSetupFailed ${LANG_RUSSIAN} "допуск не настроен. проверьте подключение и private-допуск, затем нажмите «Далее» снова. программа и профили сохранены."
LangString PrivateSetupFailed ${LANG_ENGLISH} "admission is not configured. check the connection and private admission, then click Next again. the application and profiles are preserved."
LangString PrivateFixedDirectory ${LANG_RUSSIAN} "private-версия устанавливается отдельно в эту папку. другой путь пока не поддерживается; обычные ZABOR и ZABOR Beta не затрагиваются."
LangString PrivateFixedDirectory ${LANG_ENGLISH} "this private build uses this separate folder. other paths are not supported yet; ZABOR and ZABOR Beta remain unchanged."
LangString PrivateSafeRefusal ${LANG_RUSSIAN} "установка не может продолжиться. закройте ZABOR Hybrid Private через выход из приложения. если установлена другая beta, удалите только ZABOR Hybrid Private в настройках Windows и повторите установку. профили сохраняются; обычные ZABOR и ZABOR Beta удалять не нужно."
LangString PrivateSafeRefusal ${LANG_ENGLISH} "setup cannot continue. exit ZABOR Hybrid Private completely. if another private beta is installed, uninstall only ZABOR Hybrid Private in Windows Settings and try again. profiles are preserved; do not uninstall ZABOR or ZABOR Beta."
Var Lease
Var DirectoryHandles
Var ProfileHandles
Var Existing
Var Failure
Var CheckedPath
Var CheckedHandle
Var CheckedHash
Var Buffer
Var Provider
Var Hash
Var BytesRead
Var Result
Var Index
Var Byte
Var Digest
Var Arguments
Var LocalRoot
Var RoamingRoot
Var ProgramsRoot
Var RootHandle
Var PrivateProfile
Var PrivateWebview
Var Shortcut
Var ShortcutHandle
Var DesktopShortcut
Var DesktopShortcutHandle
Var ActivationDialog
Var RunCommand
Var DirectoryAccess
Var CopySource
Var CopyTarget
Var CopyHash
Var SourceHandle
Var TargetHandle
Var CopyBuffer
Var CopyRead
Var CopyWritten
Var PreviousRoot
Var WebView2Major
Var Redirected
!if ${PRIVATE_FIXTURE} == 0
!if ${PRIVATE_UPGRADE} == 0
Var SetupHandle
Var SetupReady
!endif
!endif
!if ${PRIVATE_UPGRADE} != 0
Var PreviousRootHandle
Var TransitionRetained
!endif

!include "${PRIVATE_INCLUDE}"

!macro PrivateSafety PREFIX
Function ${PREFIX}Refuse
  StrCmp $Failure "" 0 +2
  StrCpy $Failure "private-install-refused: target identity, ownership, bytes or locks are not safe. No profile cleanup was attempted."
  DetailPrint "$Failure"
  MessageBox MB_OK|MB_ICONSTOP "$(PrivateSafeRefusal)" /SD IDOK
  SetErrorLevel 1
  Quit
FunctionEnd

Function ${PREFIX}CheckFileHandle
  System::Alloc 52
  Pop $Buffer
  StrCmp $Buffer 0 safety_failed
  System::Call 'kernel32::GetFileInformationByHandle(p $CheckedHandle, p $Buffer) i .r9'
  StrCmp $9 0 safety_failed
  System::Call '*$Buffer(i .r8)'
  IntOp $7 $Buffer + 40
  System::Call '*$7(i .r7)'
  IntOp $8 $8 & 0x410
  StrCmp $8 0 0 safety_failed
  StrCmp $7 1 0 safety_failed
  System::Free $Buffer
  Return
  safety_failed:
  Call ${PREFIX}Refuse
FunctionEnd

Function ${PREFIX}HashHandle
  System::Call 'kernel32::SetFilePointerEx(p $CheckedHandle, l 0, p 0, i 0) i .r9'
  StrCmp $9 0 hash_failed
  System::Call 'advapi32::CryptAcquireContextW(*p .s, p 0, p 0, i 24, i 0xF0000000) i .r9'
  Pop $Provider
  StrCmp $9 0 hash_failed
  System::Call 'advapi32::CryptCreateHash(p $Provider, i 0x800c, p 0, i 0, *p .s) i .r9'
  Pop $Hash
  StrCmp $9 0 hash_failed
  System::Alloc 65536
  Pop $Buffer
  StrCmp $Buffer 0 hash_failed
  hash_read:
  System::Call 'kernel32::ReadFile(p $CheckedHandle, p $Buffer, i 65536, *i .s, p 0) i .r9'
  Pop $BytesRead
  StrCmp $9 0 hash_failed
  StrCmp $BytesRead 0 hash_finish
  System::Call 'advapi32::CryptHashData(p $Hash, p $Buffer, i $BytesRead, i 0) i .r9'
  StrCmp $9 0 hash_failed
  Goto hash_read
  hash_finish:
  System::Call 'advapi32::CryptGetHashParam(p $Hash, i 2, p $Buffer, *i 32, i 0) i .r9'
  StrCmp $9 0 hash_failed
  StrCpy $Index 0
  StrCpy $Digest ""
  hash_byte:
  IntOp $Result $Buffer + $Index
  System::Call '*$Result(&i1 .s)'
  Pop $Byte
  IntOp $Byte $Byte & 0xff
  IntFmt $Byte "%02x" $Byte
  StrCpy $Digest "$Digest$Byte"
  IntOp $Index $Index + 1
  IntCmp $Index 32 hash_done hash_byte hash_failed
  hash_done:
  System::Free $Buffer
  System::Call 'advapi32::CryptDestroyHash(p $Hash)'
  System::Call 'advapi32::CryptReleaseContext(p $Provider, i 0)'
  Push $Digest
  Return
  hash_failed:
  Call ${PREFIX}Refuse
FunctionEnd

Function ${PREFIX}OpenOwnedFile
  Pop $CheckedHash
  Pop $CheckedPath
  System::Call 'kernel32::CreateFileW(w "$CheckedPath", i 0xC0010000, i 0, p 0, i 3, i 0x00200000, p 0) p .s'
  Pop $CheckedHandle
  StrCmp $CheckedHandle -1 owned_failed
  Call ${PREFIX}CheckFileHandle
  StrCmp $CheckedHash "" owned_ready
  Call ${PREFIX}HashHandle
  Pop $Digest
  StrCmpS $Digest $CheckedHash 0 owned_failed
  owned_ready:
  Push $CheckedHandle
  Return
  owned_failed:
  Call ${PREFIX}Refuse
FunctionEnd

Function ${PREFIX}ReadDigest
  Pop $CheckedHandle
  System::Call 'kernel32::GetFileSize(p $CheckedHandle, p 0) i .r9'
  StrCmp $9 64 0 digest_failed
  System::Alloc 65
  Pop $Buffer
  StrCmp $Buffer 0 digest_failed
  System::Call 'kernel32::ReadFile(p $CheckedHandle, p $Buffer, i 64, *i .r8, p 0) i .r9'
  StrCmp $9 0 digest_failed
  StrCmp $8 64 0 digest_failed
  System::Call '*$Buffer(&m64 .s)'
  Pop $Digest
  System::Free $Buffer
  StrLen $9 $Digest
  StrCmp $9 64 0 digest_failed
  StrCpy $Index 0
  digest_character:
  StrCpy $Byte $Digest 1 $Index
  StrCmpS $Byte "0" digest_next
  StrCmpS $Byte "1" digest_next
  StrCmpS $Byte "2" digest_next
  StrCmpS $Byte "3" digest_next
  StrCmpS $Byte "4" digest_next
  StrCmpS $Byte "5" digest_next
  StrCmpS $Byte "6" digest_next
  StrCmpS $Byte "7" digest_next
  StrCmpS $Byte "8" digest_next
  StrCmpS $Byte "9" digest_next
  StrCmpS $Byte "a" digest_next
  StrCmpS $Byte "b" digest_next
  StrCmpS $Byte "c" digest_next
  StrCmpS $Byte "d" digest_next
  StrCmpS $Byte "e" digest_next
  StrCmpS $Byte "f" digest_next
  Goto digest_failed
  digest_next:
  IntOp $Index $Index + 1
  IntCmp $Index 64 digest_done digest_character digest_failed
  digest_done:
  Push $Digest
  Return
  digest_failed:
  Call ${PREFIX}Refuse
FunctionEnd

Function ${PREFIX}DeleteHandle
  Pop $CheckedHandle
  System::Call '*(i 1) p .s'
  Pop $Buffer
  StrCmp $Buffer 0 delete_failed
  System::Call 'kernel32::SetFileInformationByHandle(p $CheckedHandle, i 4, p $Buffer, i 4) i .r9'
  System::Free $Buffer
  StrCmp $9 0 delete_failed
  System::Call 'kernel32::CloseHandle(p $CheckedHandle) i .r9'
  StrCmp $9 0 delete_failed
  Return
  delete_failed:
  Call ${PREFIX}Refuse
FunctionEnd

Function ${PREFIX}PinExistingDirectory
  Pop $CheckedPath
  StrCpy $DirectoryAccess 0x80000000
  Call ${PREFIX}OpenDirectory
  Return
FunctionEnd

Function ${PREFIX}PinOwnedDirectory
  Pop $CheckedPath
  StrCpy $DirectoryAccess 0x80010000
  Call ${PREFIX}OpenDirectory
  Return
FunctionEnd

Function ${PREFIX}OpenDirectory
  System::Call 'kernel32::CreateFileW(w "$CheckedPath", i $DirectoryAccess, i 3, p 0, i 3, i 0x02200000, p 0) p .s'
  Pop $CheckedHandle
  StrCmp $CheckedHandle -1 directory_failed
  System::Alloc 8
  Pop $Buffer
  StrCmp $Buffer 0 directory_failed
  System::Call 'kernel32::GetFileInformationByHandleEx(p $CheckedHandle, i 9, p $Buffer, i 8) i .r9'
  StrCmp $9 0 directory_failed
  System::Call '*$Buffer(i .r8)'
  System::Free $Buffer
  IntOp $8 $8 & 0x410
  IntCmp $8 0x10 0 directory_failed directory_failed
  IntCmpU $DirectoryAccess 0x80000000 0 +2 +2
  StrCpy $DirectoryHandles "$CheckedHandle $DirectoryHandles"
  Return
  directory_failed:
  Call ${PREFIX}Refuse
FunctionEnd

Function ${PREFIX}PinChain
  Pop $CheckedPath
  StrCpy $2 $CheckedPath
  StrLen $3 $2
  IntCmp $3 3 chain_root chain_failed chain_part
  StrCpy $4 $2 1 1
  StrCmp $4 ":" 0 chain_failed
  StrCpy $4 $2 1 2
  StrCmp $4 "\" 0 chain_failed
  chain_part:
  StrCpy $4 $2 1 -1
  StrCmp $4 "\" 0 +2
  StrCpy $2 $2 -1
  Push $2
  Call ${PREFIX}PinExistingDirectory
  StrLen $3 $2
  StrCpy $3 $2
  chain_parent:
  StrCpy $3 $3 -1
  StrCpy $4 $3 1 -1
  StrCmp $4 "\" 0 chain_parent
  StrCpy $2 $3
  StrLen $3 $2
  StrCmp $3 3 0 chain_part
  chain_root:
  Push $2
  Call ${PREFIX}PinExistingDirectory
  Return
  chain_failed:
  Call ${PREFIX}Refuse
FunctionEnd

Function ${PREFIX}CheckArguments
  StrCpy $Arguments $CMDLINE
  StrCpy $7 $Arguments 1
  StrCpy $8 0
  StrCmpS $7 '$\"' arguments_quoted arguments_unquoted
  arguments_quoted:
  IntOp $8 $8 + 1
  StrCpy $7 $Arguments 1 $8
  StrCmpS $7 "" arguments_failed
  StrCmpS $7 '$\"' 0 arguments_quoted
  IntOp $8 $8 + 1
  Goto arguments_tail
  arguments_unquoted:
  StrCpy $7 $Arguments 1 $8
  StrCmpS $7 "" arguments_tail
  StrCmpS $7 " " arguments_tail
  IntOp $8 $8 + 1
  Goto arguments_unquoted
  arguments_tail:
  StrCpy $Arguments $Arguments "" $8
  arguments_trim:
  StrCpy $7 $Arguments 1
  StrCmpS $7 " " 0 arguments_compare
  StrCpy $Arguments $Arguments "" 1
  Goto arguments_trim
  arguments_compare:
  StrCmpS $Arguments "" arguments_done
  StrCmpS $Arguments "/S" arguments_done
  !if "${PREFIX}" == "un."
    StrCmpS $Arguments "_?=$LOCALAPPDATA\Programs\ZABOR Hybrid Private" arguments_done
    StrCmpS $Arguments "/S _?=$LOCALAPPDATA\Programs\ZABOR Hybrid Private" arguments_done
  !endif
  Goto arguments_failed
  arguments_done:
  Return
  arguments_failed:
  StrCpy $Failure "private-install-arguments-rejected: only no arguments or /S are allowed. Legacy update, directory overrides and elevation routes are forbidden."
  Call ${PREFIX}Refuse
FunctionEnd

Function ${PREFIX}CheckUserAndWindows
  System::Call 'kernel32::GetCurrentProcess() p .r8'
  System::Call 'advapi32::OpenProcessToken(p r8, i 8, *p .r7) i .r9'
  StrCmp $9 0 user_failed
  System::Call 'advapi32::GetTokenInformation(p r7, i 20, *i .r8, i 4, *i .r6) i .r9'
  StrCmp $9 0 user_failed
  StrCmp $8 0 0 user_failed
  System::Call 'advapi32::GetTokenInformation(p r7, i 29, *i .r8, i 4, *i .r6) i .r9'
  StrCmp $9 0 user_failed
  StrCmp $8 0 0 user_failed
  System::Call 'kernel32::CloseHandle(p r7)'
  System::Call 'kernel32::GetCurrentProcess() p .r8'
  System::Call 'kernel32::IsWow64Process2(p r8, *i .r6, *i .r7) i .r9'
  StrCmp $9 0 user_failed
  StrCmp $7 34404 0 user_failed
  System::Alloc 284
  Pop $Buffer
  StrCmp $Buffer 0 user_failed
  System::Call '*$Buffer(i 284)'
  System::Call 'ntdll::RtlGetVersion(p $Buffer) i .r9'
  StrCmp $9 0 0 user_failed
  System::Call '*$Buffer(i, i .r8, i, i .r7)'
  System::Free $Buffer
  IntCmp $8 10 0 user_failed 0
  IntCmp $7 19041 user_ready user_failed user_ready
  user_ready:
  Return
  user_failed:
  StrCpy $Failure "private-install-user-or-os-rejected: run unelevated as the intended user on Windows 10 build 19041 or newer, x64."
  Call ${PREFIX}Refuse
FunctionEnd

!if "${PREFIX}" == ""
Function ${PREFIX}CheckVCRuntime
  StrCpy $Redirected 0
  System::Call 'kernel32::Wow64DisableWow64FsRedirection(*p .r6) i .r9'
  StrCmp $9 0 vcruntime_failed
  StrCpy $Redirected $6
  IfFileExists "$SYSDIR\msvcp140.dll" 0 vcruntime_failed
  IfFileExists "$SYSDIR\msvcp140_1.dll" 0 vcruntime_failed
  IfFileExists "$SYSDIR\vcruntime140.dll" 0 vcruntime_failed
  IfFileExists "$SYSDIR\vcruntime140_1.dll" 0 vcruntime_failed
  GetDLLVersion "$SYSDIR\vcruntime140.dll" $8 $9
  IntOp $8 $8 >> 16
  IntCmpU $8 14 vcruntime_ready vcruntime_failed vcruntime_ready
  vcruntime_ready:
  StrCmp $Redirected 0 vcruntime_done
  System::Call 'kernel32::Wow64RevertWow64FsRedirection(p r6)'
  vcruntime_done:
  Return
  vcruntime_failed:
  StrCmp $Redirected 0 +2
  System::Call 'kernel32::Wow64RevertWow64FsRedirection(p r6)'
  StrCpy $Failure "private-install-vcruntime-missing: Microsoft Visual C++ 2015-2022 x64 runtime 14 or newer is required. This installer does not download, elevate or redistribute it."
  Call ${PREFIX}Refuse
FunctionEnd

Function ${PREFIX}CheckWebView2
  StrCpy $WebView2Major 0
  ClearErrors
  ReadRegStr $7 HKLM "SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  IfErrors webview2_user
  System::Call 'shlwapi::StrToIntW(w r7) i .r9'
  StrCpy $WebView2Major $9
  webview2_user:
  ClearErrors
  ReadRegStr $7 HKCU "SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}" "pv"
  IfErrors webview2_compare
  System::Call 'shlwapi::StrToIntW(w r7) i .r9'
  IntCmpU $9 $WebView2Major webview2_compare webview2_compare +1
  StrCpy $WebView2Major $9
  webview2_compare:
  IntCmpU $WebView2Major 120 webview2_ready webview2_missing webview2_ready
  webview2_ready:
  Return
  webview2_missing:
  StrCpy $Failure "private-install-webview2-unavailable: Microsoft WebView2 Runtime 120 or newer is required for the intended user. Machine and per-user discovery read the Microsoft EdgeUpdate client registration; no download, machine provisioning or elevation is attempted."
  Call ${PREFIX}Refuse
FunctionEnd
!endif

Function ${PREFIX}CheckProfile
  Pop $5
  Pop $6
  System::Call 'kernel32::GetFileAttributesW(w r6) i .r9 ?e'
  Pop $Result
  StrCmp $9 -1 profile_missing
  Push $6
  Call ${PREFIX}PinChain
  StrCpy $CheckedPath "$6\$5"
  System::Call 'kernel32::CreateFileW(w "$CheckedPath", i 0xC0000000, i 0, p 0, i 3, i 0x00200000, p 0) p .s'
  Pop $CheckedHandle
  StrCmp $CheckedHandle -1 profile_failed
  Call ${PREFIX}CheckFileHandle
  StrCpy $ProfileHandles "$CheckedHandle $ProfileHandles"
  Return
  profile_missing:
  StrCmp $Result 2 profile_absent
  StrCmp $Result 3 0 profile_failed
  profile_absent:
  StrCpy $7 $6
  profile_parent:
  StrCpy $7 $7 -1
  StrCpy $8 $7 1 -1
  StrCmpS $8 "\" 0 profile_parent
  StrCpy $7 $7 -1
  System::Call 'kernel32::GetFileAttributesW(w r7) i .r9 ?e'
  Pop $Result
  StrCmp $9 -1 0 profile_parent_exists
  StrCmp $Result 2 profile_parent
  StrCmp $Result 3 profile_parent profile_failed
  profile_parent_exists:
  Push $7
  Call ${PREFIX}PinChain
  Return
  profile_failed:
  StrCpy $Failure "private-install-profile-in-use-or-unrecognized: close the exact private application. Profiles and WebView data are preserved, never erased."
  Call ${PREFIX}Refuse
FunctionEnd

Function ${PREFIX}CheckRegistration
  System::Call 'advapi32::RegOpenKeyExW(p 0x80000001, w "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private", i 0, i 0x20119, *p .r6) i .r9'
  StrCmp $9 2 registration_missing
  StrCmp $9 0 0 registration_failed
  ClearErrors
  ReadRegStr $7 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "InstallLocation"
  IfErrors registration_missing
  StrCmpS $7 $INSTDIR 0 registration_failed
  ReadRegStr $7 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "DisplayName"
  StrCmpS $7 "ZABOR Hybrid Private" 0 registration_failed
  ReadRegStr $7 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "UninstallString"
  StrCmpS $7 '$\"$INSTDIR\Uninstall.exe$\"' 0 registration_failed
  ReadRegStr $7 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "PrivateOwner"
  !if "${PREFIX}" == ""
    StrCmpS $7 "${PRIVATE_PREVIOUS_SEAL}" 0 registration_failed
  !else
    StrCmpS $7 "${PRIVATE_SEAL}" 0 registration_failed
  !endif
  System::Alloc 1024
  Pop $Buffer
  StrCmp $Buffer 0 registration_failed
  StrCpy $Index 0
  registration_value:
  System::Call 'advapi32::RegEnumValueW(p r6, i $Index, p $Buffer, *i 512, p 0, p 0, p 0, p 0) i .r9'
  StrCmp $9 259 registration_values_done
  StrCmp $9 0 0 registration_failed
  System::Call '*$Buffer(&w512 .r7)'
  StrCmpS $7 "DisplayName" registration_next
  StrCmpS $7 "DisplayVersion" registration_next
  StrCmpS $7 "InstallLocation" registration_next
  StrCmpS $7 "UninstallString" registration_next
  StrCmpS $7 "QuietUninstallString" registration_next
  StrCmpS $7 "DisplayIcon" registration_next
  StrCmpS $7 "PrivateOwner" registration_next
  StrCmpS $7 "PrivateShortcutSha256" registration_next
  StrCmpS $7 "PrivateDesktopShortcutSha256" registration_next
  StrCmpS $7 "NoModify" registration_next
  StrCmpS $7 "NoRepair" registration_next
  Goto registration_failed
  registration_next:
  IntOp $Index $Index + 1
  Goto registration_value
  registration_values_done:
  System::Call 'advapi32::RegEnumKeyExW(p r6, i 0, p $Buffer, *i 512, p 0, p 0, p 0, p 0) i .r9'
  System::Free $Buffer
  System::Call 'advapi32::RegCloseKey(p r6)'
  StrCmp $9 259 0 registration_failed
  StrCmp $Existing 1 0 registration_failed
  Goto registration_run
  registration_missing:
  StrCmp $Existing 0 0 registration_failed
  registration_run:
  System::Call 'advapi32::RegOpenKeyExW(p 0x80000001, w "Software\Microsoft\Windows\CurrentVersion\Run", i 0, i 0x20119, *p .r6) i .r9'
  StrCmp $9 2 registration_ready
  StrCmp $9 0 0 registration_failed
  System::Call 'advapi32::RegQueryValueExW(p r6, w "zabor-hybrid-private", p 0, *i .r8, p 0, *i .r7) i .r9'
  System::Call 'advapi32::RegCloseKey(p r6)'
  StrCmp $9 2 registration_ready
  StrCmp $9 0 0 registration_failed
  StrCmp $8 1 0 registration_failed
  ClearErrors
  ReadRegStr $7 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "zabor-hybrid-private"
  IfErrors registration_ready
  StrCmpS $7 $RunCommand 0 registration_failed
  registration_ready:
  Return
  registration_failed:
  StrCpy $Failure "private-install-registration-collision: an existing target or private registry value is not owned by this exact sealed payload."
  Call ${PREFIX}Refuse
FunctionEnd

Function ${PREFIX}Prepare
  StrCpy $Failure ""
  Call ${PREFIX}CheckArguments
  Call ${PREFIX}CheckUserAndWindows
  !if "${PREFIX}" == ""
    Call ${PREFIX}CheckVCRuntime
    Call ${PREFIX}CheckWebView2
  !endif
  SetShellVarContext current
  SetRegView 64
  StrCpy $LocalRoot "$LOCALAPPDATA"
  StrCpy $RoamingRoot "$APPDATA"
  StrCmp $LocalRoot "" prepare_failed
  StrCmp $RoamingRoot "" prepare_failed
  StrCpy $ProgramsRoot "$LocalRoot\Programs"
  StrCpy $INSTDIR "$ProgramsRoot\ZABOR Hybrid Private"
  StrCpy $PreviousRoot "$ProgramsRoot\ZABOR Hybrid Private.rollback-${PRIVATE_PREVIOUS_SEAL}"
  System::Call 'kernel32::GetFileAttributesW(w "$PreviousRoot") i .r9 ?e'
  Pop $Result
  StrCmp $9 -1 0 retained_transition_pending
  StrCmp $Result 2 +2
  StrCmp $Result 3 0 retained_transition_pending
  Goto retained_transition_absent
  retained_transition_pending:
  StrCpy $Failure "private-install-recovery-required: an authenticated previous-installation transaction is retained. No target, backup or profile was modified. Resolve installed health/recovery before another installation."
  Call ${PREFIX}Refuse
  retained_transition_absent:
  StrCpy $PrivateProfile "$RoamingRoot\zabor-desktop-hybrid-private\native-profile"
  StrCpy $PrivateWebview "$LocalRoot\zabor-desktop-hybrid-private\webview"
  StrCpy $Shortcut "$SMPROGRAMS\ZABOR Hybrid Private.lnk"
  StrCpy $DesktopShortcut "$DESKTOP\ZABOR Hybrid Private.lnk"
  StrCpy $RunCommand '$\"$INSTDIR\zabor-hybrid-private.exe$\" --minimized'
  System::Call 'kernel32::CreateMutexW(p 0, i 1, w "Local\ZABOR.Hybrid.Private.InstallLease") p .s ?e'
  Pop $Result
  Pop $Lease
  StrCmp $Lease 0 prepare_failed
  StrCmp $Result 0 0 prepare_failed
  Push $LocalRoot
  Call ${PREFIX}PinChain
  Push $RoamingRoot
  Call ${PREFIX}PinChain
  System::Call 'kernel32::SetCurrentDirectoryW(w "$LocalRoot") i .r9'
  StrCmp $9 0 prepare_failed
  Push "$SMPROGRAMS"
  Call ${PREFIX}PinChain
  Push "$INSTDIR"
  Push "$PrivateProfile"
  Call ${PREFIX}RejectOverlap
  Push "$INSTDIR"
  Push "$PrivateWebview"
  Call ${PREFIX}RejectOverlap
  Push "$INSTDIR"
  Push "$APPDATA\zabor-desktop"
  Call ${PREFIX}RejectOverlap
  Push "$INSTDIR"
  Push "$LOCALAPPDATA\zabor-desktop"
  Call ${PREFIX}RejectOverlap
  Push "$INSTDIR"
  Push "$APPDATA\zabor-desktop-beta"
  Call ${PREFIX}RejectOverlap
  Push "$INSTDIR"
  Push "$LOCALAPPDATA\zabor-desktop-beta"
  Call ${PREFIX}RejectOverlap
  Push "$INSTDIR"
  Push "$APPDATA\zabor-desktop-native-beta"
  Call ${PREFIX}RejectOverlap
  Push "$INSTDIR"
  Push "$LOCALAPPDATA\zabor-desktop-native-beta"
  Call ${PREFIX}RejectOverlap
  Push "$INSTDIR"
  Push "$APPDATA\zabor-desktop-native-dev"
  Call ${PREFIX}RejectOverlap
  Push "$INSTDIR"
  Push "$LOCALAPPDATA\zabor-desktop-native-dev"
  Call ${PREFIX}RejectOverlap
  Push $PrivateProfile
  Push "profile.lock"
  Call ${PREFIX}CheckProfile
  Push $PrivateWebview
  Push ".hybrid-webview.lock"
  Call ${PREFIX}CheckProfile
  System::Call 'kernel32::GetFileAttributesW(w "$ProgramsRoot") i .r9 ?e'
  Pop $Result
  StrCmp $9 -1 programs_missing
  Push $ProgramsRoot
  Call ${PREFIX}PinExistingDirectory
  Goto programs_ready
  programs_missing:
  StrCmp $Result 2 programs_ready
  StrCmp $Result 3 0 prepare_failed
  programs_ready:
  StrCpy $Existing 0
  System::Call 'kernel32::GetFileAttributesW(w "$INSTDIR") i .r9 ?e'
  Pop $Result
  StrCmp $9 -1 target_missing
  StrCpy $Existing 1
  Push $INSTDIR
  Call ${PREFIX}PinOwnedDirectory
  StrCpy $RootHandle $CheckedHandle
  Call ${PREFIX}ValidateInventory
  Goto target_ready
  target_missing:
  StrCmp $Result 2 target_ready
  StrCmp $Result 3 0 prepare_failed
  target_ready:
  Call ${PREFIX}CheckRegistration
  System::Call 'kernel32::GetFileAttributesW(w "$Shortcut") i .r9 ?e'
  Pop $Result
  StrCmp $9 -1 shortcut_missing
  StrCmp $Existing 1 0 prepare_failed
  ReadRegStr $7 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "PrivateShortcutSha256"
  StrLen $8 $7
  StrCmp $8 64 0 prepare_failed
  Push "$Shortcut"
  Push $7
  Call ${PREFIX}OpenOwnedFile
  Pop $ShortcutHandle
  Goto shortcut_ready
  shortcut_missing:
  StrCmp $Result 2 shortcut_ready
  StrCmp $Result 3 0 prepare_failed
  shortcut_ready:
  Push "$DESKTOP"
  Call ${PREFIX}PinChain
  System::Call 'kernel32::GetFileAttributesW(w "$DesktopShortcut") i .r9 ?e'
  Pop $Result
  StrCmp $9 -1 desktop_shortcut_missing
  StrCmp $Existing 1 0 prepare_failed
  ReadRegStr $7 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "PrivateDesktopShortcutSha256"
  StrLen $8 $7
  StrCmp $8 64 0 prepare_failed
  Push "$DesktopShortcut"
  Push $7
  Call ${PREFIX}OpenOwnedFile
  Pop $DesktopShortcutHandle
  Goto desktop_shortcut_ready
  desktop_shortcut_missing:
  StrCmp $Result 2 desktop_shortcut_ready
  StrCmp $Result 3 0 prepare_failed
  desktop_shortcut_ready:
  Return
  prepare_failed:
  Call ${PREFIX}Refuse
FunctionEnd

Function ${PREFIX}RejectOverlap
  Pop $6
  Pop $5
  StrCmp $5 $6 overlap_failed
  StrCpy $7 "$5\"
  StrLen $8 $7
  StrCpy $9 "$6\" $8
  StrCmp $7 $9 overlap_failed
  StrCpy $7 "$6\"
  StrLen $8 $7
  StrCpy $9 "$5\" $8
  StrCmp $7 $9 overlap_failed
  Return
  overlap_failed:
  StrCpy $Failure "private-install-path-overlap: the fixed private installation overlaps a protected stable, beta, development or profile namespace."
  Call ${PREFIX}Refuse
FunctionEnd

Function ${PREFIX}CloseGuards
  Call ${PREFIX}CloseInventory
  StrCpy $DirectoryHandles "$DirectoryHandles$ProfileHandles"
  StrCpy $ProfileHandles ""
  close_guard_next:
  StrCmp $DirectoryHandles "" close_guard_done
  StrCpy $7 0
  close_guard_character:
  StrCpy $8 $DirectoryHandles 1 $7
  StrCmp $8 " " close_guard_handle
  StrCmp $8 "" close_guard_done
  IntOp $7 $7 + 1
  Goto close_guard_character
  close_guard_handle:
  StrCpy $8 $DirectoryHandles $7
  IntOp $7 $7 + 1
  StrCpy $DirectoryHandles $DirectoryHandles "" $7
  System::Call 'kernel32::CloseHandle(p r8)'
  Goto close_guard_next
  close_guard_done:
  System::Call 'kernel32::ReleaseMutex(p $Lease)'
  System::Call 'kernel32::CloseHandle(p $Lease)'
  StrCpy $Lease 0
FunctionEnd
!macroend

!insertmacro PrivateSafety ""
!insertmacro PrivateSafety "un."
!insertmacro PrivatePayload ""
!insertmacro PrivatePayload "un."

Function .onInit
  StrCpy $LANGUAGE ${LANG_RUSSIAN}
  System::Call 'kernel32::GetUserDefaultUILanguage() i .r9'
  IntOp $9 $9 & 0x3ff
  StrCmp $9 25 +2
  StrCpy $LANGUAGE ${LANG_ENGLISH}
  !if ${PRIVATE_FIXTURE} != 0
    StrCpy $Failure "SYNTHETIC-NOT-A-CLIENT: passive NSIS compile proof only. Installation is permanently disabled."
    Call Refuse
  !endif
  Call Prepare
  InitPluginsDir
FunctionEnd

Function un.onInit
  StrCpy $LANGUAGE ${LANG_RUSSIAN}
  System::Call 'kernel32::GetUserDefaultUILanguage() i .r9'
  IntOp $9 $9 & 0x3ff
  StrCmp $9 25 +2
  StrCpy $LANGUAGE ${LANG_ENGLISH}
  Call un.Prepare
  StrCmp $Existing 1 0 +2
  Return
  Call un.Refuse
FunctionEnd

Function CreatePinnedDirectory
  Pop $CheckedPath
  System::Call 'kernel32::CreateDirectoryW(w "$CheckedPath", p 0) i .r9'
  StrCmp $9 0 create_failed
  Push $CheckedPath
  Call PinOwnedDirectory
  Return
  create_failed:
  Call Refuse
FunctionEnd

!if ${PRIVATE_UPGRADE} != 0
Function RetainPreviousInstallation
  Call ClosePayloadChildHandles
  StrLen $7 $PreviousRoot
  IntOp $8 $7 * 2
  IntOp $9 ${NSIS_MAX_STRLEN} * 2
  IntOp $9 $9 + 12
  System::Alloc $9
  Pop $Buffer
  StrCmp $Buffer 0 transition_failed
  System::Call '*$Buffer(i 0, p 0, i r8)'
  IntOp $9 $Buffer + 12
  System::Call '*$9(&w${NSIS_MAX_STRLEN} "$PreviousRoot")'
  IntOp $9 $8 + 12
  System::Call 'kernel32::SetFileInformationByHandle(p $RootHandle, i 3, p $Buffer, i r9) i .r7'
  System::Free $Buffer
  StrCmp $7 0 transition_failed
  StrCpy $PreviousRootHandle $RootHandle
  StrCpy $RootHandle 0
  StrCpy $TransitionRetained 1
  StrCpy $Failure "private-install-transition-retained: previous authenticated payload is preserved in its fixed rollback directory. Installed health/recovery has not committed this transaction. Profiles were not changed."
  DetailPrint "$Failure"
  StrCpy $Failure ""
  Return
  transition_failed:
  StrCpy $Failure "private-install-transition-rename-failed: original authenticated payload was not deleted. Profiles were preserved."
  Call Refuse
FunctionEnd
!endif

Function CopyNewOwnedFile
  Pop $CopyHash
  Pop $CopyTarget
  Pop $CopySource
  System::Call 'kernel32::CreateFileW(w "$CopySource", i 0x80000000, i 0, p 0, i 3, i 0x00200000, p 0) p .s'
  Pop $SourceHandle
  StrCmp $SourceHandle -1 copy_failed
  StrCpy $CheckedHandle $SourceHandle
  Call CheckFileHandle
  Call HashHandle
  Pop $Digest
  StrCmpS $Digest $CopyHash 0 copy_failed
  System::Call 'kernel32::SetFilePointerEx(p $SourceHandle, l 0, p 0, i 0) i .r9'
  StrCmp $9 0 copy_failed
  System::Call 'kernel32::CreateFileW(w "$CopyTarget", i 0xC0010000, i 0, p 0, i 1, i 0x00200000, p 0) p .s'
  Pop $TargetHandle
  StrCmp $TargetHandle -1 copy_failed
  StrCpy $CheckedHandle $TargetHandle
  Call CheckFileHandle
  System::Alloc 65536
  Pop $CopyBuffer
  StrCmp $CopyBuffer 0 copy_failed
  copy_read:
  System::Call 'kernel32::ReadFile(p $SourceHandle, p $CopyBuffer, i 65536, *i .s, p 0) i .r9'
  Pop $CopyRead
  StrCmp $9 0 copy_failed
  StrCmp $CopyRead 0 copy_done
  System::Call 'kernel32::WriteFile(p $TargetHandle, p $CopyBuffer, i $CopyRead, *i .s, p 0) i .r9'
  Pop $CopyWritten
  StrCmp $9 0 copy_failed
  StrCmp $CopyWritten $CopyRead 0 copy_failed
  Goto copy_read
  copy_done:
  System::Call 'kernel32::FlushFileBuffers(p $TargetHandle) i .r9'
  StrCmp $9 0 copy_failed
  System::Free $CopyBuffer
  System::Call 'kernel32::CloseHandle(p $SourceHandle)'
  StrCpy $CheckedHandle $TargetHandle
  Call HashHandle
  Pop $Digest
  StrCmpS $Digest $CopyHash 0 copy_failed
  Push $TargetHandle
  Return
  copy_failed:
  StrCpy $Failure "private-install-copy-failed: an exact new payload file could not be created or verified. No existing file or profile was overwritten through a pathname."
  Call Refuse
FunctionEnd

Function StampShortcut
  System::Call 'ole32::CoInitializeEx(p 0, i 2) i .r9'
  StrCmp $9 0 shortcut_com_ready
  StrCmp $9 1 0 shortcut_stamp_failed
  shortcut_com_ready:
  System::Call 'ole32::CoCreateInstance(g "{00021401-0000-0000-C000-000000000046}", p 0, i 1, g "{000214F9-0000-0000-C000-000000000046}", *p .r8) i .r9'
  StrCmp $9 0 0 shortcut_stamp_failed
  System::Call '$8->0(g "{0000010B-0000-0000-C000-000000000046}", *p .r7) i .r9'
  StrCmp $9 0 0 shortcut_stamp_failed
  System::Call '$7->5(w "$PLUGINSDIR\PrivateShortcut.lnk", i 2) i .r9'
  StrCmp $9 0 0 shortcut_stamp_failed
  System::Call '$8->0(g "{886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99}", *p .r6) i .r9'
  StrCmp $9 0 0 shortcut_stamp_failed
  System::Alloc 256
  Pop $Buffer
  StrCmp $Buffer 0 shortcut_stamp_failed
  System::Call '*$Buffer(&w128 "com.zabor.hybrid-private")'
  System::Call '*(g "{9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}", i 5) p .r5'
  System::Call '*(i 31, i 0, p $Buffer, i 0) p .r4'
  System::Call '$6->6(p r5, p r4) i .r9'
  StrCmp $9 0 0 shortcut_stamp_failed
  System::Call '$6->7() i .r9'
  StrCmp $9 0 0 shortcut_stamp_failed
  System::Call '$7->6(w "$PLUGINSDIR\PrivateShortcut.lnk", i 1) i .r9'
  StrCmp $9 0 0 shortcut_stamp_failed
  System::Free $4
  System::Free $5
  System::Free $Buffer
  System::Call '$6->2()'
  System::Call '$7->2()'
  System::Call '$8->2()'
  System::Call 'ole32::CoUninitialize()'
  Return
  shortcut_stamp_failed:
  StrCpy $Failure "private-install-shortcut-identity-failed: the private AppUserModelID was not saved. Profiles were preserved."
  Call Refuse
FunctionEnd

Section "Private local client"
  StrCmp $Existing 1 0 new_install
  !if ${PRIVATE_UPGRADE} == 0
    DetailPrint "Этот private-комплект уже установлен и проверен. Программа и профили не изменены; продолжается настройка допуска."
    SetErrorLevel 0
    Goto install_done
  !endif
  !insertmacro PrivateRetainPrevious
  StrCpy $Existing 0
  new_install:
  System::Call 'kernel32::GetFileAttributesW(w "$ProgramsRoot") i .r9'
  StrCmp $9 -1 0 +3
  Push $ProgramsRoot
  Call CreatePinnedDirectory
  Push $INSTDIR
  Call CreatePinnedDirectory
  StrCpy $RootHandle $CheckedHandle
  Goto install_payload
  install_payload:
  ClearErrors
  SetOverwrite off
  !insertmacro PrivateExtract
  WriteUninstaller "$PLUGINSDIR\PrivateUninstall.exe"
  IfErrors install_write_failed
  System::Call 'kernel32::CreateFileW(w "$PLUGINSDIR\PrivateUninstall.exe", i 0x80000000, i 0, p 0, i 3, i 0x00200000, p 0) p .s'
  Pop $CheckedHandle
  StrCmp $CheckedHandle -1 install_write_failed
  Call CheckFileHandle
  Call HashHandle
  Pop $Digest
  System::Call 'kernel32::CloseHandle(p $CheckedHandle)'
  Push "$PLUGINSDIR\PrivateUninstall.exe"
  Push "$INSTDIR\Uninstall.exe"
  Push $Digest
  Call CopyNewOwnedFile
  Pop $UninstallerHandle
  FileOpen $0 "$PLUGINSDIR\private-uninstaller.sha256" w
  IfErrors install_write_failed
  FileWrite $0 "$Digest"
  IfErrors install_write_failed
  FileClose $0
  System::Call 'kernel32::CreateFileW(w "$PLUGINSDIR\private-uninstaller.sha256", i 0x80000000, i 0, p 0, i 3, i 0x00200000, p 0) p .s'
  Pop $CheckedHandle
  StrCmp $CheckedHandle -1 install_write_failed
  Call CheckFileHandle
  Call HashHandle
  Pop $Digest
  System::Call 'kernel32::CloseHandle(p $CheckedHandle)'
  Push "$PLUGINSDIR\private-uninstaller.sha256"
  Push "$INSTDIR\.private-uninstaller.sha256"
  Push $Digest
  Call CopyNewOwnedFile
  Pop $DigestHandle
  StrCmp $ShortcutHandle "" shortcut_install
  StrCmp $ShortcutHandle 0 shortcut_install
  Push $ShortcutHandle
  Call DeleteHandle
  StrCpy $ShortcutHandle 0
  shortcut_install:
  ClearErrors
  CreateShortcut "$PLUGINSDIR\PrivateShortcut.lnk" "$INSTDIR\zabor-hybrid-private.exe" "" "$INSTDIR\zabor-hybrid-private.exe" 0 SW_SHOWNORMAL "" "ZABOR Hybrid Private (unsigned local)"
  IfErrors install_write_failed
  Call CheckDirectoryInventory
  Call StampShortcut
  Push "$PLUGINSDIR\PrivateShortcut.lnk"
  Push ""
  Call OpenOwnedFile
  Pop $CheckedHandle
  Call HashHandle
  Pop $Digest
  System::Call 'kernel32::CloseHandle(p $CheckedHandle)'
  Push "$PLUGINSDIR\PrivateShortcut.lnk"
  Push "$Shortcut"
  Push $Digest
  Call CopyNewOwnedFile
  Pop $ShortcutHandle
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "PrivateShortcutSha256" "$Digest"
  StrCmp $DesktopShortcutHandle "" desktop_shortcut_install
  StrCmp $DesktopShortcutHandle 0 desktop_shortcut_install
  Push $DesktopShortcutHandle
  Call DeleteHandle
  StrCpy $DesktopShortcutHandle 0
  desktop_shortcut_install:
  Push "$PLUGINSDIR\PrivateShortcut.lnk"
  Push "$DesktopShortcut"
  Push $Digest
  Call CopyNewOwnedFile
  Pop $DesktopShortcutHandle
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "PrivateDesktopShortcutSha256" "$Digest"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "DisplayName" "ZABOR Hybrid Private"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "DisplayVersion" "${PRIVATE_VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "UninstallString" '$\"$INSTDIR\Uninstall.exe$\"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "QuietUninstallString" '$\"$INSTDIR\Uninstall.exe$\" /S'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "DisplayIcon" "$INSTDIR\zabor-hybrid-private.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "PrivateOwner" "${PRIVATE_SEAL}"
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private" "NoRepair" 1
  IfErrors install_write_failed
  DetailPrint "Unsigned local private payload installed. Native profile and WebView data preserved. Only protected admission setup follows; public release and update are disabled."
  SetErrorLevel 0
  Goto install_done
  install_write_failed:
  StrCpy $Failure "private-install-write-failed: installation is incomplete. Profiles were preserved. Do not launch the client until this owned payload is repaired and accepted."
  Call Refuse
  install_done:
SectionEnd

Function .onInstSuccess
  IfSilent 0 inst_success_done
  Call PrivateSetup
  StrCmp $Result 0 0 +2
  SetErrorLevel 0
  inst_success_done:
FunctionEnd

Function PrivateDirectoryShow
  GetDlgItem $0 $HWNDPARENT 1019
  EnableWindow $0 0
  GetDlgItem $0 $HWNDPARENT 1001
  EnableWindow $0 0
FunctionEnd

Function PrivateDirectoryLeave
  StrCmpS $INSTDIR "$LOCALAPPDATA\Programs\ZABOR Hybrid Private" directory_valid
  MessageBox MB_OK|MB_ICONSTOP "$(PrivateFixedDirectory)"
  Abort
  directory_valid:
FunctionEnd

Function PrivateActivationPage
  !if ${PRIVATE_FIXTURE} == 0
  !if ${PRIVATE_UPGRADE} == 0
  StrCmp $SetupReady 1 0 +2
  Abort
  !endif
  !endif
  !insertmacro MUI_HEADER_TEXT "$(PrivateActivationTitle)" ""
  nsDialogs::Create 1018
  Pop $ActivationDialog
  ${NSD_CreateLabel} 0 0 100% 100% "$(PrivateActivationText)"
  Pop $0
  nsDialogs::Show
FunctionEnd

Function PrivateActivationLeave
  Call PrivateSetup
  StrCmp $Result 0 activation_ready
  MessageBox MB_OK|MB_ICONSTOP "$(PrivateSetupFailed)"
  Abort
  activation_ready:
FunctionEnd

Function PrivateSetup
  StrCpy $Result 0
  Call CloseGuards
  !if ${PRIVATE_UPGRADE} != 0
  System::Call 'kernel32::CloseHandle(p $PreviousRootHandle)'
  !endif
  !if ${PRIVATE_FIXTURE} == 0
  !if ${PRIVATE_UPGRADE} == 0
    Push "$INSTDIR"
    Call PinChain
    System::Call 'kernel32::CreateFileW(w "$INSTDIR\zabor-hybrid-private.exe", i 0x80000000, i 1, p 0, i 3, i 0x00200000, p 0) p .s'
    Pop $SetupHandle
    StrCmp $SetupHandle -1 setup_failed
    StrCpy $CheckedHandle $SetupHandle
    Call CheckFileHandle
    Call HashHandle
    Pop $Digest
    StrCmpS $Digest "${PRIVATE_EXECUTABLE_SHA256}" 0 setup_failed
    ClearErrors
    IfSilent setup_silent
    ExecWait '$\"$INSTDIR\zabor-hybrid-private.exe$\" --private-setup' $Result
    Goto setup_result
    setup_silent:
    ExecWait '$\"$INSTDIR\zabor-hybrid-private.exe$\" --private-check-admission' $Result
    setup_result:
    IfErrors setup_failed
    StrCmp $Result 0 0 setup_failed
    System::Call 'kernel32::CloseHandle(p $SetupHandle)'
    StrCpy $SetupHandle 0
    Call CloseGuards
    DetailPrint "ZABOR Hybrid Private установлен. Допуск защищён Windows для текущего пользователя. Запустите приложение из меню Пуск и войдите в свой аккаунт."
    StrCpy $SetupReady 1
    StrCpy $Result 0
    SetErrorLevel 0
    Return
    setup_failed:
    System::Call 'kernel32::CloseHandle(p $SetupHandle)'
    StrCpy $SetupHandle 0
    Call CloseGuards
    StrCpy $Failure "$(PrivateSetupFailed)"
    DetailPrint "$Failure"
    StrCpy $Result 1
    SetErrorLevel 1
  !endif
  !endif
FunctionEnd

Function PrivateLaunch
  Call CloseGuards
  !if ${PRIVATE_FIXTURE} == 0
  !if ${PRIVATE_UPGRADE} == 0
  StrCmp $SetupReady 1 0 launch_done
  !endif
  !endif
  SetOutPath "$INSTDIR"
  Exec '$\"$INSTDIR\zabor-hybrid-private.exe$\"'
  !if ${PRIVATE_FIXTURE} == 0
  !if ${PRIVATE_UPGRADE} == 0
  launch_done:
  !endif
  !endif
FunctionEnd

Function .onGUIEnd
  Call CloseGuards
FunctionEnd

Function .onInstFailed
  Call CloseGuards
  !if ${PRIVATE_UPGRADE} != 0
  System::Call 'kernel32::CloseHandle(p $PreviousRootHandle)'
  !endif
FunctionEnd

Function un.onUninstSuccess
  Call un.CloseGuards
FunctionEnd

Function un.onUninstFailed
  Call un.CloseGuards
FunctionEnd

Section "Uninstall"
  Call un.DeleteInventory
  !insertmacro PrivateRemoveEmptyDirectories
  Push $RootHandle
  Call un.DeleteHandle
  StrCpy $RootHandle 0
  StrCmp $ShortcutHandle "" uninstall_shortcut_done
  StrCmp $ShortcutHandle 0 uninstall_shortcut_done
  Push $ShortcutHandle
  Call un.DeleteHandle
  StrCpy $ShortcutHandle 0
  uninstall_shortcut_done:
  StrCmp $DesktopShortcutHandle "" uninstall_desktop_shortcut_done
  StrCmp $DesktopShortcutHandle 0 uninstall_desktop_shortcut_done
  Push $DesktopShortcutHandle
  Call un.DeleteHandle
  StrCpy $DesktopShortcutHandle 0
  uninstall_desktop_shortcut_done:
  ClearErrors
  ReadRegStr $7 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "zabor-hybrid-private"
  IfErrors uninstall_run_done
  StrCmpS $7 $RunCommand 0 uninstall_remove_failed
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "zabor-hybrid-private"
  IfErrors uninstall_remove_failed
  uninstall_run_done:
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\com.zabor.hybrid-private"
  IfErrors uninstall_remove_failed
  DetailPrint "Only exact sealed private payload, empty owned application directories and private registration removed. Native profile and WebView data preserved."
  SetErrorLevel 0
  Goto uninstall_done
  uninstall_remove_failed:
  StrCpy $Failure "private-uninstall-incomplete: unexpected remaining private registration. Profiles were preserved; no recursive cleanup or process termination was attempted."
  Call un.Refuse
  uninstall_done:
SectionEnd
