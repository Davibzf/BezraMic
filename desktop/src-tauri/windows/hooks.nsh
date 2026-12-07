; Ganchos do instalador NSIS do Bezra Mic (Tauri).

!macro NSIS_HOOK_POSTINSTALL
  ; Microfone virtual: baixa o VB-CABLE oficial (gratuito, da VB-Audio), confere a assinatura e
  ; instala. Se já estiver instalado, não faz nada. Se o usuário recusar a permissão do Windows,
  ; o app oferece instalar depois, com um clique.
  DetailPrint "Instalando o microfone virtual (VB-CABLE)..."
  ; Caminho absoluto do PowerShell: sem ele o Windows procuraria "powershell.exe" primeiro na
  ; pasta do instalador (ex.: Downloads), onde um arquivo plantado seria executado.
  ; ExecutionPolicy Bypass vale só para este processo e só para o script instalado com o app.
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\resources\windows\install-virtual-mic.ps1"'
  Pop $0
  DetailPrint "Microfone virtual: código $0"
!macroend
