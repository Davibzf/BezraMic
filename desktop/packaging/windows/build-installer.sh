#!/usr/bin/env bash
# Gera o instalador do Windows com o makensis do Linux (apt install nsis), para conferir o script
# sem precisar do Windows. O CI usa build-installer.ps1, que faz o mesmo no Windows.
#
#   desktop/packaging/windows/build-installer.sh [bezra-mic.exe] [saída.exe]
#
# Padrões: desktop/target/x86_64-pc-windows-msvc/release/bezra-mic.exe (ou target/release) e
# dist/BezraMic-Windows-Setup.exe.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
desktop="$(cd "$here/../.." && pwd)"
root="$(cd "$desktop/.." && pwd)"
version="$("$desktop/packaging/version.sh")"

bin="${1:-}"
if [ -z "$bin" ]; then
  for c in "$desktop/target/x86_64-pc-windows-msvc/release/bezra-mic.exe" \
           "$desktop/target/x86_64-pc-windows-gnu/release/bezra-mic.exe" \
           "$desktop/target/release/bezra-mic.exe"; do
    [ -f "$c" ] && { bin="$c"; break; }
  done
fi
[ -n "$bin" ] && [ -f "$bin" ] || { echo "bezra-mic.exe não encontrado (passe o caminho)" >&2; exit 1; }
out="${2:-$root/dist/BezraMic-Windows-Setup.exe}"
mkdir -p "$(dirname "$out")"

command -v makensis >/dev/null || { echo "makensis não encontrado: sudo apt install nsis" >&2; exit 1; }
# -WX: aviso vira erro (o script tem de compilar limpo). -V2: só avisos e erros.
makensis -V2 -WX -INPUTCHARSET UTF8 \
  "-DVERSION=$version" \
  "-DBINARY=$(realpath "$bin")" \
  "-DAPPDIR=$desktop/app" \
  "-DVCAMDIR=$desktop/vcam/bin" \
  "-DOUTFILE=$(realpath -m "$out")" \
  "$here/installer.nsi"
echo "instalador: $out ($version)"
