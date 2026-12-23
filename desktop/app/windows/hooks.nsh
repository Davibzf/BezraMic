; Ganchos do instalador NSIS do Bezra Mic, incluídos por desktop/packaging/windows/installer.nsi
; (os mesmos nomes de macro do Tauri, que gerava o instalador até a 1.3.6).
;
; O instalador é por usuário (roda sem privilégios de administrador).
; Os passos que precisam de administrador pedem a permissão do Windows (UAC) só para eles.

; Câmera virtual "Bezra Cam" (filtro DirectShow; ver desktop/vcam).
!define BEZRA_CAM_CLSID "{4D4E7DB2-F31B-466F-AE5A-D6B930FB4128}"
!define BEZRA_CAM_DIR "$INSTDIR\resources\vcam"
!define BEZRA_CAM_X64 "$INSTDIR\resources\vcam\bezra-cam-x64.dll"
!define BEZRA_CAM_X86 "$INSTDIR\resources\vcam\bezra-cam-x86.dll"

; Lê em $R9 a DLL registrada para a câmera no computador (HKLM, visão de 64 bits).
!macro BEZRA_CAM_READ_MACHINE
  SetRegView 64
  ReadRegStr $R9 HKLM "SOFTWARE\Classes\CLSID\${BEZRA_CAM_CLSID}\InprocServer32" ""
  SetRegView lastused
!macroend

; Lê em $R8 a DLL registrada só para o usuário atual (HKCU).
!macro BEZRA_CAM_READ_USER
  SetRegView 64
  ReadRegStr $R8 HKCU "Software\Classes\CLSID\${BEZRA_CAM_CLSID}\InprocServer32" ""
  SetRegView lastused
!macroend

; Executa o regsvr32 de 64 e de 32 bits como administrador, com uma única confirmação do UAC.
; $0 = "" para registrar ou "/u" para remover.
!macro BEZRA_CAM_REGSVR_ELEVATED
  ${If} ${RunningX64}
    ${DisableX64FSRedirection}
  ${EndIf}
  ; Caminhos absolutos: nada é procurado na pasta do instalador (ex.: Downloads).
  ExecShellWait "runas" "$SYSDIR\cmd.exe" '/d /c ""$SYSDIR\regsvr32.exe" /s $0 "${BEZRA_CAM_X64}" & "$WINDIR\SysWOW64\regsvr32.exe" /s $0 "${BEZRA_CAM_X86}""' SW_HIDE
  ${If} ${RunningX64}
    ${EnableX64FSRedirection}
  ${EndIf}
!macroend

