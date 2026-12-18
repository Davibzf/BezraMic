# Protocolo Bezra Mic v1

Implementado em `desktop/core/src/protocol.rs` (Rust, PC) e `android/.../net/Protocol.kt` (Kotlin, celular).
A compatibilidade byte a byte é verificada por testes nos dois lados (vetor HMAC fixo) e por um teste
cruzado em que o servidor Kotlin real conversa com o cliente Rust real (`CrossLanguageTest`).

Todos os inteiros são **little-endian**.

## Papéis e portas

| Papel | Quem | Porta |
|---|---|---|
| Servidor de controle (TCP) | celular | 48650 |
| Socket de áudio (UDP) | celular | 48650 |
| Descoberta (UDP broadcast) | celular escuta | 48651 |
| Canal de vídeo (TCP) | celular | 48652 (desde 1.3.0) |

O **celular é o servidor** — o PC conecta nele. Isso permite:

* **Wi-Fi:** o PC descobre o celular sozinho (broadcast) ou o usuário digita o IP mostrado no celular.
* **USB:** o PC roda `adb forward tcp:48650 tcp:48650` (e `tcp:48652 tcp:48652` para o vídeo) e conecta em
  `127.0.0.1`; o ADB leva a conexão pelo cabo até o app.
* **Firewall:** o PC só faz conexões de saída. O áudio UDP volta como resposta ao "punch" que o PC envia,
  e a descoberta volta como resposta unicast ao broadcast — o Windows não pede regra de entrada.

## Controle (TCP)

Quadro: `[u32 len][u8 tipo][payload]`, com `len = 1 + tamanho do payload`, máximo 64 KiB.
`str8` = `u8 n` + `n` bytes UTF-8.

| Tipo | Nome | Sentido | Payload |
|---|---|---|---|
| 0x01 | HELLO | cel → PC | `u16 versão`, `u16 flags`, `[8] device_id`, `[16] nonce_cel`, `str8 nome` |
| 0x02 | AUTH | PC → cel | `u16 versão`, `[16] nonce_pc`, `[32] mac_pc`, `u8 transporte (0 UDP, 1 TCP)`, `str8 nome_pc` |
| 0x03 | AUTH_OK | cel → PC | `[32] mac_cel`, `u32 sessão`, `u32 taxa (48000)`, `u8 canais (1)`, `u16 amostras/quadro (480)`, `u8 codec (0 = PCM16)`, `u8 flags (bit0 = redundância)` |
| 0x04 | AUTH_FAIL | cel → PC | `u8 motivo (1 PIN, 2 bloqueado, 3 ocupado, 4 versão)`, `u32 tentar_após_ms` |
| 0x10 | AUDIO | cel → PC | corpo de áudio (abaixo) — usado no transporte TCP/USB |
| 0x20 | PING | PC → cel | `u64 t` (µs do relógio do PC) |
| 0x21 | PONG | cel → PC | `u64 t` (eco) → o PC calcula o RTT |
| 0x30 | STATE | cel → PC | `u8 mudo`, `u8 bateria (0–100, 255 = ?)`, `u8 fonte` |
| 0x31 | SET_MUTE | PC → cel | `u8 mudo` |
| 0x32 | NOTICE | cel → PC | `u8 nível (0 ok, 1 aviso, 2 erro)`, `str8 texto` — aviso que o PC mostra na tela e grava no log, sem desconectar (desde 1.0.2) |
| 0x3F | BYE | ambos | `u8 motivo` (do celular: 0 normal, 1 parado pelo usuário, 2 falha no microfone: o PC não reconecta sozinho) |

### Autenticação (PIN de 6 dígitos)

O PIN nunca trafega. Cada lado prova que o conhece:

```
mac_pc  = HMAC-SHA256(PIN, "BZMC-C" ‖ nonce_cel ‖ nonce_pc)
mac_cel = HMAC-SHA256(PIN, "BZMC-S" ‖ nonce_pc  ‖ nonce_cel)
```

