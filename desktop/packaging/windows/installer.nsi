; Instalador do Bezra Mic para Windows (NSIS 3, por usuário, sem administrador).
;
; Baseado no modelo NSIS do Tauri 2 (tauri-apps/tauri, crates/tauri-bundler/src/bundle/windows/nsis,
; versão tauri-cli-v2.13.0; licença MIT/Apache-2.0, © Tauri Programme within The Commons
; Conservancy), que gerava o instalador até a versão 1.3.6. Mantém os MESMOS caminhos, chaves de
; registro e nome do executável, para a versão nova se instalar por cima da 1.3.6 sem desinstalar:
;
;   pasta           $LOCALAPPDATA\Bezra Mic   (ou a que estiver em HKCU\Software\Bezratech\Bezra Mic)
;   executável      bezra-mic.exe
;   desinstalação   HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Bezra Mic
;   atalhos         $SMPROGRAMS\Bezra Mic.lnk e $DESKTOP\Bezra Mic.lnk (AppUserModelId br.com.bezratech.mic)
;
; Parâmetros de linha de comando (os mesmos do instalador do Tauri):
;   /S        silencioso            /P       passivo (só a barra de progresso)
;   /UPDATE   atualização: não cria atalhos novos nem desfaz o registro da câmera
;   /R        reabre o app ao terminar (só com /S ou /P)   /ARGS ...  argumentos para o app
;   /NS       sem atalhos           /D=pasta  pasta de instalação (último parâmetro)
; O app 1.3.6 (e o 1.4) atualiza executando "Setup.exe /S /R /UPDATE" e fechando em seguida.
;
; Uso (ver desktop/packaging/README.md):
;   makensis -DVERSION=1.4.0 -DBINARY=<bezra-mic.exe> -DAPPDIR=<desktop/app> -DVCAMDIR=<desktop/vcam/bin>
;            -DOUTFILE=<saída.exe> installer.nsi
;
; Não usa plugins de terceiros (só os que vêm com o NSIS): compila igual no Windows e no Linux.

Unicode true
ManifestDPIAware true
ManifestDPIAwareness PerMonitorV2
SetCompressor /SOLID lzma
RequestExecutionLevel user

!ifndef VERSION
  !error "Passe -DVERSION=X.Y.Z (versão de desktop/Cargo.toml)"
!endif
!ifndef BINARY
  !error "Passe -DBINARY=caminho do bezra-mic.exe"
!endif
!ifndef APPDIR
  !error "Passe -DAPPDIR=caminho de desktop/app"
!endif
!ifndef VCAMDIR
  !error "Passe -DVCAMDIR=caminho de desktop/vcam/bin"
!endif
!ifndef OUTFILE
  !define OUTFILE "BezraMic-Windows-Setup.exe"
!endif
; Versão numérica X.Y.Z.0 para o recurso de versão do .exe (sem o sufixo -beta etc.).
!ifndef VERSIONWITHBUILD
  !searchparse /noerrors "${VERSION}-" "" VER_MAIN "-"
  !define VERSIONWITHBUILD "${VER_MAIN}.0"
!endif

!define PRODUCTNAME "Bezra Mic"
!define MANUFACTURER "Bezratech"
!define BUNDLEID "br.com.bezratech.mic"
!define MAINBINARYNAME "bezra-mic"
!define HOMEPAGE "https://www.bezratech.com.br"
!define COPYRIGHT "© 2026 Bezratech"
!define WINDOWSUNINSTKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall"
!define UNINSTKEY "${WINDOWSUNINSTKEY}\${PRODUCTNAME}"
!define MANUKEY "Software\${MANUFACTURER}"
!define MANUPRODUCTKEY "${MANUKEY}\${PRODUCTNAME}"
!define MAINEXE "$INSTDIR\${MAINBINARYNAME}.exe"

!include MUI2.nsh
!include LogicLib.nsh
!include FileFunc.nsh
!include WordFunc.nsh
!include x64.nsh
!include "Win\COM.nsh"
!include "Win\Propkey.nsh"
!include "Win\RestartManager.nsh"

