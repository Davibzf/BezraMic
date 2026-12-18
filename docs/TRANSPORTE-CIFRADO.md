# Transporte protegido (protocolo v2) — desenho técnico

> **Estado:** proposta. O que já está no código (desde a auditoria de 2026-12): a negociação de versão com recusa
> de rebaixamento (`desktop/core/src/security.rs`), os bits reservados `CAP_SECURE`/`REQUIRE_SECURE` no
> `HELLO.flags` (Rust e Kotlin), o aviso na interface e o nome genérico na descoberta. **A cifragem da mídia ainda
> não existe**: `LOCAL_SECURE_SUPPORTED = false`, nenhum app anuncia `CAP_SECURE` e o áudio/vídeo seguem em claro
> pela rede.

## 1. Problema

No v1 (ver [`PROTOCOL.md`](PROTOCOL.md)):

* o PIN autentica os dois lados por HMAC, mas o áudio (UDP/TCP) e o vídeo (TCP 48652) trafegam **em claro**;
* quem grava um handshake na mesma rede testa os 10⁶ PINs **offline** e passa a poder se passar pelo PC;
* a descoberta e o HELLO não são autenticados (já mitigado em parte: nome genérico por padrão).

## 2. Objetivos e não objetivos

* Confidencialidade e integridade de controle, áudio e vídeo pela rede, com autenticação mútua.
* Eliminar o ataque offline ao PIN: o PIN só pode ser testado **online**, contra o bloqueio existente.
* Manter a latência (áudio de 10 ms em UDP, sem fila) e a compatibilidade com os modos já existentes.
* **Não inventar criptografia:** só bibliotecas e construções padronizadas.
* Fora do escopo: proteger contra quem tem acesso ao celular desbloqueado ou ao PC (já fora do modelo de ameaças).

## 3. Escolha: TLS 1.3 com chaves fixadas no pareamento