O PC aborta se `mac_cel` não confere (impede um falso "celular" na rede). O celular bloqueia por 30 s
após 5 PINs errados em 60 s; cada bloqueio seguinte dobra (até 10 min) e o contador zera após um PIN
correto ou 1 h sem erros. Antes do AUTH, o celular aceita no máximo 4 conexões pendentes, frames de até
308 bytes e 10 s para concluir o handshake. **Limite honesto:** um PIN de 6 dígitos impede conexões não autorizadas,
mas quem gravar o handshake na mesma rede pode testar PINs offline; o áudio não é cifrado. Use em
redes de confiança (casa, escritório) ou pelo cabo USB.

## Áudio

PCM 16 bits, mono, 48 kHz, quadros de 10 ms (480 amostras = 960 bytes). Sem codec: zero atraso de
codificação e qualidade de estúdio (768 kb/s; 1,5 Mb/s com redundância — folgado para qualquer Wi-Fi).

Corpo de áudio: `u32 seq`, `u8 flags`, `[960] quadro` (se não `SILENT`), `[960] quadro seq-1` (se
`HAS_PREV` e não `PREV_SILENT`).

| Flag | Bit | Significado |
|---|---|---|
| SILENT | 0 | quadro atual é silêncio (mudo): sem payload |
| HAS_PREV | 1 | o pacote carrega também o quadro anterior (redundância) |
| PREV_SILENT | 2 | o quadro anterior redundante é silêncio |

* **UDP (Wi-Fi):** datagrama `[u32 sessão][corpo]`. O PC envia `"BZP1" ‖ u32 sessão` a cada 500 ms
  para a porta UDP do celular; o celular manda o áudio para a origem desse punch.
* **TCP (USB):** quadro `AUDIO` no próprio canal de controle; sem redundância (o TCP já é confiável).

## Descoberta

* Consulta (PC → broadcast:48651): `"BZD?" ‖ u16 versão`
* Resposta (cel → origem): `"BZD!" ‖ u16 versão ‖ u16 porta_tcp ‖ u8 flags ‖ [8] device_id ‖ str8 nome`
  * `flags` bit0 = ocupado (já transmitindo para outro PC); bit1 = `CAP_VIDEO` (desde 1.3.0); demais bits
    reservados (enviados como 0, ignorados).
  * A resposta **precisa sair da porta de origem 48651** (o mesmo socket que recebeu a consulta). O PC
    descarta respostas vindas de qualquer outra porta, e também `porta_tcp = 0`.

## Receptor (PC)

1. **Jitter buffer** de 64 quadros indexado por `seq`: reordena, descarta duplicatas (redundância) e atrasados.
2. **Alvo adaptativo:** `alvo = perfil (15/30/70 ms) + max(3 × jitter, 1,2 × pico_de_jitter) + folga_underrun`, onde
   `jitter` é a estimativa da RFC 3550 (§A.8, ganho 1/16), `pico_de_jitter` é o maior desvio recente
   (limitado a 250 ms, decai ~5 %/s) e `folga_underrun` soma 10 ms a cada underrun (até 120 ms, devolve
   1 ms por segundo). O alvo nunca fica abaixo de `1,5 × bloco_da_placa + 5 ms` (maior bloco pedido
   recentemente), é limitado a 10–400 ms e, por fim, a **75 % da capacidade** do buffer (64 quadros; com
   quadros de 10 ms, 480 ms).
   * Descarte rápido: se a fila passa de `min(2 × alvo + 60 ms, 60 quadros)`, o excesso acima do alvo é
     descartado de uma vez (o próximo quadro entra com o crossfade da PLC, sem estalo).
   * Salto de `seq` entre 64 e 255 quadros à frente: a janela desliza (descarta só o que ficou para trás,
     mantém o resto e a compensação de deriva). Salto ≥ 256 quadros: ressincroniza do zero (mantendo
     ganho e mudo).