; Parâmetros da linha de comando (1 quando passados)
Var PassiveMode    ; /P
Var UpdateMode     ; /UPDATE
Var NoShortcutMode ; /NS
; Versão já instalada (vazio se não houver) e comparação com esta: 0 igual, 1 esta é mais nova,
; 2 a instalada é mais nova
Var ExistingVersion
Var VersionCompareResult
Var PreviousInstallDir
Var OldMainBinaryName
Var LaunchArgs
Var DeleteAppDataCheckbox
Var DeleteAppDataCheckboxState
Var RmSession
Var WaitCount
Var InstalledSize
Var WelcomeTitle
Var WelcomeText
Var ShortcutTargetMatches

; Ganchos do Bezra Mic (VB-CABLE e câmera virtual Bezra Cam). Usam $UpdateMode e $INSTDIR.
!include "${APPDIR}\windows\hooks.nsh"

Name "${PRODUCTNAME}"
Caption "Instalação do ${PRODUCTNAME} ${VERSION}"
UninstallCaption "Desinstalação do ${PRODUCTNAME}"
BrandingText "${PRODUCTNAME} ${VERSION} · ${MANUFACTURER}"
OutFile "${OUTFILE}"
; Valor de marcação (como no Tauri): se $INSTDIR continuar igual a ele no .onInit, não veio /D= e
; a pasta padrão é escolhida lá. O seletor de pasta acrescenta "Bezra Mic" ao que o usuário escolher.
!define PLACEHOLDER_INSTALL_DIR "placeholder\${PRODUCTNAME}"
InstallDir "${PLACEHOLDER_INSTALL_DIR}"
ShowInstDetails nevershow
ShowUninstDetails nevershow

VIProductVersion "${VERSIONWITHBUILD}"
VIAddVersionKey "ProductName" "${PRODUCTNAME}"
VIAddVersionKey "FileDescription" "Instalador do ${PRODUCTNAME}"
VIAddVersionKey "CompanyName" "${MANUFACTURER}"
VIAddVersionKey "LegalCopyright" "${COPYRIGHT}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

; ---------------------------------------------------------------- aparência
!define MUI_ICON "${APPDIR}\icons\icon.ico"
!define MUI_UNICON "${APPDIR}\icons\icon.ico"
!define MUI_WELCOMEFINISHPAGE_BITMAP "${__FILEDIR__}\sidebar.bmp"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "${__FILEDIR__}\sidebar.bmp"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_RIGHT
!define MUI_HEADERIMAGE_BITMAP "${__FILEDIR__}\header.bmp"
!define MUI_HEADERIMAGE_UNBITMAP "${__FILEDIR__}\header.bmp"
!define MUI_ABORTWARNING
!define MUI_ABORTWARNING_TEXT "Cancelar a instalação do ${PRODUCTNAME}?"
!define MUI_UNABORTWARNING

; ---------------------------------------------------------------- páginas do instalador
; Título e texto definidos no .onInit (instalação nova ou atualização).
!define MUI_WELCOMEPAGE_TITLE "$WelcomeTitle"
!define MUI_WELCOMEPAGE_TEXT "$WelcomeText"
!define MUI_PAGE_CUSTOMFUNCTION_PRE WelcomePre
!insertmacro MUI_PAGE_WELCOME

; A pasta só é perguntada na primeira instalação: numa atualização fica onde já estava, para os
; atalhos e o registro da câmera continuarem valendo.
!define MUI_PAGE_CUSTOMFUNCTION_PRE DirectoryPre
!define MUI_DIRECTORYPAGE_TEXT_TOP "O ${PRODUCTNAME} será instalado só para o seu usuário, nesta pasta. Não precisa de administrador."
!insertmacro MUI_PAGE_DIRECTORY

!insertmacro MUI_PAGE_INSTFILES

!define MUI_FINISHPAGE_TITLE "Pronto!"
!define MUI_FINISHPAGE_TEXT "O ${PRODUCTNAME} ${VERSION} foi instalado.$\r$\n$\r$\nNo celular, abra o app Bezra Mic e toque em conectar: o PC aparece sozinho na mesma rede Wi-Fi."
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "Abrir o ${PRODUCTNAME}"
!define MUI_FINISHPAGE_RUN_FUNCTION RunMainBinary
; A caixa "readme" vira "criar atalho na área de trabalho" (como no Tauri).
!define MUI_FINISHPAGE_SHOWREADME
!define MUI_FINISHPAGE_SHOWREADME_TEXT "Criar atalho na área de trabalho"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateDesktopShortcutFromFinishPage
!define MUI_PAGE_CUSTOMFUNCTION_PRE FinishPre
!insertmacro MUI_PAGE_FINISH

