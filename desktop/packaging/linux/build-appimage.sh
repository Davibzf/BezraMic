#!/usr/bin/env bash
# Gera o AppImage do Bezra Mic: runtime tipo 2 (estático, não precisa da libfuse2) + squashfs.
#
#   desktop/packaging/linux/build-appimage.sh [binário] [saída.AppImage]
#
# Padrões: desktop/target/release/bezra-mic e dist/BezraMic-Linux.AppImage.
# Precisa do mksquashfs (apt install squashfs-tools) e de curl (baixa o appimagetool na 1ª vez).
#
# Nenhum programa baixado é executado: o runtime é copiado de dentro do appimagetool de versão
# fixa (conferido por SHA-256) por extract-runtime.py, e o squashfs é feito pelo mksquashfs da
# distro. As bibliotecas do sistema (X11/Wayland, EGL, ALSA, fontconfig) não vão no pacote: são
# do próprio desktop e precisam ser as do sistema (o driver de vídeo, por exemplo).
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
desktop="$(cd "$here/../.." && pwd)"
root="$(cd "$desktop/.." && pwd)"
app="$desktop/app"

bin="${1:-$desktop/target/release/bezra-mic}"
out="${2:-$root/dist/BezraMic-Linux.AppImage}"
[ -f "$bin" ] || { echo "binário não encontrado: $bin" >&2; exit 1; }
command -v mksquashfs >/dev/null || { echo "mksquashfs não encontrado: sudo apt install squashfs-tools" >&2; exit 1; }

# appimagetool 1.9.1 (github.com/AppImage/appimagetool). Para atualizar: troque a URL e o hash juntos.
TOOL_URL="https://github.com/AppImage/appimagetool/releases/download/1.9.1/appimagetool-x86_64.AppImage"
TOOL_SHA256="ed4ce84f0d9caff66f50bcca6ff6f35aae54ce8135408b3fa33abfc3cb384eb0"
cache="${BEZRA_PACKAGING_CACHE:-$desktop/target/packaging-cache}"
tool="$cache/appimagetool-1.9.1-x86_64.AppImage"
mkdir -p "$cache"
if ! [ -f "$tool" ] || [ "$(sha256sum "$tool" | cut -d' ' -f1)" != "$TOOL_SHA256" ]; then
  curl -fsSL --retry 3 -o "$tool.part" "$TOOL_URL"
  got="$(sha256sum "$tool.part" | cut -d' ' -f1)"
  [ "$got" = "$TOOL_SHA256" ] || { rm -f "$tool.part"; echo "SHA-256 do appimagetool não confere ($got)" >&2; exit 1; }
  mv "$tool.part" "$tool"
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
python3 -I "$here/extract-runtime.py" "$tool" "$work/runtime"

dir="$work/AppDir"
install -Dm755 "$bin" "$dir/usr/bin/bezra-mic"
# Mesmo layout do .deb: o app acha os recursos em <exe>/../lib/bezra-mic/resources.
mkdir -p "$dir/usr/lib/bezra-mic/resources/vcam"
for d in adb windows; do
  if [ -d "$app/resources/$d" ]; then
    mkdir -p "$dir/usr/lib/bezra-mic/resources/$d"
    cp -a "$app/resources/$d/." "$dir/usr/lib/bezra-mic/resources/$d/"
  fi
done
cp -a "$desktop/vcam/bin/." "$dir/usr/lib/bezra-mic/resources/vcam/"
install -Dm644 "$here/bezra-mic.desktop" "$dir/usr/share/applications/bezra-mic.desktop"
install -Dm644 "$app/icons/128x128@2x.png" "$dir/usr/share/icons/hicolor/256x256/apps/bezra-mic.png"
install -Dm644 "$app/icons/icon.png" "$dir/usr/share/icons/hicolor/512x512/apps/bezra-mic.png"
# Raiz do AppDir: o .desktop, o ícone e o AppRun (o runtime executa $APPDIR/AppRun).
cp "$here/bezra-mic.desktop" "$dir/bezra-mic.desktop"
cp "$app/icons/128x128@2x.png" "$dir/bezra-mic.png"
ln -s bezra-mic.png "$dir/.DirIcon"
ln -s usr/bin/bezra-mic "$dir/AppRun"

mksquashfs "$dir" "$work/fs.squashfs" -root-owned -noappend -comp zstd -Xcompression-level 19 -quiet -no-progress >/dev/null
mkdir -p "$(dirname "$out")"
cat "$work/runtime" "$work/fs.squashfs" > "$out.part"
chmod 755 "$out.part"
mv "$out.part" "$out"
echo "AppImage: $out ($(du -h "$out" | cut -f1))"
