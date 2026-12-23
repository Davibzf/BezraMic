#!/usr/bin/env bash
# Monta "Bezra Mic.app" (universal: Intel + Apple Silicon) e o BezraMic-macOS.dmg. Só no macOS.
#
#   desktop/packaging/macos/build-macos.sh [saída.dmg]
#
# Antes, compile as duas arquiteturas (em desktop/):
#   cargo build --release -p bezra-mic --target x86_64-apple-darwin
#   cargo build --release -p bezra-mic --target aarch64-apple-darwin
# (ou passe os binários em BEZRA_BIN_X86_64 / BEZRA_BIN_AARCH64; com só um deles o .app sai
# só para essa arquitetura).
#
# Layout: Contents/MacOS/bezra-mic, Contents/Resources/icon.icns e
# Contents/Resources/resources/... (o app procura em <exe>/../Resources/resources).
# Assinatura: ad-hoc ("-"), que o Apple Silicon exige para abrir; com APPLE_SIGNING_IDENTITY
# definido, assina com esse certificado (sem notarização: o usuário abre com botão direito > Abrir).
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
desktop="$(cd "$here/../.." && pwd)"
root="$(cd "$desktop/.." && pwd)"
app="$desktop/app"

out="${1:-$root/dist/BezraMic-macOS.dmg}"
x86="${BEZRA_BIN_X86_64:-$desktop/target/x86_64-apple-darwin/release/bezra-mic}"
arm="${BEZRA_BIN_AARCH64:-$desktop/target/aarch64-apple-darwin/release/bezra-mic}"
version="$("$desktop/packaging/version.sh")"
# CFBundleVersion só aceita números: 1.4.0-beta.1 -> 1.4.0
numver="${version%%-*}"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
bundle="$work/dmg/Bezra Mic.app"
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources/resources"

bins=()
[ -f "$x86" ] && bins+=("$x86")
[ -f "$arm" ] && bins+=("$arm")
[ "${#bins[@]}" -gt 0 ] || { echo "nenhum binário encontrado ($x86, $arm)" >&2; exit 1; }
if [ "${#bins[@]}" -eq 2 ]; then
  lipo -create "${bins[@]}" -output "$bundle/Contents/MacOS/bezra-mic"
else
  echo "aviso: só uma arquitetura (${bins[0]})" >&2
  cp "${bins[0]}" "$bundle/Contents/MacOS/bezra-mic"
fi
chmod 755 "$bundle/Contents/MacOS/bezra-mic"
lipo -info "$bundle/Contents/MacOS/bezra-mic"

cp "$app/icons/icon.icns" "$bundle/Contents/Resources/icon.icns"
for d in adb windows; do
  if [ -d "$app/resources/$d" ]; then
    mkdir -p "$bundle/Contents/Resources/resources/$d"
    cp -R "$app/resources/$d/." "$bundle/Contents/Resources/resources/$d/"
  fi
done
mkdir -p "$bundle/Contents/Resources/resources/vcam"
cp -R "$desktop/vcam/bin/." "$bundle/Contents/Resources/resources/vcam/"

cat > "$bundle/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>pt-BR</string>
  <key>CFBundleDisplayName</key><string>Bezra Mic</string>
  <key>CFBundleName</key><string>Bezra Mic</string>
  <key>CFBundleExecutable</key><string>bezra-mic</string>
  <key>CFBundleIdentifier</key><string>br.com.bezratech.mic</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$numver</string>
  <key>CFBundleVersion</key><string>$numver</string>
  <key>LSApplicationCategoryType</key><string>public.app-category.utilities</string>
  <key>LSMinimumSystemVersion</key><string>10.13</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSHumanReadableCopyright</key><string>© 2026 Bezratech</string>
  <!-- O PC procura o celular na rede local (broadcast UDP): o macOS 15+ pede esta permissão. -->
  <key>NSLocalNetworkUsageDescription</key><string>O Bezra Mic procura o seu celular na rede Wi-Fi para receber o áudio e o vídeo.</string>
  <!-- Só é pedido se o app abrir um dispositivo de entrada de áudio (ex.: conferir o cabo virtual). -->
  <key>NSMicrophoneUsageDescription</key><string>O Bezra Mic usa o áudio para conferir o microfone virtual.</string>
</dict>
</plist>
EOF
plutil -lint "$bundle/Contents/Info.plist"
printf 'APPL????' > "$bundle/Contents/PkgInfo"

identity="${APPLE_SIGNING_IDENTITY:--}"
codesign --force --deep --timestamp=none --sign "$identity" "$bundle"
codesign --verify --deep --strict --verbose=2 "$bundle"

ln -s /Applications "$work/dmg/Applications"
mkdir -p "$(dirname "$out")"
rm -f "$out"
# O hdiutil dos runners do GitHub às vezes falha com "Resource busy": tenta de novo.
for i in 1 2 3; do
  if hdiutil create -volname "Bezra Mic" -srcfolder "$work/dmg" -fs HFS+ -format UDZO -ov "$out"; then break; fi
  [ "$i" = 3 ] && { echo "hdiutil falhou" >&2; exit 1; }
  sleep 5
done
hdiutil verify "$out"
echo "dmg: $out ($version)"