; ---------------------------------------------------------------- páginas do desinstalador
!define MUI_PAGE_CUSTOMFUNCTION_PRE un.SkipIfPassive
!define MUI_PAGE_CUSTOMFUNCTION_SHOW un.ConfirmShow
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE un.ConfirmLeave
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "PortugueseBR"

; ---------------------------------------------------------------- utilidades
; Fecha o app se estiver aberto (Restart Manager: vê qualquer processo com o .exe aberto).
; Numa atualização (/UPDATE) o app que chamou o instalador já está fechando: espera até 10 s
; antes de forçar. Na instalação com janela, pergunta antes de fechar.
!macro BEZRA_CLOSE_APP
  !insertmacro RestartManager_StartSession $RmSession
  ${If} $RmSession != ""
    StrCpy $WaitCount 0
    ${Do}
      !insertmacro RestartManager_RegisterFile $RmSession "${MAINEXE}"
      ${If} $0 <> 0
        ${Break}
      ${EndIf}
      ; $1 = processos necessários, $2 = processos retornados, $3 = motivos de reinicialização
      System::Call 'RSTRTMGR::RmGetList(i $RmSession, *i .r1, *i .r2, p 0, *i .r3) i .r0'
      ; ERROR_MORE_DATA (234): há processos usando o .exe
      ${If} $0 <> 234
        ${Break}
      ${EndIf}
      ${If} $UpdateMode = 1
      ${AndIf} $WaitCount < 20
        IntOp $WaitCount $WaitCount + 1
        Sleep 500
        ${Continue}
      ${EndIf}
      IntOp $0 $3 & ${RmRebootReasonPermissionDenied}
      ${If} $0 <> 0
        !insertmacro RestartManager_EndSession $RmSession
        IfSilent +2
        MessageBox MB_ICONSTOP "O ${PRODUCTNAME} está aberto com outra permissão e não pôde ser fechado. Feche-o e tente de novo."
        SetErrorLevel 2
        Quit
      ${EndIf}
      ${IfNot} ${Silent}
      ${AndIf} $PassiveMode <> 1
        ${If} ${Cmd} `MessageBox MB_OKCANCEL|MB_ICONINFORMATION "O ${PRODUCTNAME} está aberto.$\nClique em OK para fechá-lo e continuar." IDCANCEL`
          !insertmacro RestartManager_EndSession $RmSession
          Quit
        ${EndIf}
      ${EndIf}
      DetailPrint "Fechando o ${PRODUCTNAME}..."
      System::Call 'RSTRTMGR::RmShutdown(i $RmSession, i ${RmForceShutdown}, p 0) i .r0'
      ${If} $0 <> 0
        !insertmacro RestartManager_EndSession $RmSession
        IfSilent +2
        MessageBox MB_ICONSTOP "Não consegui fechar o ${PRODUCTNAME}. Feche-o e tente de novo."
        SetErrorLevel 2
        Quit
      ${EndIf}
      ${Break}
    ${Loop}
    !insertmacro RestartManager_EndSession $RmSession
  ${EndIf}
!macroend

; Grava o AppUserModelId no atalho (o mesmo que o Tauri gravava: o Windows agrupa a janela na
; barra de tarefas e mantém os itens fixados).
!macro BEZRA_SET_AUMID SHORTCUT
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r0 ""
  ${If} $0 P<> 0
    ${IUnknown::QueryInterface} $0 '("${IID_IPersistFile}",.r1)'
    ${If} $1 P<> 0
      ${IPersistFile::Load} $1 '("${SHORTCUT}", ${STGM_READWRITE})'
      ${IUnknown::QueryInterface} $0 '("${IID_IPropertyStore}",.r2)'
      ${If} $2 P<> 0
        System::Call 'Oleaut32::SysAllocString(w "${BUNDLEID}") p.r3'
        System::Call '*${SYSSTRUCT_PROPERTYKEY}(${PKEY_AppUserModel_ID})p.r4'
        System::Call '*${SYSSTRUCT_PROPVARIANT}(${VT_BSTR},,&i${NSIS_PTR_SIZE} $3)p.r5'
        ${IPropertyStore::SetValue} $2 '($4,$5)'
        System::Call 'Oleaut32::SysFreeString(p r3)'
        System::Free $4
        System::Free $5
        ${IPropertyStore::Commit} $2 ""
        ${IUnknown::Release} $2 ""
        ${IPersistFile::Save} $1 '("${SHORTCUT}",1)'
      ${EndIf}
      ${IUnknown::Release} $1 ""
    ${EndIf}
    ${IUnknown::Release} $0 ""
  ${EndIf}