; Atualização com algum app usando a câmera (Discord, navegador...): a DLL antiga está carregada
; e não pode ser sobrescrita, mas pode ser renomeada. Assim a cópia da nova versão não falha e o
; registro (que aponta para o mesmo caminho) continua valendo.
!macro BEZRA_CAM_FREE_FILE FILE
  ${If} ${FileExists} "${FILE}"
    ClearErrors
    Delete "${FILE}"
    ${If} ${FileExists} "${FILE}"
      System::Call 'kernel32::GetTickCount()i.r1'
      Rename "${FILE}" "${FILE}.old$1"
      Delete /REBOOTOK "${FILE}.old$1"
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro BEZRA_CAM_FREE_FILE "${BEZRA_CAM_X64}"
  !insertmacro BEZRA_CAM_FREE_FILE "${BEZRA_CAM_X86}"
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Microfone virtual: baixa o VB-CABLE oficial (gratuito, da VB-Audio), confere a assinatura e
  ; instala. Se já estiver instalado, não faz nada. Se o usuário recusar a permissão do Windows,
  ; o app oferece instalar depois, com um clique.
  ; (BEZRA_INSTALLER_SKIP_VMIC=1 pula este passo: usado só no teste automático do instalador.)
  ReadEnvStr $1 BEZRA_INSTALLER_SKIP_VMIC
  ${If} $1 != "1"
    DetailPrint "Instalando o microfone virtual (VB-CABLE)..."
    ; Caminho absoluto do PowerShell: sem ele o Windows procuraria "powershell.exe" primeiro na
    ; pasta do instalador (ex.: Downloads), onde um arquivo plantado seria executado.
    ; ExecutionPolicy Bypass vale só para este processo e só para o script instalado com o app.
    nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\resources\windows\install-virtual-mic.ps1"'
    Pop $0
    DetailPrint "Microfone virtual: código $0"
  ${EndIf}

  ; Câmera virtual (Bezra Cam), em dois registros que apontam para a mesma DLL:
  ; 1) só para este usuário (HKCU), sem administrador: sempre funciona e já basta para os apps
  ;    comuns (Discord, Zoom, Teams, OBS, Chrome/Edge);
  ; 2) para o computador (HKLM), com uma confirmação do UAC: cobre também apps rodando como
  ;    administrador. Se for recusado, fica só o registro 1 (o app pode refazer depois).
  ; Numa atualização em que os registros já apontam para esta pasta, não pede nada.
  ${If} ${FileExists} "${BEZRA_CAM_X64}"
    !insertmacro BEZRA_CAM_READ_USER
    ${If} $R8 != "${BEZRA_CAM_X64}"
      nsExec::Exec '"$SYSDIR\regsvr32.exe" /s /n /i:user "${BEZRA_CAM_X64}"'
      Pop $1
      ${If} ${RunningX64}
        nsExec::Exec '"$WINDIR\SysWOW64\regsvr32.exe" /s /n /i:user "${BEZRA_CAM_X86}"'
        Pop $2
      ${EndIf}
      DetailPrint "Câmera virtual (Bezra Cam): registrada para este usuário (código $1)"
    ${EndIf}
    !insertmacro BEZRA_CAM_READ_MACHINE
    ${If} $R9 == "${BEZRA_CAM_X64}"
      DetailPrint "Câmera virtual (Bezra Cam): já registrada no computador"
    ${Else}
      DetailPrint "Registrando a câmera virtual (Bezra Cam) para todos os apps..."
      StrCpy $0 ""
      !insertmacro BEZRA_CAM_REGSVR_ELEVATED
      !insertmacro BEZRA_CAM_READ_MACHINE
      ${If} $R9 == "${BEZRA_CAM_X64}"
        DetailPrint "Câmera virtual: registrada para todos os apps"
      ${Else}
        DetailPrint "Câmera virtual: permissão de administrador recusada; fica só o registro do usuário"
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; Numa atualização os arquivos são trocados no mesmo lugar: o registro continua válido.
  ${If} $UpdateMode <> 1
    !insertmacro BEZRA_CAM_READ_MACHINE
    ${If} $R9 == "${BEZRA_CAM_X64}"
      DetailPrint "Removendo a câmera virtual (Bezra Cam)..."
      StrCpy $0 "/u"
      !insertmacro BEZRA_CAM_REGSVR_ELEVATED
    ${EndIf}
    !insertmacro BEZRA_CAM_READ_USER
    ${If} $R8 == "${BEZRA_CAM_X64}"
      nsExec::Exec '"$SYSDIR\regsvr32.exe" /s /u /n /i:user "${BEZRA_CAM_X64}"'
      Pop $1
      ${If} ${RunningX64}
        nsExec::Exec '"$WINDIR\SysWOW64\regsvr32.exe" /s /u /n /i:user "${BEZRA_CAM_X86}"'
        Pop $1
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; DLL ainda carregada por algum app: apaga na próxima reinicialização.
  ${If} $UpdateMode <> 1
    ${If} ${FileExists} "${BEZRA_CAM_X64}"
      Delete /REBOOTOK "${BEZRA_CAM_X64}"
    ${EndIf}
    ${If} ${FileExists} "${BEZRA_CAM_X86}"
      Delete /REBOOTOK "${BEZRA_CAM_X86}"
    ${EndIf}
    RMDir "${BEZRA_CAM_DIR}"
  ${EndIf}
!macroend
