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

O **celular é o servidor** — o PC conecta nele. Isso permite:

* **Wi-Fi:** o PC descobre o celular sozinho (broadcast) ou o usuário digita o IP mostrado no celular.
* **USB:** o PC roda `adb forward tcp:48650 tcp:48650` e conecta em `127.0.0.1:48650`; o ADB leva a
  conexão pelo cabo até o app.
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
* Resposta (cel → origem): `"BZD!" ‖ u16 versão ‖ u16 porta_tcp ‖ u8 flags (bit0 = ocupado) ‖ [8] device_id ‖ str8 nome`

## Receptor (PC)

1. **Jitter buffer** de 64 quadros indexado por `seq`: reordena, descarta duplicatas (redundância) e atrasados.
2. **Alvo adaptativo:** perfil (15/30/70 ms) + 3× jitter medido (RFC 3550) + folga após underrun + tamanho do bloco pedido pela placa.
3. **PLC:** quadro perdido = continuação espelhada do último quadro com fade; crossfade na volta.
4. **Deriva de relógio:** reamostrador Catmull-Rom com controlador PI sobre a ocupação do buffer
   (±0,5 % no máximo) — a latência fica estável por horas sem cortes nem acúmulo.
5. **Saída:** cpal/WASAPI em 48 kHz nativo quando possível, buffer de ~5 ms, soft-clip, ganho e mudo.
