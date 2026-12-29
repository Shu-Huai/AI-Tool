# -*- coding: utf-8 -*-
Unicode true
!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!include "x64.nsh"

!ifndef MEMORY_RUNTIME_DIR
  !error "MEMORY_RUNTIME_DIR must point to the prepared resources\memory-runtime directory."
!endif

!define APP "AI Tool"
!define APP_EXE "AI Tool.exe"
!define UNINSTALL_EXE "Uninstall AI Tool.exe"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\AI Tool"

Name "${APP}"
OutFile "${SETUP_EXE}"
InstallDir "$PROGRAMFILES64\${APP}"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
SetOverwrite try
VIProductVersion "${WINDOWS_VERSION}"
VIAddVersionKey /LANG=2052 "ProductName" "${APP}"
VIAddVersionKey /LANG=2052 "FileDescription" "AI Tool 安装程序"
VIAddVersionKey /LANG=2052 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=2052 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=2052 "LegalCopyright" "AI Tool"

!define MUI_ICON "${APP_ICON}"
!define MUI_UNICON "${APP_ICON}"
!insertmacro MUI_PAGE_WELCOME
!define MUI_PAGE_CUSTOMFUNCTION_PRE SelectInstallDirectory
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

Var RegisteredDir
Var Stage
Var CreatedUninstaller
Var CreatedShortcut
Var PreviousVersion
Var WroteVersion

!macro Fail CODE TEXT
    SetErrorLevel ${CODE}
    MessageBox MB_OK|MB_ICONSTOP "${TEXT}" /SD IDOK
    Abort
!macroend

!macro LockInstaller
    ; Keep the mutex handle until process exit so setup and uninstall cannot overlap.
    System::Call 'kernel32::CreateMutexW(p 0, i 0, w "Global\AI Tool Setup") p .r0 ?e'
    Pop $1
    ${If} $0 == 0
    ${OrIf} $1 == 183
        !insertmacro Fail 7 "另一个 AI Tool 安装或卸载正在进行，请等待完成后再试。"
    ${EndIf}
!macroend

Function .onInit
    ${IfNot} ${IsNativeAMD64}
        !insertmacro Fail 2 "此安装程序适用于 Windows x64。"
    ${EndIf}
    !insertmacro LockInstaller
    SetRegView 64
    SetShellVarContext all
    ReadRegStr $RegisteredDir HKLM "${UNINSTALL_KEY}" "InstallLocation"
    ${GetParameters} $0
    ClearErrors
    ${GetOptions} $0 "/UPDATE" $1
    ${IfNot} ${Errors}
        ${If} $RegisteredDir == ""
            !insertmacro Fail 3 "找不到已注册的 AI Tool 安装。请先运行安装向导。"
        ${EndIf}
        ${IfNot} ${FileExists} "$RegisteredDir\${APP_EXE}"
            !insertmacro Fail 3 "注册的 AI Tool 程序文件已缺失。请运行安装向导修复。"
        ${EndIf}
    ${EndIf}
    ${If} $RegisteredDir != ""
        StrCpy $INSTDIR $RegisteredDir
    ${EndIf}
FunctionEnd

Function SelectInstallDirectory
    ${If} $RegisteredDir != ""
        Abort
    ${EndIf}
FunctionEnd

