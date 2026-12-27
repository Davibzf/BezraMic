<p align="center">
  <img src="assets/icon-1024.png" width="112" alt="Bezra Mic" />
</p>

<h1 align="center">Bezra Mic</h1>
<p align="center"><b>Seu celular, microfone e webcam do PC.</b><br/>Por Wi-Fi ou cabo USB, com latência de dezenas de milissegundos.</p>
<p align="center"><sub>Bezratech · Software · IA · Cibersegurança</sub></p>

<p align="center">
  <a href="https://bezramic.bezratech.com.br"><b>Baixar e instalar →</b></a> · <a href="CHANGELOG.md">Novidades</a> · <a href="SECURITY.md">Segurança</a>
</p>

---

## O que é

Dois apps que trabalham juntos:

| | Plataforma | Tecnologia |
|---|---|---|
| **Bezra Mic para PC** | Windows 10/11 (também Linux e macOS) | Rust, interface nativa em [Slint](https://slint.dev) (sem navegador embutido) |
| **Bezra Mic para Android** | Android 8.0+ | Kotlin + Jetpack Compose |

O celular captura a voz (e, desde a 1.3.0, a imagem da câmera) e transmite ao vivo para o PC; o PC entrega o
áudio a um **microfone virtual** e o vídeo à **câmera virtual Bezra Cam**, que aparecem em qualquer app (Discord,
OBS, Meet, Zoom, Teams, WhatsApp Desktop, jogos…) como um microfone e uma webcam comuns.

**Destaques:** áudio de 48 kHz sem compressão · **webcam** com qualquer câmera do celular, até 1080p e 60 fps ·
modos Áudio, Câmera ou Áudio + Câmera · Wi-Fi ou cabo USB · **redução de ruído por IA** com 4 níveis ·
**atualização automática** pelo próprio app · microfone virtual **VB-CABLE instalado automaticamente** e câmera
**Bezra Cam** inclusa no Windows · pareamento seguro por PIN. Tudo grátis em **https://bezramic.bezratech.com.br**.

## Como usar

1. **No celular:** abra o Bezra Mic e toque no botão grande para ativar. Ele mostra o IP e um PIN de 6 dígitos.
2. **No PC:** o celular aparece sozinho em *Celulares na rede*. Clique em **Conectar** e digite o PIN
   (só na primeira vez — depois ele conecta sozinho sempre que os dois estiverem na mesma rede).
3. **Nos seus apps:** escolha **CABLE Output** como microfone (e **Bezra Cam** como câmera, se usar a webcam).

### Por cabo USB

1. No celular, ative *Opções do desenvolvedor → Depuração USB* (toque 7× em “Número da versão”).
2. Conecte o cabo e toque em **Permitir**.
3. No PC, aba **Cabo USB** → **Conectar**. O ADB oficial do Google já vem dentro do instalador.

> Alternativa sem depuração: ative a **Ancoragem USB** no celular — o cabo vira uma rede e o celular aparece na aba Wi-Fi.

### Microfone virtual (uma vez só)

| Sistema | Driver | Como |
|---|---|---|
| Windows | **VB-CABLE** (gratuito) | Instalado automaticamente: o instalador do Bezra Mic (e o botão *Instalar agora* no app) baixa o pacote oficial da VB-Audio, confere a assinatura digital e instala em modo silencioso. O Windows só pede para confirmar. Nos apps, use **CABLE Output**. |
| Linux | PulseAudio / PipeWire | Botão **Criar microfone virtual** no app (cria o dispositivo *Bezra-Mic*). |
| macOS | **BlackHole 2ch** (gratuito) | Instale e escolha *BlackHole 2ch* como saída no app e como microfone nos apps. |

Por que um driver à parte? Criar um microfone no Windows exige um driver de kernel assinado digitalmente.
O VB-CABLE é o padrão de mercado, gratuito e assinado. A licença não permite embuti-lo no instalador, então o
Bezra Mic o baixa do site oficial na hora de instalar (`desktop/app/resources/windows/install-virtual-mic.ps1`).

## Câmera / webcam

Desde a 1.3.0 o celular também vira webcam do PC, pelo Wi-Fi ou pelo cabo USB, do mesmo jeito que o microfone.

1. **No PC:** no cartão **Câmera**, escolha o modo: **Áudio**, **Câmera** ou **Áudio + Câmera**. A troca é ao vivo,
   sem reconectar.
2. **Escolha a câmera:** frontal, traseira, grande-angular, teleobjetiva ou externa — o celular lista as dele com
   nomes fáceis (ex.: “Traseira · grande-angular”). Ajuste resolução (480p / 720p / 1080p), fps (30 ou 60, se a
   câmera suportar) e qualidade (automática por padrão).
3. **Nos seus apps:** escolha **Bezra Cam** como câmera no Zoom, Google Meet, Teams, Discord, OBS…

No celular, na primeira vez, permita o acesso à câmera (é opcional: sem ele o áudio continua funcionando). O app
mostra o que está sendo transmitido, uma prévia pequena ao vivo e o atalho **Trocar câmera**; a transmissão
continua com a tela apagada.

O cartão **Câmera** do PC tem prévia ao vivo (decodificação por hardware via WebCodecs) com fps, latência e
resolução na tela, espelhamento (automático / sim / não), lanterna (quando o celular tem flash) e
**Sincronizar vídeo com áudio**, que atrasa a Bezra Cam para a boca casar com a voz do microfone.

### Bezra Cam (câmera virtual)

Ela liga sozinha na primeira vez que você escolhe um modo com câmera. A saída tem tamanho fixo (1280×720 ou 1080p,
com tarjas pretas), então trocar a câmera, a resolução ou girar o celular não quebra o app que está assistindo.

| Sistema | Como |
|---|---|
| Windows | Já vem no instalador, sem download extra. Aparece nos apps que usam câmeras DirectShow (Zoom, Discord, OBS, Teams, Google Meet no Chrome/Edge…). Não aparece no app **Câmera** do Windows, que só usa Media Foundation. |
| Linux | Pelo **v4l2loopback** (pacote `v4l2loopback-dkms`). Crie a câmera com o comando abaixo. |
| macOS | Ainda não disponível. Use a prévia do app e capture a janela no OBS. |

```bash
sudo modprobe v4l2loopback devices=1 video_nr=10 card_label="Bezra Cam" exclusive_caps=1
```

(`exclusive_caps=1` é necessário para o Chrome/Chromium listar a câmera.)

### Qualidade e latência do vídeo

* **H.264 pelo codificador de hardware do celular**, em modo de baixa latência (Constrained Baseline, sem quadros B).
* **480p, 720p ou 1080p**, a 30 ou 60 fps quando a câmera suporta.
* **Qualidade automática com controle de congestionamento:** se a rede aperta, o celular descarta quadros velhos e
  baixa o bitrate em vez de acumular atraso.
* **Latência medida** da captura ao quadro decodificado no PC: cerca de **17 ms** (mediana) em 720p30, num teste em
  rede local com celular simulado. A latência real depende do celular e do Wi-Fi.

## Qualidade e latência

* **Áudio sem compressão:** PCM 16 bits, 48 kHz, quadros de 10 ms. Nenhum codec no caminho.
* **Latência estimada:** ~30–60 ms no Wi-Fi 5 GHz, ~25–40 ms no cabo (captura + rede + buffer + placa). O app mostra a estimativa ao vivo; o valor real varia com o celular e o roteador.
* **Anti-perda:** cada pacote Wi-Fi leva também o trecho anterior. Nos testes automatizados, 5 % de perda de pacotes → **0 trechos ocultados**.
* **Jitter buffer adaptativo** com três perfis (Mínima / Padrão / Estável) que se ajustam ao jitter real da rede.
* **Compensação de deriva de relógio** (controlador PI + reamostrador cúbico): sem acúmulo de atraso nem estalos em transmissões de horas.
* **Wi-Fi em modo de baixa latência** no Android (`WIFI_MODE_FULL_LOW_LATENCY`) e pacotes marcados como voz (DSCP EF).
* **Ocultação de perdas** com continuidade de forma de onda e crossfade, nada de “cliques”.
* **Captura com prioridade de áudio** e zero alocação no laço quente, nos dois lados.

## Redução de ruído

Feita no PC, depois do jitter buffer, com a rede neural **DeepFilterNet3** (crate `dfn3_rs`, modelo embutido,
MIT/Apache-2.0), no mesmo quadro de 10 ms do protocolo. O celular continua mandando o áudio original. Não há
portão de ruído: cada nível só limita o quanto o ruído pode cair, então a voz nunca é cortada (começo e fim das
palavras inteiros). Atraso de 30 ms (somado na latência mostrada e na sincronia com a câmera); "Desligada" é a
cópia exata do áudio, sem atraso. Em CPUs sem AVX2 (ARM, x86 muito antigos) o motor reserva é o **RNNoise**
(`nnnoiseless`, 10 ms) com os mesmos princípios. Quatro níveis, que mudam na hora e suavemente:

| Nível | DeepFilterNet3 | RNNoise (reserva) |
|---|---|---|
| Desligada | áudio original | áudio original |
| Leve | ruído até −12 dB, mantém o ambiente | ruído até −12 dB |
| **Normal** (padrão) | ruído até −24 dB: ventilador, ar-condicionado, rua, teclado, chiado | ruído até −20 dB |
| Forte | ruído até −40 dB: quase silêncio entre as falas | ruído até −30 dB |

Dica: no celular, use a fonte "Voz natural" ou "Estúdio" e deixe a supressão de ruído e o ganho automático do
Android desligados — o tratamento duplo (celular + PC) deixa a voz "robótica" e com cortes. O banco de medidas
`cargo run --release -p bezra-mic-core --example noise_bench` (aceita `--clean fala.wav --noise ruido.wav`)
mede ataques e caudas das palavras, quedas no meio da fala, ruído residual e oscilação do ruído.

## Portas

| Porta | Protocolo | Uso |
|---|---|---|
| 48650 | TCP | controle e pareamento |
| 48650 | UDP | áudio |
| 48651 | UDP | descoberta na rede |
| 48652 | TCP | vídeo (desde 1.3.0) |

O celular é o servidor e o PC só faz conexões de saída (o áudio UDP e a descoberta voltam como resposta a pacotes
que o PC envia), então não é preciso abrir portas nem criar regra de entrada no firewall do PC. Pelo cabo USB, o
PC encaminha pelo ADB tanto a 48650 quanto a 48652. Detalhes em [`docs/PROTOCOL.md`](docs/PROTOCOL.md).

## Problemas comuns

* **A câmera não aparece no PC:** permita o acesso à câmera no celular (Configurações → Apps → Bezra Mic →
  Permissões → Câmera) e escolha de novo o modo no PC.
* **“Atualize o app do celular para usar a câmera”:** o celular (ou o PC) está numa versão anterior à 1.3.0. Versões
  antigas continuam funcionando só com áudio; atualize pelo próprio app (cartão “Nova versão” no Android, faixa
  “Atualizar agora” no PC).
* **A câmera está em uso por outro app:** o Android só deixa um app usar a câmera por vez. Feche o app de câmera,
  videochamada ou lanterna no celular e escolha o modo de novo no PC.
* **A Bezra Cam não aparece no app:** feche e reabra o app (Zoom, Discord…) depois de ativar a câmera. No Windows,
  ela não aparece no app **Câmera** do sistema (só em apps DirectShow); no Linux, confira se o v4l2loopback está
  carregado; no Chrome/Meet, use `exclusive_caps=1`.

## Atualizações

Os dois apps se atualizam sozinhos a partir da última Release do GitHub:

* **PC (Windows):** confere ao abrir e a cada 6 h, baixa o instalador em segundo plano (só HTTPS do GitHub, confere
  tamanho e SHA-256) e mostra a faixa “Atualizar agora”: o app fecha, instala em modo passivo e reabre.
  Linux e macOS: a faixa leva à página de download.
* **Android:** mostra o cartão “Nova versão”, baixa o APK, confere SHA-256 e se a assinatura é a mesma do app
  instalado, e pede ao Android para instalar por cima (o usuário só confirma; na primeira vez o Android pede para
  permitir instalações pelo Bezra Mic).

Para o APK ter sempre a mesma assinatura, cadastre o secret **`BEZRA_KEYSTORE_B64`** (o keystore em base64) em
*Settings → Secrets and variables → Actions*. Senhas padrão `android` e alias `bezramic`; se o seu keystore usar
outros, cadastre também `BEZRA_KEYSTORE_PASSWORD`, `BEZRA_KEY_ALIAS` e `BEZRA_KEY_PASSWORD`. Sem o secret, cada build
usa uma chave temporária e a atualização no celular exige reinstalar.

## Recursos

**PC** — descoberta automática · pareamento por PIN com reconexão automática · troca de IP transparente ·
mudo global (**Ctrl+Shift+M**, funciona com a janela escondida) · bandeja do sistema · retorno (ouvir a si mesmo) ·
ganho · medidor de nível e forma de onda ao vivo · estatísticas (latência, RTT, jitter, buffer, perda, taxa) ·
redução de ruído por IA (4 níveis) · webcam com prévia ao vivo, overlay de fps/latência e câmera virtual Bezra Cam ·
atualização automática · tema escuro e claro · instância única · inicia minimizado (opcional).

**Android** — serviço em primeiro plano (funciona com a tela apagada) · microfone ligado só durante a
transmissão · webcam com todas as câmeras do aparelho, prévia ao vivo e atalho “Trocar câmera” · 4 modos de captura (Voz natural, Estúdio sem processamento, Chamada com cancelamento de eco, Ambiente) ·
supressão de ruído e ganho automático do aparelho · ganho manual · mudo pela notificação · bateria enviada ao PC ·
bloqueio contra força bruta do PIN.

## Segurança

O PIN nunca trafega: os dois lados se autenticam por desafio-resposta HMAC-SHA256 e o PC recusa um
“celular” que não comprove o PIN. Após 5 PINs errados o celular bloqueia por 30 s. O áudio **não é cifrado**:
use em redes de confiança ou pelo cabo. O canal de vídeo (TCP 48652) é autenticado com o mesmo PIN e as tentativas
erradas contam para o mesmo bloqueio; como o áudio, o vídeo também **não é cifrado** na rede local. Detalhes em [`docs/PROTOCOL.md`](docs/PROTOCOL.md); modelo de ameaças e
como relatar falhas em [`SECURITY.md`](SECURITY.md) (não abra issue pública para falhas de segurança).

## Instaladores

O GitHub Actions (`.github/workflows/build.yml`) gera tudo a cada push:

| Arquivo | Para |
|---|---|
| `BezraMic-Windows-Setup.exe` | Windows (inclui o ADB oficial e a Bezra Cam; baixa e instala o VB-CABLE) |
| `BezraMic-Android.apk` | Android |
| `BezraMic-Linux.deb` / `BezraMic-Linux.AppImage` | Linux |
| `BezraMic-macOS.dmg` | macOS (beta, universal) |
| `SHA256SUMS.txt` | somas SHA-256 de todos os arquivos (`sha256sum -c SHA256SUMS.txt`) |

Quando a versão em `desktop/Cargo.toml` (`[workspace.package]`) ainda não tem Release, o envio para `main` publica uma
(`v<versão>`) com esses nomes fixos. Para lançar uma nova:

1. suba a mesma versão em `desktop/Cargo.toml` (`[workspace.package]`) e `versionName` no Android, e aumente o `versionCode`;
2. em [`CHANGELOG.md`](CHANGELOG.md), troque `[Não lançado]` por `[X.Y.Z] - AAAA-MM-DD`: essa seção vira as notas da Release;
3. envie para `main`.

Antes de publicar, o workflow confere que as três versões batem com a tag, que o `versionCode` é maior que o da
Release anterior e que o CHANGELOG tem a seção da versão; se algo não bater, nada é publicado. A Release também
exige que os testes (núcleo e câmera virtual) e os builds de Windows, Android e Linux passem; o macOS (beta) é
opcional e, se falhar, as notas avisam.

O APK oficial é assinado com o keystore do secret `BEZRA_KEYSTORE_B64` (com `BEZRA_KEYSTORE_PASSWORD`,
`BEZRA_KEY_ALIAS` e `BEZRA_KEY_PASSWORD`). Defina também a variável `BEZRA_CERT_SHA256` (SHA-256 do certificado):
o build falha se o APK sair assinado com outro certificado. Sem o keystore o build continua, mas com uma chave
temporária, e as notas da Release avisam que a atualização pelo app não funciona nessa versão.

A Release só fica pública depois que todos os arquivos foram enviados. O site aponta para
`releases/latest/download/<arquivo>`, então cada nova versão já aparece nele sem mudar nada.

O workflow segue boas práticas de cadeia de suprimentos: ações fixadas por SHA (atualizadas pelo Dependabot),
token só de leitura exceto no job de publicação, checkout sem credenciais, o keystore apagado após o build e o
ADB baixado numa versão fixa, conferida por SHA-256 e pela assinatura digital do Google.

## Site

O site de apresentação e download fica no repositório próprio
[**Davibzf/Bezramicsite**](https://github.com/Davibzf/Bezramicsite), publicado em
**https://bezramic.bezratech.com.br**. Os botões de download apontam para
`releases/latest/download/<arquivo>` deste repositório, então cada versão nova aparece lá sozinha.

## Desenvolvimento

```bash
# PC
cd desktop
cargo run -p bezra-mic           # app em modo dev
BZMIC_DEMO=connected cargo run -p bezra-mic   # interface com dados fictícios (sem celular)
cargo test --workspace           # testes (núcleo, app, câmera virtual)
cargo test -p bezra-mic-core     # testes do núcleo (protocolo, jitter buffer, deriva, ponta a ponta)
cargo run -p bezra-mic-core --example fake_phone -- 123456   # celular simulado na rede

# Android
cd android
./gradlew assembleDebug          # APK de debug
./gradlew testGithubDebugUnitTest testPlayDebugUnitTest   # testes (protocolo + teste cruzado com BEZRA_PROBE)
./gradlew recordRoborazziDebug   # capturas de tela da interface (app/build/outputs/roborazzi)
```

O modo demonstração (`BZMIC_DEMO=connected | idle | nocable | light | badpin`) mostra a interface com dados
fictícios; `BZMIC_UPDATE`, `BZMIC_VIDEO`, `BZMIC_PLATFORM` e `BZMIC_OPEN` escolhem o resto da tela (lista em
`desktop/app/src/demo.rs`).

No Linux, compilar pede `sudo apt install build-essential pkg-config libfontconfig1-dev libasound2-dev`. Para
rodar: `libfontconfig1`, `libasound2`, `libxkbcommon0`, `libxkbcommon-x11-0`, `libxcursor1`, `libxi6` (X11) ou
`libwayland-client0`/`libwayland-cursor0` (Wayland) — já vêm em qualquer desktop; não precisa mais do WebKitGTK.

A interface usa o [Slint](https://slint.dev) sob a licença *Royalty-free* (créditos na tela de Preferências).

### Estrutura

```
desktop/
  core/        núcleo Rust: protocolo, autenticação, sessão, jitter buffer/PLC/deriva, saída de áudio, descoberta, ADB
  app/         app do PC: motor (orquestração, preferências, atualização), bandeja, atalho global
    ui/        interface Slint (.slint), compilada para Rust no build
    fonts/     Sora, Onest e JetBrains Mono (embutidas no executável)
  vcam/        câmera virtual Bezra Cam (DirectShow no Windows, v4l2loopback no Linux)
android/
  app/src/main/java/br/com/bezratech/mic/
    audio/     captura (AudioRecord, 48 kHz, quadros de 10 ms)
    net/       protocolo e servidor (TCP/UDP/descoberta)
    video/     câmera e codificador H.264
    service/   serviço em primeiro plano
    ui/        Jetpack Compose
docs/PROTOCOL.md
```

---

<p align="center"><sub>© 2026 Bezratech — <a href="https://www.bezratech.com.br">bezratech.com.br</a></sub></p>