3. **PLC:** quadro perdido = continuação espelhada do último quadro com fade; crossfade na volta.
4. **Deriva de relógio:** reamostrador Catmull-Rom com controlador PI sobre a ocupação do buffer
   (±0,5 % no máximo) — a latência fica estável por horas sem cortes nem acúmulo.
5. **Saída:** cpal/WASAPI em 48 kHz nativo quando possível, buffer de ~5 ms, soft-clip, ganho e mudo.

## Câmera / webcam (desde 1.3.0)

Compatível nos dois sentidos com 1.0–1.2: tudo é opcional e negociado. Um lado antigo ignora tipos de
mensagem desconhecidos (os dois lados já faziam isso), e o celular novo só fala de vídeo quando o PC pede.

### Capacidade

* `HELLO.flags` bit0 = `CAP_VIDEO`: o celular tem câmera e entende as mensagens abaixo.
* Resposta de descoberta: `flags` bit1 = `CAP_VIDEO`.
* Sem `CAP_VIDEO`, o PC mostra "atualize o app do celular para usar a câmera" e segue só com áudio.

### Mensagens de controle novas (no canal TCP 48650, mesmo enquadramento)

| Tipo | Nome | Sentido | Payload |
|---|---|---|---|
| 0x40 | MEDIA_QUERY | PC → cel | vazio — pede `MEDIA_CAPS` |
| 0x41 | MEDIA_CAPS | cel → PC | `u8 flags (bit0 permissão de câmera concedida, bit1 vídeo disponível)`, `u8 n_câmeras (≤ 16)`, e para cada câmera: `str8 id`, `u8 lado (0 frontal, 1 traseira, 2 externa)`, `str8 rótulo` (ex.: "Traseira · grande-angular"), `u8 flags (bit0 lanterna)`, `u8 n_tamanhos (≤ 12)`, e para cada tamanho: `u16 largura`, `u16 altura`, `u8 fps_máx` |
| 0x42 | MEDIA_SET | PC → cel | `u8 mídia (bit0 áudio, bit1 vídeo)`, `str8 id_câmera`, `u16 largura`, `u16 altura`, `u8 fps`, `u16 kbps (0 = automático)`, `u8 opções (bit0 lanterna)` |
| 0x43 | VIDEO_STATUS | cel → PC | `u8 estado (0 desligado, 1 iniciando, 2 transmitindo, 3 erro)`, `str8 id_câmera`, `u16 largura`, `u16 altura`, `u8 fps`, `str8 mensagem` |
| 0x44 | KEYFRAME | PC → cel | vazio — pede um quadro-chave (o decodificador perdeu a referência) |
| 0x45 | CLOCK | PC → cel | `u64 t_pc` (µs) |
| 0x46 | CLOCK_REPLY | cel → PC | `u64 t_pc` (eco), `u64 t_cel` (µs, mesmo relógio dos `ts_captura`) |

* Ao conectar, o celular começa **só com áudio** (como antes). O PC manda `MEDIA_SET` com o que o
  usuário escolheu: só áudio, só câmera ou os dois.
* `mídia` sem o bit0: o celular libera o microfone mas continua enviando quadros de áudio `SILENT`
  (mantém a sessão viva e o relógio do PC). Sem o bit1: a câmera é liberada e o canal de vídeo fica ocioso.
* O celular responde a todo `MEDIA_SET` com `VIDEO_STATUS` (e envia outro sempre que o estado mudar).
  Se a resolução/fps pedida não existir, usa a mais próxima e informa a real em `VIDEO_STATUS`.
* `CLOCK`/`CLOCK_REPLY`: o PC estima o deslocamento entre os relógios
  (`desloc = t_cel − (t_envio + RTT/2)`, usando a amostra de menor RTT) para medir a latência de vídeo
  ponta a ponta e sincronizar vídeo com áudio.

### Canal de vídeo (TCP 48652)