!macroend

; Põe 1 na pilha se o alvo do atalho for TARGET, senão 0 (do modelo do Tauri). Usa $0-$3.
!define /ifndef MAX_PATH 260
!define /ifndef SLGP_RAWPATH 0x4
!macro BEZRA_IS_SHORTCUT_TARGET SHORTCUT TARGET
  StrCpy $3 0
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IShellLink} r0 ""
  ${If} $0 P<> 0
    ${IUnknown::QueryInterface} $0 '("${IID_IPersistFile}", .r1)'
    ${If} $1 P<> 0
      ${IPersistFile::Load} $1 '("${SHORTCUT}", ${STGM_READ})'
      System::Alloc ${MAX_PATH}
      Pop $2
      ${IShellLink::GetPath} $0 '(.r2, ${MAX_PATH}, 0, ${SLGP_RAWPATH})'
      ${If} $2 == "${TARGET}"
        StrCpy $3 1
      ${EndIf}
      System::Free $2
      ${IUnknown::Release} $1 ""
    ${EndIf}
    ${IUnknown::Release} $0 ""
  ${EndIf}
  Push $3
!macroend

; Apaga o atalho só se ele apontar para este .exe.
!macro BEZRA_DELETE_SHORTCUT LNK
  ${If} ${FileExists} "${LNK}"
    !insertmacro BEZRA_IS_SHORTCUT_TARGET "${LNK}" "${MAINEXE}"
    Pop $ShortcutTargetMatches
    ${If} $ShortcutTargetMatches = 1
      Delete "${LNK}"
    ${EndIf}
  ${EndIf}
!macroend

; Lê os parâmetros comuns ao instalador e ao desinstalador.
!macro BEZRA_READ_FLAGS
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/P" $1
  ${IfNot} ${Errors}
    StrCpy $PassiveMode 1
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/UPDATE" $1
  ${IfNot} ${Errors}
    StrCpy $UpdateMode 1
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/NS" $1
  ${IfNot} ${Errors}
    StrCpy $NoShortcutMode 1
  ${EndIf}
  ClearErrors
!macroend

; Mesmo contexto do instalador do Tauri: pastas do usuário e registro na visão de 64 bits.
!macro BEZRA_SET_CONTEXT
  SetShellVarContext current
  ${If} ${RunningX64}
    SetRegView 64
  ${EndIf}
!macroend

Function .onInit
  !insertmacro BEZRA_SET_CONTEXT
  !insertmacro BEZRA_READ_FLAGS

  ; Pasta: /D= tem prioridade (o NSIS já a colocou em $INSTDIR); senão a da instalação anterior;
  ; senão $LOCALAPPDATA\Bezra Mic.
  ReadRegStr $PreviousInstallDir HKCU "${MANUPRODUCTKEY}" ""
  ${If} $INSTDIR == "${PLACEHOLDER_INSTALL_DIR}"
    ${If} $PreviousInstallDir != ""
      StrCpy $INSTDIR $PreviousInstallDir
    ${Else}
      StrCpy $INSTDIR "$LOCALAPPDATA\${PRODUCTNAME}"
    ${EndIf}
  ${EndIf}

  ReadRegStr $ExistingVersion HKCU "${UNINSTKEY}" "DisplayVersion"
  StrCpy $VersionCompareResult 1
  ${If} $ExistingVersion != ""
    ; Compara só X.Y.Z (sufixos como -beta ficam de fora).
    ${WordFind} "$ExistingVersion-" "-" "+1" $R2
    ${WordFind} "${VERSION}-" "-" "+1" $R3
    ${VersionCompare} "$R3" "$R2" $VersionCompareResult
    ; Versão mais antiga por cima de uma mais nova: com janela, confirma; silencioso, segue
    ; (como no Tauri, que permitia voltar de versão).
    ${If} $VersionCompareResult = 2
    ${AndIfNot} ${Silent}
    ${AndIf} $PassiveMode <> 1
      MessageBox MB_YESNO|MB_ICONQUESTION "Uma versão mais nova do ${PRODUCTNAME} ($ExistingVersion) já está instalada.$\n$\nInstalar a versão ${VERSION} por cima mesmo assim?" IDYES +2
      Quit
    ${EndIf}
  ${EndIf}

  ${If} $ExistingVersion != ""
    StrCpy $WelcomeTitle "Atualizar o ${PRODUCTNAME}"
    StrCpy $WelcomeText "Versão instalada: $ExistingVersion$\r$\nNova versão: ${VERSION}$\r$\n$\r$\nSuas configurações e o pareamento com o celular são mantidos.$\r$\n$\r$\nClique em Avançar para continuar."
  ${Else}
    StrCpy $WelcomeTitle "Bem-vindo ao ${PRODUCTNAME}"
    StrCpy $WelcomeText "Use o celular como microfone e webcam do computador, por Wi-Fi ou cabo USB.$\r$\n$\r$\nO instalador também prepara o microfone virtual (VB-CABLE) e a câmera virtual (Bezra Cam). O Windows pode pedir permissão para esses dois passos.$\r$\n$\r$\nClique em Avançar para continuar."
  ${EndIf}
