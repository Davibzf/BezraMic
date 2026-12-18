# Segurança

## Versões com suporte

Só a versão mais recente recebe correções. Os apps do PC e do Android se atualizam sozinhos a partir da
[última Release](https://github.com/Davibzf/BezraMic/releases/latest); mantenha a atualização automática ligada.

| Versão | Suporte |
|---|---|
| 1.3.x | sim |
| < 1.3 | não (atualize) |

## Como relatar uma falha

**Não abra uma issue pública** para falhas de segurança.

1. Use o relato privado do GitHub: aba **Security → Report a vulnerability**
   ([abrir formulário](https://github.com/Davibzf/BezraMic/security/advisories/new)).
2. Se não conseguir usar o GitHub, fale com a Bezratech pelo site [bezratech.com.br](https://www.bezratech.com.br)
   e peça um canal privado.

Inclua, se puder: versão do app (PC e celular), sistema, passos para reproduzir, impacto esperado e uma prova de
conceito. Respondemos em até 7 dias e combinamos com você a data de divulgação depois da correção. Quem relatar
de forma responsável recebe o crédito nas notas da versão, se quiser.

## Modelo de ameaças

O Bezra Mic foi feito para uso em **redes de confiança** (casa, escritório) ou pelo **cabo USB**.

### O que é protegido

* **Pareamento por PIN:** o PIN de 6 dígitos nunca trafega. Os dois lados se autenticam por desafio-resposta
  HMAC-SHA256 com nonces aleatórios de 16 bytes (detalhes em [`docs/PROTOCOL.md`](docs/PROTOCOL.md)). O PC recusa
  um "celular" que não comprove o PIN, e o celular recusa um PC que não o comprove.
* **Força bruta online:** após 5 PINs errados em 60 s, o celular bloqueia novas tentativas por pelo menos 30 s,
  valendo para todas as conexões ao mesmo tempo.
* **Canal de vídeo (desde 1.3.0):** a conexão de vídeo (TCP 48652) só é aceita com um HMAC-SHA256 do mesmo PIN,
  ligado à sessão já autenticada; sem ele o celular fecha a conexão sem enviar nada. Tentativas erradas contam
  para o mesmo bloqueio contra força bruta do canal de controle.
* **Microfone e câmera:** o app do Android só abre o microfone e a câmera enquanto está transmitindo (a câmera só
  no modo escolhido no PC), com notificação visível. A permissão da câmera é opcional. O PIN e o IP não aparecem
  com a tela bloqueada.
* **Atualizações:** só são baixadas por HTTPS do GitHub. O PC confere tamanho e SHA-256 do instalador; o Android
  confere SHA-256 e se o APK novo tem a mesma assinatura do app instalado. Cada Release traz também um
  `SHA256SUMS.txt` para conferir os downloads à mão (`sha256sum -c SHA256SUMS.txt`).
* **Microfone virtual no Windows:** o VB-CABLE é baixado do site oficial da VB-Audio e a assinatura digital do
  driver é conferida antes da instalação.
* **Build e publicação:** os instaladores são gerados pelo GitHub Actions a partir do código público, com ações
  fixadas por SHA e token de escrita só no job que publica a Release. Só uma tag `vX.Y.Z` de um commit de `main`
  publica, pelo ambiente protegido `release`; o APK oficial precisa estar assinado com o certificado oficial
  (impressão digital conferida) — sem ele o release falha, nunca usa chave temporária. O ADB embutido é fixado por
  versão e SHA-256. Veja [`docs/RELEASE.md`](docs/RELEASE.md).
* **Rebaixamento de protocolo:** o PC negocia a versão do transporte; no modo protegido (e com celulares que exigem
  conexão protegida) uma sessão sem criptografia pela rede é recusada, nunca aceita em silêncio. O cabo USB não é
  afetado.
* **Descoberta:** por padrão o celular se anuncia como “Bezra Mic · abcd”, sem o nome do aparelho.

### Limites conhecidos (não são falhas)

* **O áudio e o vídeo não são cifrados.** Na rede Wi-Fi, quem estiver na mesma rede pode capturar os pacotes e
  ouvir ou ver a transmissão. Use redes de confiança ou o cabo USB; evite Wi-Fi público. Os dois apps avisam isso
  antes de conectar pela rede. O transporte cifrado (TLS 1.3 com chaves fixadas no pareamento) está desenhado em
  [`docs/TRANSPORTE-CIFRADO.md`](docs/TRANSPORTE-CIFRADO.md), mas **ainda não implementado**; até lá o modo protegido
  do PC só consegue recusar conexões pela rede, não cifrá-las.
* **PIN contra ataque offline:** quem gravar o handshake na mesma rede pode testar os 10⁶ PINs possíveis offline.
  O PIN impede conexões não autorizadas, mas não substitui uma rede segura.
* **Descoberta na rede:** a descoberta e o HELLO não são autenticados e revelam à rede local que há um Bezra Mic
  ativo (e o nome do aparelho, se o usuário ligar essa opção). O nome do PC vai no AUTH ao celular contatado.
* **Instaladores sem certificado pago:** enquanto não houver certificado Authenticode cadastrado, o Windows
  (SmartScreen) e o Android (Play Protect) mostram avisos (o workflow já está pronto para assinar). Baixe só
  da página oficial [bezramic.vercel.app](https://bezramic.vercel.app) ou das Releases do GitHub e, se quiser,
  confira o `SHA256SUMS.txt`.
* **Depuração USB:** a conexão por cabo usa o ADB, que exige a *Depuração USB* ligada. Desligue-a quando não estiver usando.

### Fora do escopo

* Ataques que exigem acesso físico ou de administrador ao PC ou ao celular desbloqueado.
* Falhas no VB-CABLE, BlackHole, v4l2loopback, ADB ou no sistema operacional (relate ao fabricante).
* Ataques de negação de serviço na rede local (ex.: inundar as portas UDP/TCP 48650–48652).