| Parte | PC (Rust) | Android (Kotlin) |
|---|---|---|
| TLS 1.3 (controle TCP 48650 e vídeo TCP 48652) | [`rustls`](https://crates.io/crates/rustls) com provedor `aws-lc-rs` ou `ring` | `SSLSocket` da plataforma (Conscrypt, TLS 1.3 desde o Android 10); para 8–9, Conscrypt embutido (`org.conscrypt:conscrypt-android`) |
| Certificados autoassinados | [`rcgen`](https://crates.io/crates/rcgen) | `KeyPairGenerator` no **Android Keystore** (EC P-256) + certificado autoassinado |
| Áudio UDP (AEAD por datagrama) | [`chacha20poly1305`](https://crates.io/crates/chacha20poly1305) ou `aes-gcm` (RustCrypto) | `javax.crypto` AES-GCM (todas as versões suportadas) |
| Exportador de chaves | `rustls::ConnectionCommon::export_keying_material` | `ExtendedSSLSession`/Conscrypt `exportKeyingMaterial` |

Alternativas avaliadas: **Noise** (`snow` no Rust) tem padrão Kotlin/Java pouco mantido; **DTLS** para o áudio
não tem suporte nativo estável no Android; **libsodium** exigiria JNI próprio. TLS 1.3 tem implementações auditadas
nos dois lados e o exportador (RFC 8446 §7.5) dá chaves para o UDP sem construção própria.

## 4. Protocolo v2

### 4.1 Negociação (já implementada no PC)

1. O celular v2 continua enviando o HELLO v1 em claro (`versão = 1`), com `CAP_SECURE` (e `REQUIRE_SECURE` se o
   usuário ligar "só conexão protegida").
2. O PC v2 que vê `CAP_SECURE` responde com o quadro novo `STARTTLS (0x05)` e os dois sobem TLS 1.3 **no mesmo
   socket**. Um PC antigo ignora o bit e segue no v1 (celular sem `REQUIRE_SECURE`).
3. Regras (`security::negotiate`): os dois com v2 ⇒ v2 sempre; celular com `REQUIRE_SECURE` e PC sem v2 ⇒ recusa;
   PC em **modo protegido** e celular sem v2 pela rede ⇒ recusa (fatal, sem reconexão automática em claro);
   cabo USB (TCP em `127.0.0.1` via ADB) nunca é bloqueado.
4. Antirrebaixamento: como o HELLO não é autenticado, dentro do TLS os dois lados trocam de novo `versão` e `flags`
   do HELLO original e abortam se divergirem. Além disso, o PC grava por aparelho "já falou v2" e passa a recusar
   v1 desse `device_id` pela rede (TOFU de versão), mesmo no modo compatível.

### 4.2 Identidades

* Cada celular gera um par EC P-256 no Android Keystore na primeira execução (não exportável) e um certificado
  autoassinado. O PC gera o seu par (arquivo com permissão só do usuário; no Windows, protegido por DPAPI).
* TLS com autenticação mútua: o PC é o cliente TLS e apresenta o próprio certificado.

### 4.3 Primeiro pareamento (sem confiança prévia)

1. TLS sem verificação de certificado (os dois aceitam qualquer chave), mas com as chaves registradas.
2. Dentro do TLS, o desafio-resposta do PIN atual, **amarrado ao canal**:
   `mac = HMAC-SHA256(PIN, rótulo ‖ nonces ‖ exporter("BZMC v2 pin", 32))`. Um atacante no meio tem canais TLS
   diferentes com cada lado e não consegue repassar a prova; gravar a conexão não revela nada (o HMAC trafega
   cifrado), então o PIN só pode ser testado online, contra o bloqueio de 5 tentativas.
3. Código de confirmação: os dois mostram `SAS = 6 dígitos de exporter("BZMC v2 sas", 4)`; o usuário confere que
   são iguais (opcional por padrão, obrigatório se o PIN for curto/antigo).
4. Pareado: o PC fixa o SHA-256 do certificado do celular junto do `device_id` e do PIN salvo; o celular fixa o do PC.
   Reconexões exigem o mesmo certificado (falha ⇒ alerta "a identidade do celular mudou", pede novo pareamento).
5. PIN: passa a 8 dígitos para pareamentos v2 (o bloqueio exponencial atual continua).

### 4.4 Áudio UDP

* Chave e sal por sessão: `k = exporter("BZMC v2 audio", 32)`, `iv = exporter("BZMC v2 audio iv", 12)`.
* Datagrama: `[u32 sessão][u64 seq64][AEAD(corpo de áudio)]`, nonce = `iv XOR (0⁴ ‖ seq64)`, AAD = `sessão ‖ seq64`.
  Mesma construção do QUIC/TLS 1.3 (nonce por contador), sem reutilização: `seq64` nunca volta e a chave muda a
  cada sessão. Janela anti-repetição de 64 pacotes no receptor (o jitter buffer já tem uma de 64 quadros).
* Custo: 28 bytes por pacote (≈ +2 %) e microssegundos por quadro.
* O punch `BZP1` do PC passa a ser `BZP2 ‖ sessão ‖ HMAC(exporter, sessão ‖ contador)` para o celular não mandar
  áudio a quem só forjou o endereço.

### 4.5 Vídeo

* TCP 48652 com TLS 1.3, cliente apresentando o certificado do PC; a prova `mac_v` passa a usar o exportador da
  sessão de controle. Alternativa mais simples (fase 2): multiplexar o vídeo no próprio canal de controle TLS.

## 5. Plano de migração

| Fase | PC | Android | Resultado |
|---|---|---|---|
| 0 (feita) | negociação + recusa de rebaixamento; aviso na UI | aviso na UI; nome genérico na descoberta; bits reservados | nada muda para o usuário além dos avisos |
| 1 | implementa v2 atrás de `LOCAL_SECURE_SUPPORTED = true`; usa v2 sempre que o celular anunciar | implementa v2 e anuncia `CAP_SECURE` | pares atualizados ficam cifrados automaticamente; antigos seguem no v1 com aviso |
| 2 | opção "Modo protegido" nos Ajustes (padrão desligado); TOFU de versão por aparelho | opção "Só conexão protegida" (`REQUIRE_SECURE`) | quem quer garantia liga; sem rebaixamento silencioso |
| 3 (≥ 2 versões depois) | modo protegido **ligado por padrão** para a rede; v1 só pelo cabo ou com confirmação explícita | idem | v1 em claro pela rede vira exceção consciente |

Ordem de implantação: publicar o PC e o Android da fase 1 na mesma Release (cada lado continua aceitando o v1, então a
ordem de atualização dos usuários não quebra nada). Reversão: voltar `LOCAL_SECURE_SUPPORTED` para `false` e parar de
anunciar `CAP_SECURE` devolve o comportamento v1; celulares com `REQUIRE_SECURE` ligado precisam desligá-lo. Impacto em
dados existentes: pareamentos v1 continuam válidos; no primeiro contato v2 o PC fixa o certificado sem pedir PIN de novo
(a prova v1 com o PIN salvo é feita dentro do TLS).

## 6. Testes exigidos

Já existentes (fase 0, `cargo test -p bezra-mic-core`): `security::tests` (matriz de política × flags × transporte),
e em `tests/end_to_end.rs`: modo protegido recusa celular v1 sem receber nenhum quadro de áudio, não rebaixa celular
com `CAP_SECURE`, cabo USB continua liberado, reconexão no modo compatível após recusa, celular com `REQUIRE_SECURE`
recusado e versão incompatível recusada.

Para a fase 1:

* vetores fixos do exportador e do AEAD compartilhados Rust ↔ Kotlin (como o vetor HMAC atual) e o teste cruzado
  `CrossLanguageTest` estendido para v2;
* **ausência de mídia em claro:** captura em loopback (socket espião entre o simulador e a sessão) procurando o tom de
  440 Hz do simulador e os 960 bytes PCM conhecidos — deve aparecer no v1 e **nunca** no v2;
* adulteração: bit trocado em datagrama ⇒ descartado; repetição ⇒ descartada; HELLO com `CAP_SECURE` apagado no meio ⇒
  recusa dentro do TLS;
* certificado diferente do fixado ⇒ recusa com alerta; PIN errado dentro do TLS conta para o bloqueio;
* matriz de compatibilidade: PC v1/v2 × celular v1/v2/v2-obrigatório × Wi-Fi/USB, com reconexão e troca de IP;
* desempenho: latência e CPU do áudio iguais ao v1 ± 1 ms no `soak` de 1 h.

## 7. Questões em aberto

* Conscrypt embutido aumenta o APK (~3 MB) para cobrir Android 8–9; alternativa é exigir Android 10 para o v2.
* Armazenamento da chave do PC no Linux/macOS (Secret Service / Keychain) versus arquivo com permissão 0600.
* Revisão externa do desenho e da implementação antes da fase 3.