FunctionEnd

Function WelcomePre
  ${If} $PassiveMode = 1
    Abort
  ${EndIf}
FunctionEnd

Function DirectoryPre
  ${If} $PassiveMode = 1
  ${OrIf} $ExistingVersion != ""
    Abort
  ${EndIf}
FunctionEnd

Function FinishPre
  ${If} $PassiveMode = 1
    Abort
  ${EndIf}
FunctionEnd

; Abre o app sem herdar privilégios: se este instalador estiver elevado (o usuário clicou em
; "Executar como administrador"), quem abre é o Explorer, com as permissões normais do usuário.
Function RunMainBinary
  UserInfo::GetAccountType
  Pop $0
  ${If} $0 == "Admin"
    Exec '"$WINDIR\explorer.exe" "${MAINEXE}"'
  ${Else}
    Exec '"${MAINEXE}" $LaunchArgs'
  ${EndIf}
FunctionEnd

; Cria o atalho, exceto numa atualização ou com /NS. Um atalho que já existe (da 1.3.6, por
; exemplo) fica como está: o .exe tem o mesmo nome e caminho, então ele continua valendo (e o
; que estiver fixado na barra de tarefas ou no Iniciar também).
!macro BEZRA_CREATE_SHORTCUT LNK
  ${IfNot} ${FileExists} "${LNK}"
  ${AndIf} $UpdateMode <> 1
  ${AndIf} $NoShortcutMode <> 1
    CreateShortcut "${LNK}" "${MAINEXE}"
    !insertmacro BEZRA_SET_AUMID "${LNK}"
  ${EndIf}
!macroend

Function CreateStartMenuShortcut
  !insertmacro BEZRA_CREATE_SHORTCUT "$SMPROGRAMS\${PRODUCTNAME}.lnk"
FunctionEnd

Function CreateDesktopShortcut
  !insertmacro BEZRA_CREATE_SHORTCUT "$DESKTOP\${PRODUCTNAME}.lnk"
FunctionEnd

Function CreateDesktopShortcutFromFinishPage
  StrCpy $NoShortcutMode 0
  StrCpy $UpdateMode 0
  Call CreateDesktopShortcut
FunctionEnd

