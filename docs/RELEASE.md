# Como publicar uma versão (e o que precisa estar configurado)

Desde a auditoria de segurança de 2026-12, o workflow `.github/workflows/build.yml` separa o build de **teste** do
build de **release**:

| Gatilho | O que roda | Publica? |
|---|---|---|
| PR, push em `main` ou `feat/**` | testes + builds de teste (APK com chave de **debug**, instaladores sem assinatura Authenticode) | **não** |
| push de tag `vX.Y.Z` | tudo acima + `android-release`, `windows-release` e `release`, no ambiente protegido `release` | sim |

Um release **nunca** usa chave temporária: sem o keystore oficial, ou se a impressão digital do certificado do APK não
for a esperada, o job falha e nada é publicado. Os artefatos de teste se chamam `teste-*` / `build-*` e o job `release`
só baixa os artefatos `BezraMic-*` produzidos pelos jobs de release.

## Configuração única (responsável pelo repositório)

1. **Ambiente protegido:** *Settings → Environments → New environment* `release`.
   * *Deployment branches and tags:* só tags `v*`.
   * *Required reviewers:* pelo menos uma pessoa além de quem cria a tag (se possível).
2. **Proteja as tags:** *Settings → Rules → Rulesets*, alvo `refs/tags/v*`, permitindo criar só a quem publica e
   bloqueando exclusão e atualização forçada.
3. **Secrets do ambiente `release`** (não do repositório inteiro — assim os builds de teste e PRs não têm acesso):
   * `BEZRA_KEYSTORE_B64` — keystore oficial em base64 (o mesmo que assinou as versões já instaladas);
   * `BEZRA_KEYSTORE_PASSWORD`, `BEZRA_KEY_ALIAS`, `BEZRA_KEY_PASSWORD` — se forem diferentes do padrão antigo;
   * opcional, Windows: `BEZRA_AUTHENTICODE_PFX_B64` e `BEZRA_AUTHENTICODE_PFX_PASSWORD` (certificado de assinatura
     de código em PFX, emitido por uma autoridade reconhecida; nenhum certificado é gerado pelo workflow).
   * Depois de mover os secrets para o ambiente, **apague os secrets antigos de mesmo nome no nível do repositório**.
4. **Variáveis do repositório** (*Secrets and variables → Actions → Variables*, não são segredo; no nível do
   repositório, porque o build do Windows — fora do ambiente — também lê `BEZRA_AUTHENTICODE_PUBLISHER`):
   * `BEZRA_APK_CERT_SHA256` — impressão digital SHA-256 do certificado oficial do APK. Obtenha localmente com
     `keytool -list -v -keystore release.jks -alias bezramic` (linha `SHA256:`) ou
     `apksigner verify --print-certs BezraMic-Android.apk` num APK oficial já publicado. Aceita com ou sem `:`.
   * Windows (quando houver certificado): `BEZRA_AUTHENTICODE_PUBLISHER` — o `CN` exato do certificado
     (ex.: `Bezratech Ltda`). Com ela definida, o app do PC passa a **exigir** essa assinatura no instalador antes de
     atualizar, e o `windows-release` falha se o certificado faltar.
   * Opcional: `BEZRA_REQUIRE_AUTHENTICODE = true` para exigir a assinatura sem ainda ativar a checagem no app;
     `BEZRA_AUTHENTICODE_TIMESTAMP_URL` para trocar o servidor de carimbo de tempo.

> **Ordem para ligar a checagem de editor no PC:** cadastre o certificado e publique uma versão assinada **sem**
> `BEZRA_AUTHENTICODE_PUBLISHER`; confira a assinatura; só então defina a variável. A partir da versão compilada com
> ela, toda atualização precisa vir assinada por esse editor (se o certificado for trocado por outro CN, publique
> antes uma versão com o CN novo ou sem a variável).

## Publicar

1. Suba a versão em `desktop/src-tauri/tauri.conf.json`, `desktop/Cargo.toml` e no Android
   (`versionName`/`versionCode` em `android/app/build.gradle.kts`).
2. No `CHANGELOG.md`, troque `[Não lançado]` por `[X.Y.Z] - AAAA-MM-DD`.
3. Faça o merge em `main` (por PR).
4. Crie e envie a tag no commit de `main`: `git tag -s vX.Y.Z <commit> && git push origin vX.Y.Z`.
5. Aprove o ambiente `release` no GitHub quando pedido.

O job `release` confere que a tag casa com as versões do PC e do Android e que o commit já está em `main`.

## Validar a atualização do Android (antes de divulgar)

O atualizador do Android só instala por cima se o APK novo tiver **a mesma assinatura** do instalado. Para cada
release, num aparelho de teste:

1. Instale a versão oficial **anterior** (da Release anterior) e abra o app uma vez.
2. Confira o certificado do APK novo: `apksigner verify --print-certs BezraMic-Android.apk` deve mostrar
   **um** assinante com o mesmo SHA-256 de `BEZRA_APK_CERT_SHA256` (o job `android-release` já falha se não for).
3. No app, toque em **Nova versão** e confirme a instalação. O app deve atualizar **sem pedir para desinstalar** e
   manter PIN e PCs pareados. Alternativa manual: `adb install -r BezraMic-Android.apk` deve terminar em `Success`
   (um `INSTALL_FAILED_UPDATE_INCOMPATIBLE` indica assinatura diferente: **não publique**).
4. Conecte ao PC pelo cabo e pelo Wi-Fi para conferir que a sessão funciona.

## ADB embutido no instalador do Windows

O `platform-tools` é baixado de `dl.google.com` numa **versão fixa** (`ADB_VERSION`) e conferido por **SHA-256 fixo**
(`ADB_SHA256`) no job `windows`; a assinatura digital do `adb.exe` (Google LLC) também é conferida e, num release,
assinatura inválida derruba o build.

O hash fixado para `37.0.3` foi copiado do manifesto público do Scoop (`ScoopInstaller/Main`, `bucket/adb.json`),
porque o ambiente que preparou a mudança não tinha acesso a `dl.google.com`. **Confirme-o uma vez** baixando o zip
oficial e rodando `sha256sum platform-tools_r37.0.3-win.zip` (ou `Get-FileHash`). Se não casar, o build falha — não
há risco de embutir um arquivo diferente, só de o build parar.

Para atualizar: escolha a versão nas notas oficiais do platform-tools, baixe
`https://dl.google.com/android/repository/platform-tools_r<versão>-win.zip`, calcule o SHA-256 e troque
`ADB_VERSION` e `ADB_SHA256` juntos, num PR.
