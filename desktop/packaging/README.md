# Pacotes do Bezra Mic (PC)

Desde a 1.4 o app do PC é um binário Rust nativo (`bezra-mic`, sem Tauri, sem Node/npm). Os
instaladores são montados pelos scripts desta pasta, a partir do binário compilado com:

```sh
cd desktop
cargo build --release -p bezra-mic        # -> desktop/target/release/bezra-mic(.exe)
```

A versão vem só de `desktop/Cargo.toml` (`[workspace.package] version`); `version.sh` a imprime.
Os nomes dos arquivos são fixos (os links do site apontam para eles):
`BezraMic-Windows-Setup.exe`, `BezraMic-Linux.deb`, `BezraMic-Linux.AppImage`, `BezraMic-macOS.dmg`.

Entradas usadas pelos scripts:

| caminho | conteúdo |
|---|---|
| `desktop/app/icons/` | `icon.ico`, `icon.png` (512), `32x32.png`, `128x128.png`, `128x128@2x.png` (256), `icon.icns` |
| `desktop/app/resources/adb/` | ADB do Windows (o CI baixa, por SHA-256) e o LEIA-ME |
| `desktop/app/resources/windows/` | `install-virtual-mic.ps1` (VB-CABLE) |
| `desktop/vcam/bin/` | DLLs da Bezra Cam (`vcam/ci/build-dll.ps1`) |
| `desktop/app/windows/hooks.nsh` | ganchos do instalador (VB-CABLE e Bezra Cam) |

