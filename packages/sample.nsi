; Test product as an NSIS package. Per user, or per machine with /DMACHINE.
; The uninstaller leaves settings, a cache and one plug-in behind, as many vendors do.
Unicode true
!include LogicLib.nsh
!define PRODUCT "Sakjofix NSIS"
Name "${PRODUCT}"
!ifdef MACHINE
  OutFile "${OUT}\sample-nsis-machine.exe"
  RequestExecutionLevel admin
  InstallDir "$PROGRAMFILES64\${PRODUCT}"
  !define ROOT HKLM
!else
  OutFile "${OUT}\sample-nsis.exe"
  RequestExecutionLevel user
  InstallDir "$LOCALAPPDATA\Programs\${PRODUCT}"
  !define ROOT HKCU
!endif
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles
Var Key
Var Data
!macro Names
  SetRegView 64
  ReadEnvStr $Key SAKJO_FIXTURE_KEY
  ${If} $Key == ""
    StrCpy $Key "SakjoFixture-nsis"
  ${EndIf}
  ReadEnvStr $Data APPDATA
!macroend
Function .onInit
  !insertmacro Names
FunctionEnd
Function un.onInit
  !insertmacro Names
  ; Stands for a user who presses Cancel.
  ${If} ${FileExists} "$INSTDIR\cancel"
    SetErrorLevel 1
    Quit
  ${EndIf}
FunctionEnd
!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall"
!define RUN "Software\Microsoft\Windows\CurrentVersion\Run"
Section
  SetOutPath "$INSTDIR"
  File "${OUT}\nsis\sample.exe"
  File "${OUT}\payload\engine.dll"
  File "${OUT}\payload\cacert.pem"
  SetOutPath "$INSTDIR\plugins"
  File "${OUT}\payload\effect.dll"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateDirectory "$Data\Microsoft\Windows\Start Menu\Programs"
  CreateShortcut "$Data\Microsoft\Windows\Start Menu\Programs\${PRODUCT}.lnk" "$INSTDIR\sample.exe"
  WriteRegStr ${ROOT} "${UNINST}\$Key" "DisplayName" "${PRODUCT}"
  WriteRegStr ${ROOT} "${UNINST}\$Key" "Publisher" "Sakjo Fixtures"
  WriteRegStr ${ROOT} "${UNINST}\$Key" "InstallLocation" "$INSTDIR"
  WriteRegStr ${ROOT} "${UNINST}\$Key" "DisplayIcon" "$INSTDIR\sample.exe"
  WriteRegStr ${ROOT} "${UNINST}\$Key" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr ${ROOT} "${RUN}" "$Key" '"$INSTDIR\sample.exe"'
SectionEnd
Section "Uninstall"
  Sleep 400
  Delete "$INSTDIR\sample.exe"
  Delete "$INSTDIR\engine.dll"
  Delete "$INSTDIR\cacert.pem"
  Delete "$INSTDIR\uninstall.exe"
  Delete "$Data\Microsoft\Windows\Start Menu\Programs\${PRODUCT}.lnk"
  DeleteRegValue ${ROOT} "${RUN}" "$Key"
  DeleteRegKey ${ROOT} "${UNINST}\$Key"
SectionEnd