; ---------------------------------------------------------------- instalação
Section Install
  SetOutPath $INSTDIR

  !ifmacrodef NSIS_HOOK_PREINSTALL
    !insertmacro NSIS_HOOK_PREINSTALL
  !endif

  !insertmacro BEZRA_CLOSE_APP

  DetailPrint "Copiando o ${PRODUCTNAME}..."
  ; O .exe recém-fechado pode demorar um pouco a ser liberado: tenta apagar por até 10 s. Se
  ; continuar preso, renomeia (o Windows deixa renomear um .exe em uso) e apaga na reinicialização.
  StrCpy $WaitCount 0
  ${DoWhile} ${FileExists} "${MAINEXE}"
    Delete "${MAINEXE}"
    ${IfNot} ${FileExists} "${MAINEXE}"
      ${Break}
    ${EndIf}
    IntOp $WaitCount $WaitCount + 1
    ${If} $WaitCount > 20
      System::Call 'kernel32::GetTickCount()i.r1'
      Rename "${MAINEXE}" "${MAINEXE}.old$1"
      Delete /REBOOTOK "${MAINEXE}.old$1"
      ${Break}
    ${EndIf}
    Sleep 500
  ${Loop}
  ClearErrors
  File "/oname=${MAINBINARYNAME}.exe" "${BINARY}"
  ${If} ${Errors}
  ${OrIfNot} ${FileExists} "${MAINEXE}"
    IfSilent +2
    MessageBox MB_ICONSTOP "Não consegui gravar ${MAINEXE}. Feche o ${PRODUCTNAME} e tente de novo."
    SetErrorLevel 2
    Quit
  ${EndIf}

  ; Recursos: mesmo layout do Tauri (resources\adb, resources\windows, resources\vcam).
  SetOutPath "$INSTDIR\resources\adb"
  File "${APPDIR}\resources\adb\*.*"
  SetOutPath "$INSTDIR\resources\windows"
  File "${APPDIR}\resources\windows\*.*"
  SetOutPath "$INSTDIR\resources\vcam"
  File "${VCAMDIR}\*.*"
  SetOutPath $INSTDIR

  ; Dados do WebView2 da interface antiga (Tauri, até a 1.3.6): a interface nativa não usa mais.
  ; Só esta subpasta: o resto de %LOCALAPPDATA%\br.com.bezratech.mic (logs, o instalador baixado
  ; pela atualização) fica.
  ${If} ${FileExists} "$LOCALAPPDATA\${BUNDLEID}\EBWebView\*.*"
    DetailPrint "Removendo dados do WebView2 da versão anterior..."
    ; Os processos do WebView2 do app antigo podem levar alguns segundos para fechar depois dele.
    StrCpy $WaitCount 0
    ${Do}
      RMDir /r "$LOCALAPPDATA\${BUNDLEID}\EBWebView"
      ${IfNot} ${FileExists} "$LOCALAPPDATA\${BUNDLEID}\EBWebView\*.*"
      ${OrIf} $WaitCount >= 10
        ${Break}
      ${EndIf}
      IntOp $WaitCount $WaitCount + 1
      Sleep 1000
    ${Loop}
  ${EndIf}

  WriteUninstaller "$INSTDIR\uninstall.exe"

  ; Pasta de instalação, para as próximas atualizações
  WriteRegStr HKCU "${MANUPRODUCTKEY}" "" $INSTDIR

  ; Executável com outro nome numa versão antiga (o Tauri chegou a usar o nome do produto)
  ReadRegStr $OldMainBinaryName HKCU "${UNINSTKEY}" "MainBinaryName"
  ${If} $OldMainBinaryName != ""
  ${AndIf} $OldMainBinaryName != "${MAINBINARYNAME}.exe"
    Delete "$INSTDIR\$OldMainBinaryName"
  ${EndIf}

  ; "Aplicativos instalados" do Windows: a mesma chave da 1.3.6 (uma entrada só).
  WriteRegStr HKCU "${UNINSTKEY}" "MainBinaryName" "${MAINBINARYNAME}.exe"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayName" "${PRODUCTNAME}"
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayIcon" "$\"${MAINEXE}$\""
  WriteRegStr HKCU "${UNINSTKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTKEY}" "Publisher" "${MANUFACTURER}"
  WriteRegStr HKCU "${UNINSTKEY}" "InstallLocation" "$\"$INSTDIR$\""
  WriteRegStr HKCU "${UNINSTKEY}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegStr HKCU "${UNINSTKEY}" "QuietUninstallString" "$\"$INSTDIR\uninstall.exe$\" /S"
  WriteRegStr HKCU "${UNINSTKEY}" "URLInfoAbout" "${HOMEPAGE}"
  WriteRegStr HKCU "${UNINSTKEY}" "URLUpdateInfo" "${HOMEPAGE}"
  WriteRegStr HKCU "${UNINSTKEY}" "HelpLink" "${HOMEPAGE}"
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTKEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $InstalledSize $1 $2
  IntFmt $InstalledSize "0x%08X" $InstalledSize
  WriteRegDWORD HKCU "${UNINSTKEY}" "EstimatedSize" "$InstalledSize"

  Call CreateStartMenuShortcut
  ; Sem janela não há a página final com a caixa do atalho: cria direto (como no Tauri).
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    Call CreateDesktopShortcut
  ${EndIf}

  !ifmacrodef NSIS_HOOK_POSTINSTALL
    !insertmacro NSIS_HOOK_POSTINSTALL
  !endif

  ${If} $PassiveMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd

