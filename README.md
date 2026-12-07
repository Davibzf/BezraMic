<p align="center">
  <img src="assets/icon-1024.png" width="112" alt="Bezra Mic" />
</p>

<h1 align="center">Bezra Mic</h1>
<p align="center"><b>Seu celular, microfone do PC.</b><br/>Por Wi-Fi ou cabo USB, com latência de dezenas de milissegundos.</p>
<p align="center"><sub>Bezratech · Software · IA · Cibersegurança</sub></p>

<p align="center">
  <a href="https://davibzf.github.io/BezraMic/"><b>Baixar e instalar →</b></a>
</p>

---

## O que é

Dois apps que trabalham juntos:

| | Plataforma | Tecnologia |
|---|---|---|
| **Bezra Mic para PC** | Windows 10/11 (também Linux e macOS) | Rust + Tauri 2, interface em HTML/CSS/JS puro |
| **Bezra Mic para Android** | Android 8.0+ | Kotlin + Jetpack Compose |

O celular captura a voz e transmite ao vivo para o PC; o PC entrega o áudio a um **microfone virtual**, que
aparece em qualquer app (Discord, OBS, Meet, Zoom, WhatsApp Desktop, jogos…) como um microfone comum.

## Como usar

1. **No celular:** abra o Bezra Mic e toque no botão grande para ativar. Ele mostra o IP e um PIN de 6 dígitos.
2. **No PC:** o celular aparece sozinho em *Celulares na rede*. Clique em **Conectar** e digite o PIN
   (só na primeira vez — depois ele conecta sozinho sempre que os dois estiverem na mesma rede).
3. **Nos seus apps:** escolha **CABLE Output** como microfone.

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
Bezra Mic o baixa do site oficial na hora de instalar (`desktop/src-tauri/resources/windows/install-virtual-mic.ps1`).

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

Feita no PC, depois do jitter buffer, com rede neural **RNNoise** (porta em Rust `nnnoiseless`), no mesmo quadro
de 10 ms do protocolo. O celular continua mandando o áudio original. Quatro níveis, que mudam na hora:

| Nível | O que faz |
|---|---|
| Desligada | áudio original |
| Suave | filtro de graves (80 Hz) + IA misturada com 25 % do original, alinhado: tira o ruído e mantém o ambiente |
| **IA** (padrão) | filtro de graves + RNNoise completo: ventilador, ar-condicionado, trânsito, chiado |
| Máxima | IA + portão guiado pela detecção de voz: silencia entre as falas (teclado, cliques) |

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
redução de ruído por IA (4 níveis) · atualização automática · tema escuro e claro · instância única · inicia minimizado (opcional).

**Android** — serviço em primeiro plano (funciona com a tela apagada) · microfone ligado só durante a
transmissão · 4 modos de captura (Voz natural, Estúdio sem processamento, Chamada com cancelamento de eco, Ambiente) ·
supressão de ruído e ganho automático do aparelho · ganho manual · mudo pela notificação · bateria enviada ao PC ·
bloqueio contra força bruta do PIN.

## Segurança

O PIN nunca trafega: os dois lados se autenticam por desafio-resposta HMAC-SHA256 e o PC recusa um
“celular” que não comprove o PIN. Após 5 PINs errados o celular bloqueia por 30 s. O áudio **não é cifrado**:
use em redes de confiança ou pelo cabo. Detalhes em [`docs/PROTOCOL.md`](docs/PROTOCOL.md).

## Instaladores

O GitHub Actions (`.github/workflows/build.yml`) gera tudo a cada push:

| Arquivo | Para |
|---|---|
| `BezraMic-Windows-Setup.exe` / `BezraMic-Windows.msi` | Windows (inclui o ADB oficial) |
| `BezraMic-Android.apk` | Android |
| `BezraMic-Linux.deb` / `BezraMic-Linux.AppImage` | Linux |
| `BezraMic-macOS.dmg` | macOS (beta, universal) |

Quando a versão em `desktop/src-tauri/tauri.conf.json` ainda não tem Release, o envio para `main` publica uma (`v<versão>`) com esses nomes fixos. Para lançar uma nova, suba a versão ali (e `versionName` no Android) e envie. O site aponta
para `releases/latest/download/<arquivo>`, então cada nova versão já aparece nele sem mudar nada.

## Site de instalação

A pasta `site/` é uma página estática (HTML/CSS/JS puro, sem build) publicada no GitHub Pages pelo
workflow `.github/workflows/pages.yml`. Ela detecta o sistema do visitante, destaca o download certo,
mostra versão e tamanho dos arquivos (API pública do GitHub) e traz o passo a passo de instalação.

Para ativar: **Settings → Pages → Source: GitHub Actions**. Endereço: `https://<usuario>.github.io/BezraMic/`.
Para testar localmente: `python3 -m http.server -d site`.

**Assinatura do APK:** sem configuração, o APK sai assinado com uma chave de debug (instala normalmente).
Para uma chave definitiva, crie os secrets `BEZRA_KEYSTORE_B64` (keystore em base64),
`BEZRA_KEYSTORE_PASSWORD`, `BEZRA_KEY_ALIAS` e `BEZRA_KEY_PASSWORD`.

## Desenvolvimento

```bash
# PC
cd desktop
npm install
npx tauri dev                    # app em modo dev
cargo test -p bezra-mic-core     # testes do núcleo (protocolo, jitter buffer, deriva, ponta a ponta)
cargo run -p bezra-mic-core --example fake_phone -- 123456   # celular simulado na rede

# Android
cd android
./gradlew assembleDebug          # APK de debug
./gradlew testDebugUnitTest      # testes (protocolo + teste cruzado com BEZRA_PROBE)
./gradlew recordRoborazziDebug   # capturas de tela da interface (app/build/outputs/roborazzi)
```

Abrir `desktop/ui/index.html` direto no navegador mostra a interface em modo demonstração
(`?demo=connected`, `?demo=nocable`, `?demo=light`).

### Estrutura

```
desktop/
  core/        núcleo Rust: protocolo, autenticação, sessão, jitter buffer/PLC/deriva, saída de áudio, descoberta, ADB
  src-tauri/   app Tauri: orquestração, bandeja, atalho global, preferências
  ui/          interface (HTML/CSS/JS, fontes Sora/Onest/JetBrains Mono embutidas)
android/
  app/src/main/java/br/com/bezratech/mic/
    audio/     captura (AudioRecord, 48 kHz, quadros de 10 ms)
    net/       protocolo e servidor (TCP/UDP/descoberta)
    service/   serviço em primeiro plano
    ui/        Jetpack Compose
site/          site de instalação (GitHub Pages)
docs/PROTOCOL.md
```

---

<p align="center"><sub>© 2026 Bezratech — <a href="https://www.bezratech.com.br">bezratech.com.br</a></sub></p>
