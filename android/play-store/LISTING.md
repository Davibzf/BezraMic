# Ficha da Google Play — Bezra Mic (pt-BR)

Textos prontos para colar no Play Console (Presença na loja → Página principal da loja).

## Nome do app (máx. 30)
Bezra Mic: microfone e webcam

## Descrição curta (máx. 80)
Use o celular como microfone e webcam do PC, pelo Wi-Fi ou cabo USB.

## Descrição completa (máx. 4000)
Transforme o seu celular Android no microfone e na webcam do seu computador. Funciona no Discord, OBS, Google Meet, Zoom, Teams, WhatsApp Web e em qualquer app do PC.

MICROFONE COM VOZ LIMPA
• Áudio em tempo real, com pouquíssimo atraso
• Redução de ruído por IA no computador: tira ventilador, ar-condicionado, teclado e barulho da rua sem cortar a sua voz
• Silenciar com um toque, no celular ou no PC

WEBCAM EM ALTA QUALIDADE
• Use qualquer câmera do celular: frontal, traseira, grande-angular
• Até 1080p e 60 quadros por segundo
• Escolha Áudio, Câmera ou os dois, e troque ao vivo sem reconectar
• No PC aparece como a câmera "Bezra Cam" para os seus apps

CONECTA EM SEGUNDOS
• Pelo Wi-Fi: o computador encontra o celular sozinho na rede
• Pelo cabo USB: ainda menos atraso e sem depender do Wi-Fi
• Pareamento protegido por PIN de 6 dígitos

PRIVADO DE VERDADE
• O áudio e o vídeo vão direto para o seu computador, nada passa pela internet
• Sem conta, sem cadastro, sem anúncios e sem rastreamento

COMO USAR
1. Instale o Bezra Mic no computador (Windows, Linux ou macOS), grátis em bezramic.bezratech.com.br
2. Abra o app no celular e toque para ativar
3. No computador, clique em Conectar e digite o PIN mostrado no celular

Precisa do app Bezra Mic instalado no computador. Feito pela Bezratech.

## Categoria
Ferramentas (alternativa: Comunicação)

## Tags sugeridas
microfone, webcam, câmera, áudio, streaming

## Contato
- Site: https://bezramic.bezratech.com.br
- E-mail: (o e-mail público de desenvolvedor da sua conta da Play)
- Política de privacidade: https://bezramic.bezratech.com.br/privacidade.html

## Gráficos (nesta pasta)
- Ícone 512×512: `icon-512.png`
- Gráfico de recursos 1024×500: `feature-graphic-1024x500.png`
- Capturas do celular 1080×1920: `screenshots/01.png` … `05.png`

---

# Respostas dos formulários do Play Console

## Segurança dos dados (Data safety)
- O app coleta ou compartilha algum dos tipos de dados exigidos? **Não.**
  - O áudio e o vídeo são transmitidos só para o computador do próprio usuário, na rede local ou
    pelo cabo USB, sem passar por servidores do desenvolvedor. Pela definição da Google, dados
    processados só no aparelho ou enviados diretamente pelo usuário a outro aparelho dele, sem o
    desenvolvedor ter acesso, não contam como "coletados".
- Os dados são criptografados em trânsito? Não se aplica (não há coleta). Se o formulário exigir
  resposta, explique que a transmissão é local e autenticada por PIN (HMAC-SHA256).
- O usuário pode pedir a exclusão dos dados? Não se aplica: nada é guardado fora do aparelho;
  desinstalar o app apaga tudo.

## Classificação do conteúdo (questionário IARC)
Categoria "Utilitário, produtividade, comunicação ou outro". Responda **Não** a violência,
sexualidade, linguagem, drogas, apostas, compras e interação entre usuários (o app não tem chat nem
conteúdo gerado por usuários). Resultado esperado: Livre / Everyone.

## Público-alvo
13 anos ou mais (ou 18+). O app não é direcionado a crianças. Não participe do programa "Família".

## Anúncios
O app **não** contém anúncios.

## Acesso ao app
Todas as funções ficam disponíveis sem login. Observação para os revisores:
"O app transmite o microfone e a câmera do celular para o app Bezra Mic do computador
(grátis em https://bezramic.bezratech.com.br). Sem o computador, o app abre, pede as permissões e fica
aguardando conexão, mostrando o PIN."

## Serviços em primeiro plano (Foreground service, Android 14+)
O app declara `microphone` e `camera` no serviço `MicService`.
- **Tipo microphone** — Caso de uso: "Transmissão de áudio do microfone para o computador do
  usuário (o celular funciona como microfone do PC). O usuário inicia a transmissão tocando no
  botão; uma notificação fixa fica visível e permite parar. A transmissão precisa continuar com a
  tela apagada ou com outro app aberto, por isso o serviço em primeiro plano."
- **Tipo camera** — Caso de uso: "Transmissão da câmera para o computador do usuário (o celular
  funciona como webcam do PC em videochamadas e no OBS). Iniciada pelo usuário, com notificação
  visível; precisa continuar com a tela apagada durante a chamada."
- Vídeo exigido: grave a tela do celular (30–60 s) mostrando: abrir o app → tocar para ativar →
  notificação aparecendo → conectar pelo PC → apagar a tela e o áudio/vídeo continuar no PC →
  parar pela notificação. Envie como vídeo não listado no YouTube e cole o link.

## Permissões sensíveis
A versão da Play **não** pede `REQUEST_INSTALL_PACKAGES` nem `REQUEST_DELETE_PACKAGES` (elas só
existem no APK do site, que se atualiza sozinho). Nenhuma declaração de permissão restrita é necessária.