Section "安装"
    ClearErrors
    SetOutPath "$INSTDIR"
    GetTempFileName $Stage "$INSTDIR"
    IfErrors stage_failed
    File /oname=$Stage "${APP_BINARY}"
    IfErrors stage_failed

    ; Semantic memory runtime payload (model, ONNX Runtime and license files).
    ClearErrors
    SetOverwrite on
    SetOutPath "$INSTDIR\resources\memory-runtime"
    File /r "${MEMORY_RUNTIME_DIR}\*.*"
    IfErrors stage_failed
    SetOverwrite try
    SetOutPath "$INSTDIR"

    ; Prepare uninstall metadata first so the final application-file replacement is the commit.
    ${IfNot} ${FileExists} "$INSTDIR\${UNINSTALL_EXE}"
        GetTempFileName $2 "$INSTDIR"
        IfErrors metadata_failed
        WriteUninstaller "$2"
        ${If} ${Errors}
            Delete "$2"
            Goto metadata_failed
        ${EndIf}
        System::Call 'kernel32::MoveFileExW(w r2, w "$INSTDIR\${UNINSTALL_EXE}", i 8) i .r0'
        ${If} $0 == 0
            Delete "$2"
            Goto metadata_failed
        ${EndIf}
        StrCpy $CreatedUninstaller 1
    ${EndIf}
    ${IfNot} ${FileExists} "$SMPROGRAMS\${APP}.lnk"
        ClearErrors
        CreateShortcut "$SMPROGRAMS\${APP}.lnk" "$INSTDIR\${APP_EXE}"
        IfErrors metadata_failed
        StrCpy $CreatedShortcut 1
    ${EndIf}
    ${If} $RegisteredDir == ""
        ClearErrors
        WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayName" "${APP}"
        WriteRegStr HKLM "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
        WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE}"
        WriteRegStr HKLM "${UNINSTALL_KEY}" "UninstallString" '$\"$INSTDIR\${UNINSTALL_EXE}$\"'
        WriteRegStr HKLM "${UNINSTALL_KEY}" "QuietUninstallString" '$\"$INSTDIR\${UNINSTALL_EXE}$\" /S'
        WriteRegDWORD HKLM "${UNINSTALL_KEY}" "NoModify" 1
        WriteRegDWORD HKLM "${UNINSTALL_KEY}" "NoRepair" 1
        IfErrors metadata_failed
    ${EndIf}
    ReadRegStr $PreviousVersion HKLM "${UNINSTALL_KEY}" "DisplayVersion"
    ClearErrors
    WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
    IfErrors metadata_failed
    StrCpy $WroteVersion 1

    ; The complete payload is on the same volume. One rename either swaps it in or
    ; leaves the current executable intact, including when the old process still has it open.
    System::Call 'kernel32::MoveFileExW(w "$Stage", w "$INSTDIR\${APP_EXE}", i 9) i .r0'
    ${If} $0 == 0
        Call RollBackInstall
        !insertmacro Fail 5 "无法替换 AI Tool 程序文件。请从托盘退出正在运行的 AI Tool 后重试。"
    ${EndIf}
    SetErrorLevel 0
    Goto done

metadata_failed:
    Call RollBackInstall
    !insertmacro Fail 6 "无法写入 AI Tool 安装信息，请检查安装目录和系统权限。"
stage_failed:
    Call RollBackInstall
    !insertmacro Fail 4 "无法写入 AI Tool 程序文件，请检查安装目录和剩余磁盘空间。请从托盘退出正在运行的 AI Tool，并确认安装目录可写后重试。"
done:
SectionEnd

Function RollBackInstall
    ${If} $Stage != ""
        Delete "$Stage"
    ${EndIf}
    ${If} $CreatedShortcut == 1
        Delete "$SMPROGRAMS\${APP}.lnk"
    ${EndIf}
    ${If} $CreatedUninstaller == 1
        Delete "$INSTDIR\${UNINSTALL_EXE}"
    ${EndIf}
    ${If} $RegisteredDir == ""
        DeleteRegKey HKLM "${UNINSTALL_KEY}"
        RMDir /r "$INSTDIR\resources\memory-runtime"
        RMDir "$INSTDIR\resources"
        SetOutPath "$TEMP"
        RMDir "$INSTDIR"
    ${ElseIf} $WroteVersion == 1
        ${If} $PreviousVersion == ""
            DeleteRegValue HKLM "${UNINSTALL_KEY}" "DisplayVersion"
        ${Else}
            WriteRegStr HKLM "${UNINSTALL_KEY}" "DisplayVersion" "$PreviousVersion"
        ${EndIf}
    ${EndIf}
FunctionEnd

Function un.onInit
    !insertmacro LockInstaller
    SetRegView 64
    SetShellVarContext all
FunctionEnd

Section "Uninstall"
    ClearErrors
    Delete "$INSTDIR\${APP_EXE}"
    ${If} ${Errors}
        !insertmacro Fail 5 "请从托盘退出正在运行的 AI Tool，然后重试卸载。"
    ${EndIf}
    ReadRegStr $RegisteredDir HKLM "${UNINSTALL_KEY}" "InstallLocation"
    ${If} $RegisteredDir == $INSTDIR
        Delete "$SMPROGRAMS\${APP}.lnk"
        DeleteRegKey HKLM "${UNINSTALL_KEY}"
    ${EndIf}
    Delete "$INSTDIR\${UNINSTALL_EXE}"
    RMDir /r "$INSTDIR\resources\memory-runtime"
    RMDir "$INSTDIR\resources"
    SetOutPath "$TEMP"
    RMDir "$INSTDIR"
    SetErrorLevel 0
SectionEnd
