# Histórico de versões

Todas as mudanças importantes do Bezra Mic ficam aqui. O formato segue o
[Keep a Changelog](https://keepachangelog.com/pt-BR/1.1.0/) e as versões seguem o
[Versionamento Semântico](https://semver.org/lang/pt-BR/).

Ao lançar uma versão, troque `[Não lançado]` por `[X.Y.Z] - AAAA-MM-DD` (a mesma versão de
`desktop/src-tauri/tauri.conf.json`). O GitHub Actions copia a seção da versão para as notas da Release,
e o site mostra os itens dela no histórico de novidades.

## [Não lançado]

## [1.4.1] - 2026-12-27

### Novo
- **App Android pronto para a Google Play.** Cada versão agora traz também o `BezraMic-Android-PlayStore.aab`, o pacote para enviar à Play. A versão da Play é atualizada pela própria loja, então ela não tem o botão de atualização nem as permissões de instalar/desinstalar apps. O APK do site continua igual, com atualização pelo app, e os dois usam a mesma assinatura: dá para trocar de um para o outro sem desinstalar.
- Política de privacidade publicada no site (bezramic.bezratech.com.br/privacidade.html): o Bezra Mic não coleta dados, e o áudio e o vídeo vão direto para o seu computador.

### Melhorado
- O app Android agora tem como alvo o Android 16 (API 36), como a Google Play exige.

## [1.4.0] - 2026-12-23

### Melhorado
- **App do PC muito mais leve: interface nativa, sem navegador embutido.** A janela agora é desenhada pelo próprio app (Rust + Slint), num único processo, no lugar da página web dentro do WebView2/WebKit. Na mesma medição, o app parado na tela inicial foi de **478 MB em 3 processos para 29 MB em 1 processo**; na bandeja fica perto de zero de processador, e minimizado não desenha nada.
- O app não depende mais do WebView2 no Windows nem do WebKitGTK no Linux.
- **Menos processador sem celular conectado**: a placa de som pausa enquanto não há sessão e as tarefas internas acordam ~20× menos (de ~205 para ~11 vezes por segundo).
- **Câmera mais leve**: a conversão de imagem para a prévia ficou ~3× mais rápida e o decodificador H.264 agora é compilado com assembly (~1,8× mais rápido).
- Instaladores próprios (Windows, Linux e macOS): a atualização da 1.3.6 instala por cima, na mesma pasta, mantendo pareamentos, ajustes e atalhos.

### Notas
- A interface usa o [Slint](https://slint.dev) (licença royalty-free; crédito "Feito com Slint" no Sobre).
- A redução de ruído (DeepFilterNet3) continua igual: ela já era otimizada e já deixa de processar em silêncio.

## [1.3.6] - 2026-12-19

### Melhorado
- **Atualização do PC com visual novo**: a faixa de atualização ganhou ícone, versão em destaque e barra de progresso com porcentagem. Ao clicar em "Atualizar agora", aparece a tela "Atualizando o Bezra Mic" e o instalador roda escondido (sem a janela cinza do Windows); o app reabre sozinho e avisa que foi atualizado.

### Alterado
- Volta o logo original do Bezra Mic (PC e celular).

## [1.3.5] - 2026-12-19

### Corrigido
- **APK do Android agora sai sempre com a chave oficial do Bezra Mic.** Instale esta versão uma última vez (desinstalando a antiga); daí em diante o celular se atualiza pelo próprio app, com um toque, sem desinstalar.

## [1.3.4] - 2026-12-19

### Novo
- **Logo novo: microfone + webcam.** O ícone do app (PC e celular) agora mostra um microfone com a lente de uma câmera, e o app se apresenta como "celular como microfone e webcam".

### Corrigido
- **Atualização do celular não fica mais presa em "Atualizando…"**: a instalação tem prazo e é retomada sozinha; um botão "Confirmar" reabre a confirmação do Android se ela sumir; sessões antigas são descartadas. Ao terminar, o app abre normalmente.
- Se a versão instalada tiver sido assinada com outra chave (versões antigas), o app avisa **antes** de baixar e guia a reinstalação em poucos toques, em vez de travar.

### Melhorado
- **Redução de ruído nova, com a IA DeepFilterNet3**: voz bem mais natural e sem cortes. Não existe mais portão de ruído: cada nível só limita o quanto o ruído cai (Leve −12 dB, Normal −24 dB, Forte −40 dB), então o começo e o fim das palavras chegam inteiros. Em CPUs sem AVX2 o PC usa o RNNoise com os mesmos limites. Trocar de nível é suave e não reinicia o áudio.
- A latência mostrada e a sincronia com a câmera agora contam o atraso da redução de ruído (30 ms; zero com ela desligada).
- **Celular sem tratamento duplo**: fora da fonte "Chamada", a supressão de ruído, o ganho automático e o cancelamento de eco que alguns aparelhos ligam sozinhos ficam desligados (a menos que você ligue), porque somados à IA do PC eles cortavam a voz.

## [1.3.3] - 2026-12-18

### Corrigido
- **Câmera caía logo ao começar** com o app do celular aberto na tela: a prévia recriava a sessão da câmera e o aviso atrasado da sessão antiga derrubava o vídeo ("Session has been closed").
- **PC não travava mais tentando reconectar sem parar**: falhas seguidas esperam 2, 4, 8… até 60 s entre tentativas, e a mensagem de erro fica visível até a próxima.
- **Interface do PC não congela mais** com clique duplo em "Conectar" ou com o cabo USB/adb travado: conexões antigas são encerradas fora da trava principal e comandos lentos rodam em segundo plano.
- **PIN trocado no celular**: o PC agora pede o PIN novo na hora, em vez de repetir o antigo até bloquear.
- **"Novo PIN" no celular desconecta de verdade** o PC que estava conectado (antes a tela dizia isso, mas a conexão continuava).
- **Bloqueio por PIN errado agora é por aparelho**: outro dispositivo da rede errando o PIN não impede mais o seu PC de conectar.
- **Áudio no Wi-Fi ruim**: o buffer não joga mais fora ~0,6 s de som bom depois de uma travada, e os descartes têm transição suave (sem estalo).
- **Download da atualização no PC** não desiste mais em conexões lentas; "Tentar de novo" mostra "Procurando atualização…" e avisa se não houver internet.
- O microfone do celular não fica mais num laço rápido de reabertura quando o Android o toma (ligação, outro app).
- A câmera volta sozinha assim que outro app a solta, mesmo depois de vários minutos.
- Ajustes do PC: um settings.json corrompido é guardado à parte em vez de apagar os pareamentos; o log tem tamanho máximo.

### Melhorado
- **Bateria do celular**: esperando o PC, o app não segura mais o Wi-Fi em alto desempenho nem o processador acordado; isso só acontece durante a transmissão.
- **Atualização do celular nunca acontece no meio de uma transmissão** (ela fecharia o app e derrubaria o PC).
- Câmera virtual (Bezra Cam) e redução de ruído mais leves; menos redesenho da tela no celular.
- Acessibilidade: botões com nome para leitores de tela, foco correto nas janelas do PC, alvos de toque maiores e confirmação antes de "Novo PIN" e "Esquecer".
- Segurança: pelo cabo USB, o vídeo só é aceito pelo túnel confirmado do adb; o adb incluído no instalador é uma versão fixa conferida por SHA-256.
- O GitHub só publica uma versão se todos os testes passarem e as versões do PC e do celular baterem.

### Removido
- O instalador `.msi` do Windows (o `.exe` é o oficial: atualiza sozinho e instala o VB-CABLE e a Bezra Cam).

## [1.3.2] - 2026-12-08

### Corrigido
- **Atualizar abria centenas de abas do navegador.** Na 1.1.0 o botão "Atualizar" ganhava um
  ouvinte novo a cada redesenho da tela, então um clique virava milhares de chamadas e cada uma
  abria a página de versões. O ouvinte duplicado já tinha saído na 1.2.0; agora há também travas
  em duas camadas: o botão fica desativado 3 s após o clique, o app recusa cliques repetidos em
  "Atualizar" por 3 s e qualquer abertura de navegador pelo app acontece no máximo uma vez a cada
  10 s. Testado com 2000 redesenhos e 50 cliques seguidos: uma única ação.
- O botão só abre a página de download quando há de fato uma versão nova sem download pelo app.

## [1.3.1] - 2026-12-08

### Melhorado
- Câmera no celular: o codificador de vídeo agora informa perfil **e** nível do H.264 e só pede o modo de baixa latência quando o aparelho declara suporte. Em celulares que recusavam a configuração completa, o vídeo deixa de cair na configuração mínima e mantém controle de taxa e baixa latência; a câmera também liga mais rápido.
- Câmera no celular: lentes iguais de uma mesma câmera não aparecem mais repetidas na lista do PC.
- PC: a decodificação do vídeo pausa sozinha quando ninguém está vendo (sem prévia aberta e com a Bezra Cam desligada), economizando CPU; ao abrir a prévia, a imagem volta na hora.


## [1.3.0] - 2026-12-07

O celular agora também é a webcam do PC.

### Adicionado
- **Webcam:** use qualquer câmera do celular como câmera do PC — frontal, traseira, grande-angular, teleobjetiva ou externa. O celular lista as câmeras com nomes fáceis.
- Três modos escolhidos no PC: **Áudio**, **Câmera** ou **Áudio + Câmera**. A troca é ao vivo, sem reconectar.
- Funciona pelo Wi-Fi (mesma rede) e pelo cabo USB, igual ao microfone.
- **Câmera virtual Bezra Cam** para Zoom, Discord, OBS, Teams, Google Meet (Chrome/Edge) e outros apps. No Windows já vem no instalador, sem download extra (aparece nos apps que usam câmeras DirectShow, mas não no app Câmera do Windows).
- Linux: a Bezra Cam funciona com o v4l2loopback. macOS: ainda não disponível; use a prévia do app e a captura de janela do OBS.
- A Bezra Cam liga sozinha na primeira vez que você escolhe um modo com câmera.
- PC: cartão **Câmera** com prévia ao vivo (decodificação por hardware via WebCodecs), fps, latência e resolução na tela, escolha de câmera, resolução (480p / 720p / 1080p), fps (30 ou 60, quando a câmera suporta), qualidade, espelhamento (automático / sim / não), lanterna (quando o celular tem flash) e **Sincronizar vídeo com áudio**.
- Android: pedido de permissão da câmera (opcional; sem ela o áudio continua funcionando), indicação do que está sendo transmitido, prévia pequena ao vivo e o atalho **Trocar câmera**. A transmissão continua com a tela apagada.

### Melhorado
- Vídeo H.264 pelo codificador de hardware do celular, em modo de baixa latência (Constrained Baseline, sem quadros B).
- Qualidade automática com controle de congestionamento: se a rede aperta, o celular descarta quadros velhos e baixa o bitrate em vez de acumular atraso.
- Latência medida da captura ao quadro decodificado no PC: cerca de 17 ms (mediana) em 720p30, num teste em rede local com celular simulado. A latência real depende do celular e do Wi-Fi.
- A saída da Bezra Cam tem tamanho fixo (1280×720 ou 1080p, com tarjas pretas): trocar a câmera, a resolução ou girar o celular não quebra o app que está assistindo.
- Compatível com versões anteriores: PC ou celular antigos continuam funcionando só com áudio. Quem já tem o app recebe a 1.3.0 pela atualização automática (PC e Android).

### Segurança
- O canal de vídeo (TCP 48652) é autenticado com o mesmo PIN (HMAC), e tentativas erradas contam para o mesmo bloqueio contra força bruta.
- Android: o PIN e o IP continuam escondidos na tela bloqueada.
- Como o áudio, o vídeo não é cifrado na rede local: use redes de confiança ou o cabo USB.

## [1.2.0] - 2026-12-07

Versão de auditoria completa de segurança e qualidade.

### Segurança
- PC: a atualização automática exige o SHA-256 informado pelo GitHub, confere cada redirecionamento, salva o instalador na pasta do próprio app e confere o arquivo de novo logo antes de executar.
- PC: textos vindos da rede (nome do aparelho, avisos do celular) são limpos antes de aparecer na tela; permissões da janela reduzidas ao mínimo e CSP mais rígida.
- PC: o PowerShell é chamado pelo caminho completo do sistema, e o instalador do VB-CABLE só roda se for assinado pela VB-Audio (nome exato) e fica travado contra troca até terminar.
- PC: o handshake tem prazo total (uma conexão lenta de propósito não trava mais o app), o áudio UDP só é aceito do IP e da porta do celular, e respostas de descoberta falsas não roubam o endereço de um aparelho conhecido.
- PC: um falso "celular" na rede não consegue mais apagar os aparelhos salvos respondendo "PIN incorreto".
- PC: o `adb` não é procurado em pastas relativas, os números de série são validados e todas as chamadas têm limite de tempo.
- Android: no máximo 4 conexões aguardando PIN, 10 s para concluir o handshake e mensagens pequenas antes da autenticação.
- Android: o bloqueio contra força bruta do PIN vale para todas as conexões ao mesmo tempo e dobra a cada novo bloqueio (até 10 min).
- Android: o servidor só aceita conexões da rede local (Wi-Fi, hotspot, USB e Tailscale), nunca dos dados móveis.
- Android: a atualização exige SHA-256, recusa versões mais antigas ou de outro pacote e confere o APK de novo ao instalar.
- Android: o PIN e o IP não aparecem mais na notificação com a tela bloqueada, e não vão para o backup na nuvem.
- CI: ações do GitHub fixadas por SHA, token só de leitura (escrita apenas no job que publica a Release) e limite de tempo em todos os jobs; o keystore é apagado logo depois do build.
- Release: publicada só depois de todos os arquivos enviados, com `SHA256SUMS.txt` para conferir os downloads.
- Site: cabeçalhos de segurança (CSP, HSTS, Referrer-Policy, Permissions-Policy) e sem scripts embutidos.

### Corrigido
- PC: um clique em "Atualizar agora" podia disparar a instalação várias vezes.
- PC: ganho inválido ou taxa de amostragem zero não deixam mais o áudio mudo ou travado; amostras inválidas são zeradas.
- PC: conexões por IPv6 funcionam no áudio UDP.
- Android: corridas entre parar o microfone e uma conexão chegando ao mesmo tempo; o erro "porta ocupada" volta a aparecer.

### Documentação
- `SECURITY.md` (como relatar falhas e modelo de ameaças) e este histórico de versões.
- Mensagem NOTICE e limites do handshake documentados em `docs/PROTOCOL.md`.

## [1.1.0] - 2026-12-07

### Adicionado
- Redução de ruído por IA no PC (RNNoise), com quatro níveis que mudam na hora: Desligada, Suave, IA (padrão) e Máxima.
- Atualização automática pelo próprio app: o PC baixa o instalador novo em segundo plano e instala com um clique; o Android baixa o APK, confere o SHA-256 e a assinatura e instala por cima.

## [1.0.3] - 2026-12-07

### Corrigido
- Queda logo depois de conectar em alguns celulares: o Android enviava mensagens de controle pela thread principal (NetworkOnMainThreadException) e a conexão fechava sem aviso.

## [1.0.2] - 2026-12-07

### Corrigido
- O celular não derruba mais a conexão quando o microfone falha: a captura tenta reabrir sozinha.

### Adicionado
- Avisos do celular (mensagem NOTICE) aparecem na tela e no log do PC, sem desconectar.
- Encerramento ordenado (BYE) para o motivo da desconexão chegar ao PC.

## [1.0.1] - 2026-12-07

### Adicionado
- Microfone virtual (VB-CABLE) instalado automaticamente no Windows: o instalador e o botão "Instalar agora" baixam o pacote oficial, conferem a assinatura digital e instalam em modo silencioso.

### Corrigido
- Laço de reconexão: o PC para de reconectar após 3 quedas rápidas seguidas e mostra o motivo real.
- Leitor de quadros do PC não perde mais bytes quando a leitura expira; áudio UDP conta como sinal de vida.

## [1.0.0] - 2026-12-06

### Adicionado
- Primeira versão: celular Android como microfone do PC (Windows, Linux e macOS), por Wi-Fi ou cabo USB.
- Áudio PCM de 16 bits a 48 kHz sem compressão, jitter buffer adaptativo e anti-perda por redundância.
- Pareamento por PIN de 6 dígitos com desafio-resposta HMAC-SHA256.

[Não lançado]: https://github.com/Davibzf/BezraMic/compare/v1.4.1...HEAD
[1.4.1]: https://github.com/Davibzf/BezraMic/compare/v1.4.0...v1.4.1
[1.4.0]: https://github.com/Davibzf/BezraMic/compare/v1.3.6...v1.4.0
[1.3.6]: https://github.com/Davibzf/BezraMic/compare/v1.3.5...v1.3.6
[1.3.5]: https://github.com/Davibzf/BezraMic/compare/v1.3.4...v1.3.5
[1.3.4]: https://github.com/Davibzf/BezraMic/compare/v1.3.3...v1.3.4
[1.3.3]: https://github.com/Davibzf/BezraMic/compare/v1.3.2...v1.3.3
[1.3.2]: https://github.com/Davibzf/BezraMic/compare/v1.3.1...v1.3.2
[1.3.1]: https://github.com/Davibzf/BezraMic/compare/v1.3.0...v1.3.1
[1.3.0]: https://github.com/Davibzf/BezraMic/compare/v1.2.0...v1.3.0
[1.2.0]: https://github.com/Davibzf/BezraMic/compare/v1.1.0...v1.2.0
[1.1.0]: https://github.com/Davibzf/BezraMic/compare/v1.0.3...v1.1.0
[1.0.3]: https://github.com/Davibzf/BezraMic/compare/v1.0.2...v1.0.3
[1.0.2]: https://github.com/Davibzf/BezraMic/compare/v1.0.1...v1.0.2
[1.0.1]: https://github.com/Davibzf/BezraMic/compare/v1.0.0...v1.0.1
[1.0.0]: https://github.com/Davibzf/BezraMic/releases/tag/v1.0.0
