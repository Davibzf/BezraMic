#!/usr/bin/env bash
# Teste dos pacotes Linux no CI (Ubuntu, com sudo): instala o .deb da 1.3.6, atualiza com o .deb
# novo pelo apt (as dependências têm de existir na distro), confere os arquivos e remove; depois
# extrai o AppImage e confere que o binário é o deste build.
#
#   desktop/packaging/linux/test-packages.sh <novo.deb> <novo.AppImage> <binário>
#
# OLD_DEB_URL e OLD_DEB_SHA256: .deb da versão anterior (sem eles, testa só a instalação limpa).
set -euo pipefail
deb="$(realpath "$1")"; appimage="$(realpath "$2")"; bin="$(realpath "$3")"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ver="$("$here/../version.sh")"; ver="${ver//-/\~}"
tmp="${RUNNER_TEMP:-$(mktemp -d)}/bezra-test-packages"
rm -rf "$tmp"; mkdir -p "$tmp"
err() { echo "::error::$*"; exit 1; }

dpkg-deb --info "$deb"
dpkg-deb --contents "$deb"

if [ -n "${OLD_DEB_URL:-}" ]; then
  old="$tmp/old.deb"
  curl -fsSL --retry 3 -o "$old" "$OLD_DEB_URL"
  echo "${OLD_DEB_SHA256:?}  $old" | sha256sum -c -
  sudo apt-get install -y "$old"
  echo "instalada: $(dpkg-query -W -f '${Version}' bezra-mic)"
fi

sudo apt-get install -y "$deb"
got="$(dpkg-query -W -f '${Version}' bezra-mic)"
[ "$got" = "$ver" ] || err "versão instalada $got (esperado $ver)"
cmp /usr/bin/bezra-mic "$bin" || err "/usr/bin/bezra-mic não é o binário deste build"
[ -d /usr/lib/bezra-mic/resources ] || err "faltou /usr/lib/bezra-mic/resources"
[ -f "/usr/share/applications/Bezra Mic.desktop" ] || err "faltou o .desktop"
[ -f /usr/share/icons/hicolor/256x256/apps/bezra-mic.png ] || err "faltou o ícone 256x256"
[ ! -e "/usr/lib/Bezra Mic" ] || err "sobrou /usr/lib/Bezra Mic da versão anterior"
[ ! -e "/usr/share/icons/hicolor/256x256@2" ] || err "sobrou o ícone em 256x256@2 da versão anterior"
if command -v desktop-file-validate >/dev/null; then desktop-file-validate "/usr/share/applications/Bezra Mic.desktop" || true; fi
# Bibliotecas ligadas ao binário: todas presentes depois de instalar as dependências do pacote.
if ldd /usr/bin/bezra-mic | grep 'not found'; then err "bibliotecas faltando (Depends incompleto)"; fi
sudo apt-get remove -y bezra-mic
if dpkg-query -W -f '${Status}' bezra-mic 2>/dev/null | grep -q 'install ok installed'; then err "bezra-mic continua instalado"; fi
[ ! -e /usr/bin/bezra-mic ] || err "/usr/bin/bezra-mic continua depois de remover"

# AppImage: o runtime acha o squashfs (--appimage-extract não precisa de FUSE).
(cd "$tmp" && "$appimage" --appimage-extract >/dev/null)
cmp "$tmp/squashfs-root/usr/bin/bezra-mic" "$bin" || err "binário do AppImage diferente do build"
[ -x "$tmp/squashfs-root/AppRun" ] || err "AppRun ausente"
[ -d "$tmp/squashfs-root/usr/lib/bezra-mic/resources" ] || err "recursos ausentes no AppImage"
[ -f "$tmp/squashfs-root/bezra-mic.desktop" ] || err ".desktop ausente no AppImage"
echo "pacotes Linux: ok ($ver)"
