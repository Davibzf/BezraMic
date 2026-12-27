# Publicar o Bezra Mic na Google Play — passo a passo

O app já está pronto para a Play: cada versão publicada no GitHub traz o arquivo
**`BezraMic-Android-PlayStore.aab`** (formato exigido pela Play), sem o atualizador próprio,
com alvo Android 16 (API 36) e assinado com a chave oficial do projeto. Textos, gráficos e as
respostas dos formulários estão em `android/play-store/` (veja `LISTING.md`).

## 1. Conta de desenvolvedor (uma vez)
1. Acesse https://play.google.com/console e crie a conta (taxa única de US$ 25).
2. Escolha **Pessoal** (ou **Organização**, se a Bezratech tiver CNPJ e número D-U-N-S; conta de
   organização não precisa do teste fechado do passo 5).
3. Faça a verificação de identidade (documento) e confirme o celular e o e-mail de contato.
   Também é essa verificação que mantém o APK do site instalável nos celulares certificados do Brasil
   (a Google anunciou a verificação obrigatória de desenvolvedores para apps instalados no Brasil a partir de 2026).

## 2. Criar o app
Play Console → **Criar app** → Nome "Bezra Mic: microfone e webcam" · Idioma Português (Brasil) ·
App · Gratuito → aceite as declarações.

## 3. Assinatura (importante: use a MESMA chave do APK do site)
Em **Testar e lançar → Configuração → Integridade do app → Assinatura de apps do Play**:
1. Escolha **"Usar uma chave diferente" → "Exportar e fazer upload de uma chave de um repositório Java"**.
2. A Play mostra um comando com o `pepk.jar` e uma chave de criptografia. Baixe o `pepk.jar` dali e
   rode, na pasta onde está o `bezramic-release.jks` (o arquivo que você guardou):
   ```
   java -jar pepk.jar --keystore=bezramic-release.jks --alias=bezramic --output=bezramic-play.zip --include-cert --rsa-aes-encryption --encryption-key-path=encryption_public_key.pem
   ```
   Senha do repositório e da chave: `android`.
3. Envie o `bezramic-play.zip` gerado.

Assim a Play assina com a mesma chave do APK do GitHub: quem instalou pelo site pode passar a
atualizar pela Play (e vice-versa) sem desinstalar. A mesma chave também é a "chave de upload".

## 4. Ficha da loja e formulários
Copie de `android/play-store/LISTING.md`:
- **Página principal da loja**: nome, descrição curta, descrição completa, ícone, gráfico de recursos e capturas.
- **Política de privacidade**: https://bezramic.bezratech.com.br/privacidade.html
- **Acesso ao app**, **Anúncios** (não), **Classificação do conteúdo**, **Público-alvo**,
  **Segurança dos dados** (nada coletado) e **Serviços em primeiro plano** (microfone e câmera,
  com o vídeo curto descrito no LISTING.md).

## 5. Teste fechado (só conta pessoal nova)
A Google exige que contas pessoais novas façam um **teste fechado com pelo menos 12 testadores por
14 dias seguidos** antes de liberar a produção.
1. **Testar e lançar → Teste fechado → Criar faixa** → adicione uma lista de e-mails (12+ pessoas
   com conta Google; amigos, família).
2. **Criar versão** → envie o `BezraMic-Android-PlayStore.aab` da última release do GitHub
   (https://github.com/Davibzf/BezraMic/releases/latest).
3. Mande o link de participação aos testadores; eles precisam aceitar e instalar pela Play.
4. Depois de 14 dias, peça o **acesso à produção** no painel (responda às perguntas sobre o teste).

## 6. Produção
**Produção → Criar versão** → envie o `.aab` → revise → **Enviar para revisão**. A primeira revisão
costuma levar de alguns dias a uma semana.

## Versões seguintes
1. Peça uma versão nova (o GitHub gera o APK do site e o `.aab` da Play juntos).
2. Na Play: **Produção → Criar versão** → envie o novo `BezraMic-Android-PlayStore.aab`.
O `versionCode` sobe a cada versão automaticamente pelo processo de lançamento do projeto.

## Diferenças entre as duas versões do app
| | APK do site (GitHub) | Google Play |
|---|---|---|
| Atualização | botão "Atualizar" no próprio app | automática pela Play |
| Permissões de instalar/desinstalar apps | sim (só para se atualizar) | não |
| Acesso à internet | só para procurar atualização no GitHub | nenhum |
| Assinatura | chave oficial | a mesma chave oficial |