Function .onInstSuccess
  ; /R reabre o app (só sem janela: com janela, a página final tem a caixa "Abrir").
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    ${GetParameters} $R0
    ClearErrors
    ${GetOptions} $R0 "/R" $1
    ${IfNot} ${Errors}
      ClearErrors
      ${GetOptions} $R0 "/ARGS" $LaunchArgs
      Call RunMainBinary
    ${EndIf}
  ${EndIf}
FunctionEnd

; ---------------------------------------------------------------- desinstalação
Function un.onInit
  !insertmacro BEZRA_SET_CONTEXT
  !insertmacro BEZRA_READ_FLAGS
  ; /DELETEAPPDATA apaga também as configurações (e marca a caixa na janela)
  ${GetOptions} $R0 "/DELETEAPPDATA" $1
  ${IfNot} ${Errors}
    StrCpy $DeleteAppDataCheckboxState 1
  ${EndIf}
  ClearErrors
FunctionEnd

Function un.SkipIfPassive
  ${If} $PassiveMode = 1
    Abort
  ${EndIf}
FunctionEnd

; Caixa "Remover também as configurações" na página de confirmação.
Function un.ConfirmShow
  FindWindow $1 "#32770" "" $HWNDPARENT
  System::Call "user32::GetDpiForWindow(p r1) i .r2"
  ${If} $2 = 0
    StrCpy $2 96
  ${EndIf}
  IntOp $3 100 * $2
  IntOp $3 $3 / 96
  IntOp $4 400 * $2
  IntOp $4 $4 / 96
  IntOp $5 25 * $2
  IntOp $5 $5 / 96
  System::Call 'user32::CreateWindowExW(i ${__NSD_CheckBox_EXSTYLE}, w "${__NSD_CheckBox_CLASS}", w "Remover também as configurações e o pareamento com o celular", i ${__NSD_CheckBox_STYLE}, i 0, i r3, i r4, i r5, p r1, p 0, p 0, p 0) p .s'
  Pop $DeleteAppDataCheckbox
  SendMessage $HWNDPARENT ${WM_GETFONT} 0 0 $6
  SendMessage $DeleteAppDataCheckbox ${WM_SETFONT} $6 1
  ${If} $DeleteAppDataCheckboxState = 1
    SendMessage $DeleteAppDataCheckbox ${BM_SETCHECK} ${BST_CHECKED} 0
  ${EndIf}
FunctionEnd

Function un.ConfirmLeave
  SendMessage $DeleteAppDataCheckbox ${BM_GETCHECK} 0 0 $DeleteAppDataCheckboxState
FunctionEnd

Section Uninstall
  !ifmacrodef NSIS_HOOK_PREUNINSTALL
    !insertmacro NSIS_HOOK_PREUNINSTALL
  !endif

  !insertmacro BEZRA_CLOSE_APP

  Delete "${MAINEXE}"
  ${If} ${FileExists} "$INSTDIR\resources\*.*"
    ; /REBOOTOK: DLL da câmera ainda carregada por outro app é apagada na próxima reinicialização.
    RMDir /r /REBOOTOK "$INSTDIR\resources"
  ${EndIf}
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  ${If} $UpdateMode <> 1
    ; Atalhos (só os que apontam para este .exe)
    !insertmacro BEZRA_DELETE_SHORTCUT "$SMPROGRAMS\${PRODUCTNAME}.lnk"
    !insertmacro BEZRA_DELETE_SHORTCUT "$DESKTOP\${PRODUCTNAME}.lnk"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}"
  ${EndIf}

  DeleteRegKey HKCU "${UNINSTKEY}"

  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    DeleteRegKey HKCU "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty HKCU "${MANUKEY}"
    RMDir /r "$APPDATA\${BUNDLEID}"
    RMDir /r "$LOCALAPPDATA\${BUNDLEID}"
  ${EndIf}

  !ifmacrodef NSIS_HOOK_POSTUNINSTALL
    !insertmacro NSIS_HOOK_POSTUNINSTALL
  !endif

  ${If} $PassiveMode = 1
  ${OrIf} $UpdateMode = 1
    SetAutoClose true
  ${EndIf}
SectionEnd