1. O PC conecta (Wi-Fi: IP do celular; USB: `127.0.0.1` via `adb forward tcp:48652 tcp:48652`) e envia
   (veja a regra do túnel USB abaixo)
   `"BZV1" ‖ u32 sessão ‖ [32] mac_v`, com
   `mac_v = HMAC-SHA256(PIN, "BZMC-V" ‖ nonce_cel ‖ nonce_pc ‖ u32 sessão)` (nonces do handshake).
2. O celular confere (tempo constante) contra a sessão ativa. Se não confere, fecha sem responder.
   Um canal novo da mesma sessão substitui o anterior. Prazo de 5 s para o PC enviar esses 40 bytes.
   Um `mac_v` errado para a sessão certa conta como PIN errado no mesmo bloqueio do canal de controle.
3. Daí em diante só o celular escreve, com quadros `[u32 len][u8 tipo][payload]` (máx. 4 MiB):

| Tipo | Nome | Payload |
|---|---|---|
| 0x50 | VIDEO_CONFIG | `u8 codec (1 = H.264 Annex B)`, `u16 largura`, `u16 altura` (como sai do codificador), `u16 rotação` (0/90/180/270, graus no sentido horário para exibir em pé), `u8 flags (bit0 espelhar — câmera frontal)`, `u8 fps`, `[resto] SPS+PPS em Annex B` |
| 0x51 | VIDEO_FRAME | `u32 seq`, `u64 ts_captura` (µs, relógio do `CLOCK_REPLY`), `u8 flags (bit0 quadro-chave)`, `[resto] unidade de acesso H.264 em Annex B` |

* `VIDEO_CONFIG` vem antes do primeiro quadro e de novo sempre que o codificador reinicia (troca de
  câmera, resolução, rotação). Todo quadro-chave também carrega SPS/PPS na frente.
* Exibição: aplicar primeiro a `rotação` (sentido horário) e depois o espelhamento horizontal.
* Um `VIDEO_CONFIG` no meio da transmissão (ex.: o celular girou) significa codificador novo: o PC
  reinicia o decodificador e espera o próximo quadro-chave.
* O celular registra a sessão (para conferir `mac_v`) **antes** de enviar `AUTH_OK`: o PC abre o canal
  de vídeo logo em seguida.
* A cada canal de vídeo novo o celular reenvia o último `VIDEO_CONFIG` e emite um quadro-chave; o PC
  também manda `KEYFRAME` logo após conectar. Se o canal for recusado sem nenhum quadro, o PC espera
  ≥ 2 s (dobrando até 10 s) antes de tentar de novo.
* `seq` conta quadros codificados: um salto seguido de quadro-chave é normal (quadros descartados).
* Bytes a mais no fim de qualquer mensagem são ignorados (permite estender campos no futuro).
* H.264 **Constrained Baseline**, sem quadros B, intervalo de quadro-chave de 2 s, modo de baixa latência.
* Baixa latência: o celular nunca acumula fila. Se o envio atrasa (mais de ~2 quadros na fila), descarta
  quadros não-chave até o próximo quadro-chave (que pede na hora) e reduz o bitrate; volta a subir
  quando a rede folga. O PC decodifica e exibe assim que chega, sem buffer.

**Regra do túnel USB.** Pelo cabo, `127.0.0.1:48652` só leva ao celular se o `adb forward tcp:48652
tcp:48652` deu certo; sem ele, qualquer processo local poderia ocupar a porta e receber o `"BZV1"`.
Por isso, com o controle em loopback o PC **nunca** usa o endereço de vídeo padrão (IP do controle :
48652): o vídeo só liga se quem inicia a sessão confirmou o túnel e passou o endereço explicitamente
(`MediaOptions::usb_tunnel_video_addr()`). Sem túnel confirmado, o PC manda `MEDIA_SET` só com áudio,
avisa a interface ("túnel do vídeo pelo cabo não confirmado") e o áudio segue normalmente.
