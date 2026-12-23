#!/usr/bin/env bash
# Gera o pacote .deb do Bezra Mic com dpkg-deb (sem cargo-deb).
#
#   desktop/packaging/linux/build-deb.sh [binário] [saída.deb]
#
# Padrões: desktop/target/release/bezra-mic e dist/BezraMic-Linux.deb.
#
# Conteúdo (o mesmo pacote "bezra-mic" da 1.3.6, que o apt/dpkg atualiza por cima):
#   /usr/bin/bezra-mic
#   /usr/lib/bezra-mic/resources/...        (o app procura em <exe>/../lib/bezra-mic/resources)
#   /usr/share/applications/Bezra Mic.desktop   (mesmo nome da 1.3.6: favoritos do menu continuam)
#   /usr/share/icons/hicolor/{32x32,128x128,256x256,512x512}/apps/bezra-mic.png
#
# Dependências: as bibliotecas ligadas ao binário vêm do dpkg-shlibdeps (versões mínimas certas
# para a distro do build); somam-se as que o Slint/winit carrega com dlopen em tempo de execução
# (não aparecem no ELF). Ver desktop/packaging/README.md.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
desktop="$(cd "$here/../.." && pwd)"
root="$(cd "$desktop/.." && pwd)"
app="$desktop/app"

bin="${1:-$desktop/target/release/bezra-mic}"
out="${2:-$root/dist/BezraMic-Linux.deb}"
[ -f "$bin" ] || { echo "binário não encontrado: $bin" >&2; exit 1; }
version="$("$desktop/packaging/version.sh")"
# 1.4.0-beta.1 -> 1.4.0~beta.1 (no dpkg, "~" ordena antes da versão final)
debver="${version//-/\~}"
arch="${DEB_ARCH:-$(dpkg --print-architecture)}"

# Carregadas com dlopen pelo winit/Slint (X11, Wayland, teclado, OpenGL/EGL, fontes) e o pactl
# usado para o microfone virtual. Sobrescreva com BEZRA_DEB_EXTRA_DEPENDS se a interface mudar.
extra_depends="${BEZRA_DEB_EXTRA_DEPENDS:-libxkbcommon0, libxkbcommon-x11-0, libwayland-client0, libwayland-cursor0, libwayland-egl1, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxrandr2, libfontconfig1, libegl1 | libgl1, pulseaudio-utils | pipewire-pulse}"
# adb do sistema para a conexão por cabo USB (no Linux o app usa o adb do PATH).
recommends="${BEZRA_DEB_RECOMMENDS:-adb}"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
pkg="$work/pkg"

install -Dm755 "$bin" "$pkg/usr/bin/bezra-mic"
# Recursos: mesmos de sempre (no Linux são só os LEIA-ME; o adb vem do sistema).
mkdir -p "$pkg/usr/lib/bezra-mic/resources"
for d in adb windows; do
  if [ -d "$app/resources/$d" ]; then
    mkdir -p "$pkg/usr/lib/bezra-mic/resources/$d"
    cp -a "$app/resources/$d/." "$pkg/usr/lib/bezra-mic/resources/$d/"
  fi
done
mkdir -p "$pkg/usr/lib/bezra-mic/resources/vcam"
cp -a "$desktop/vcam/bin/." "$pkg/usr/lib/bezra-mic/resources/vcam/"
find "$pkg/usr/lib/bezra-mic" -type f -exec chmod 644 {} +
find "$pkg/usr/lib/bezra-mic" -type d -exec chmod 755 {} +

install -Dm644 "$here/bezra-mic.desktop" "$pkg/usr/share/applications/Bezra Mic.desktop"
install -Dm644 "$app/icons/32x32.png" "$pkg/usr/share/icons/hicolor/32x32/apps/bezra-mic.png"
install -Dm644 "$app/icons/128x128.png" "$pkg/usr/share/icons/hicolor/128x128/apps/bezra-mic.png"
install -Dm644 "$app/icons/128x128@2x.png" "$pkg/usr/share/icons/hicolor/256x256/apps/bezra-mic.png"
install -Dm644 "$app/icons/icon.png" "$pkg/usr/share/icons/hicolor/512x512/apps/bezra-mic.png"

# Dependências das bibliotecas ligadas (dpkg-shlibdeps precisa de um debian/control no diretório).
shlibs=""
if command -v dpkg-shlibdeps >/dev/null; then
  mkdir -p "$work/src/debian"
  printf 'Source: bezra-mic\n\nPackage: bezra-mic\nArchitecture: any\n' > "$work/src/debian/control"
  shlibs="$(cd "$work/src" && dpkg-shlibdeps -O -e"$pkg/usr/bin/bezra-mic" 2>"$work/shlibdeps.log" | sed -n 's/^shlibs:Depends=//p')" || {
    cat "$work/shlibdeps.log" >&2; echo "dpkg-shlibdeps falhou" >&2; exit 1; }
else
  echo "aviso: dpkg-shlibdeps não encontrado (apt install dpkg-dev); usando libc6 e libasound2" >&2
  shlibs="libc6 (>= 2.35), libgcc-s1, libasound2"
fi
depends="$shlibs, $extra_depends"

installed_size="$(du -sk --apparent-size "$pkg" | cut -f1)"
mkdir -p "$pkg/DEBIAN"
cat > "$pkg/DEBIAN/control" <<EOF
Package: bezra-mic
Version: $debver
Architecture: $arch
Maintainer: Bezratech
Installed-Size: $installed_size
Depends: $depends
Recommends: $recommends
Section: sound
Priority: optional
Homepage: https://www.bezratech.com.br
Description: Use o celular como microfone e webcam do PC
 Bezra Mic transforma o celular em microfone e webcam do computador, por
 Wi-Fi ou cabo USB, com latência baixíssima.
EOF
(cd "$pkg" && find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
chmod 644 "$pkg/DEBIAN/control" "$pkg/DEBIAN/md5sums"

mkdir -p "$(dirname "$out")"
dpkg-deb --root-owner-group -Zxz --build "$pkg" "$out" >/dev/null
echo "pacote: $out ($debver, $arch)"
echo "Depends: $depends"