Onde o app procura os recursos instalados: Windows `<pasta do exe>\resources\`, Linux
`<exe>/../lib/bezra-mic/resources` (depois `/usr/lib/bezra-mic/resources` e `<exe>/resources`),
macOS `<exe>/../Resources/resources`.

## Windows: `BezraMic-Windows-Setup.exe` (NSIS)

`windows/installer.nsi` é o instalador por usuário (sem administrador), escrito a partir do modelo
NSIS do Tauri 2 (MIT/Apache-2.0) que gerava o instalador até a 1.3.6, com os **mesmos** caminhos e
chaves, para atualizar por cima sem desinstalar:

| item | valor (igual ao da 1.3.6) |
|---|---|
| pasta | `%LOCALAPPDATA%\Bezra Mic` (ou a gravada em `HKCU\Software\Bezratech\Bezra Mic`, valor padrão) |
| executável | `bezra-mic.exe` (+ `uninstall.exe`, `resources\adb`, `resources\windows`, `resources\vcam`) |
| desinstalação | `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Bezra Mic` (`DisplayVersion`, `InstallLocation` entre aspas, `UninstallString`, `MainBinaryName`...) |
| atalhos | `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Bezra Mic.lnk` e `Desktop\Bezra Mic.lnk`, AppUserModelId `br.com.bezratech.mic` |
| configurações | `%APPDATA%\br.com.bezratech.mic` (o instalador não mexe; o desinstalador só apaga com a caixa marcada ou `/DELETEAPPDATA`) |

Parâmetros: `/S` silencioso, `/P` passivo, `/UPDATE` (atualização: não cria atalhos novos e não
desfaz o registro da câmera), `/R` reabre o app no fim (com `/S` ou `/P`), `/ARGS ...`, `/NS` sem
atalhos, `/D=pasta`. O app atualiza executando `Setup.exe /S /R /UPDATE` e fechando; o instalador
espera até 10 s o app fechar e, se preciso, fecha à força (Restart Manager). Também apaga
`%LOCALAPPDATA%\br.com.bezratech.mic\EBWebView` (dados do WebView2 da interface antiga).
Não depende do WebView2 nem de plugins de terceiros (só os que vêm com o NSIS).

No Windows (o que o CI faz):

```powershell
./desktop/packaging/windows/build-installer.ps1 -Binary desktop/target/release/bezra-mic.exe -Out dist/BezraMic-Windows-Setup.exe
$env:BEZRA_INSTALLER_SKIP_VMIC = '1'   # só em teste: pula o VB-CABLE
./desktop/packaging/windows/test-installer.ps1 -Setup dist/BezraMic-Windows-Setup.exe -Binary desktop/target/release/bezra-mic.exe
```

`test-installer.ps1` faz uma instalação limpa e uma atualização por cima do instalador da v1.3.6
(baixado e conferido por SHA-256), com o app antigo aberto, e confere arquivos, registro, atalhos,
câmera virtual, `settings.json` preservado e a desinstalação. **Ele instala e desinstala de
verdade no usuário atual**: rode só numa máquina de teste.

No Linux, só para conferir que o script compila (`sudo apt install nsis`; o `.exe` pode ser
qualquer arquivo):

```sh
desktop/packaging/windows/build-installer.sh caminho/do/bezra-mic.exe /tmp/BezraMic-Windows-Setup.exe
```

As imagens da lateral e do cabeçalho (`sidebar.bmp`, `header.bmp`) saem do ícone do app com
`python3 desktop/packaging/windows/make-bitmaps.py` (precisa do Pillow); rode de novo se o logo mudar.

## Linux: `BezraMic-Linux.deb` e `BezraMic-Linux.AppImage`

```sh
sudo apt install dpkg-dev squashfs-tools
desktop/packaging/linux/build-deb.sh desktop/target/release/bezra-mic dist/BezraMic-Linux.deb
desktop/packaging/linux/build-appimage.sh desktop/target/release/bezra-mic dist/BezraMic-Linux.AppImage
```

**.deb** (pacote `bezra-mic`, o mesmo nome da 1.3.6: `apt` atualiza por cima):
`/usr/bin/bezra-mic`, `/usr/lib/bezra-mic/resources/`, `/usr/share/applications/Bezra Mic.desktop`
(mesmo nome de antes, para os favoritos do menu continuarem) e ícones `hicolor` 32, 128, 256 e
512. Dependências:

- as bibliotecas **ligadas** ao binário saem do `dpkg-shlibdeps` (versões mínimas da distro do
  build; o CI usa Ubuntu 22.04, então serve para 22.04+ e Debian 12+). Se a bandeja do sistema
  usar GTK/appindicator, elas entram aqui sozinhas;
- as carregadas com **dlopen** pelo Slint/winit não aparecem no ELF e são fixas no script
  (`BEZRA_DEB_EXTRA_DEPENDS` sobrescreve): `libxkbcommon0`, `libxkbcommon-x11-0`,
  `libwayland-client0`, `libwayland-cursor0`, `libwayland-egl1`, `libx11-6`, `libx11-xcb1`,
  `libxcursor1`, `libxi6`, `libxrandr2`, `libfontconfig1`, `libegl1 | libgl1`, mais
  `pulseaudio-utils | pipewire-pulse` (o `pactl` do microfone virtual);
- `Recommends: adb` (no Linux a conexão por cabo usa o adb do sistema).

**AppImage**: o binário e os recursos num squashfs (zstd) com o runtime tipo 2 estático (não
precisa da libfuse2). O runtime é copiado de dentro do appimagetool 1.9.1, de versão fixa e
conferido por SHA-256, por `extract-runtime.py` (que zera a informação de atualização dele); nada
baixado é executado no build. As bibliotecas do desktop (X11/Wayland, EGL, ALSA, fontconfig) não
vão dentro: são as do sistema. O app deve se identificar como `bezra-mic` (app_id do Wayland /
WM_CLASS), que é o `StartupWMClass` do `.desktop`.

`test-packages.sh` (CI, precisa de sudo) instala o .deb da 1.3.6, atualiza com o novo pelo apt,
confere arquivos e bibliotecas, remove, e extrai o AppImage.

## macOS: `BezraMic-macOS.dmg` (beta)

```sh
rustup target add x86_64-apple-darwin aarch64-apple-darwin
cd desktop
cargo build --release -p bezra-mic --target x86_64-apple-darwin
cargo build --release -p bezra-mic --target aarch64-apple-darwin
cd ..
desktop/packaging/macos/build-macos.sh dist/BezraMic-macOS.dmg
```

Monta `Bezra Mic.app` universal (`lipo`), com `Info.plist` (`br.com.bezratech.mic`,
`LSMinimumSystemVersion` 10.13, descrição da permissão de rede local e de microfone), `icon.icns`
e os recursos em `Contents/Resources/resources`; assina ad-hoc (ou com `APPLE_SIGNING_IDENTITY`)
e gera o `.dmg` com `hdiutil` (com o atalho para Aplicativos). Sem notarização.
