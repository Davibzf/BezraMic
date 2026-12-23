# Plano da v1.4.0 — Bezra Mic leve

## Diagnóstico (medido em 2026-12-23)

App do PC 1.3.x, parado na tela inicial, Linux com tela virtual (sem GPU):

| Processo | Memória (PSS) |
|---|---|
| bezra-mic (motor em Rust + Tauri) | 111 MB |
| WebKitWebProcess (navegador embutido da interface) | 357 MB |
| WebKitNetworkProcess | 21 MB |
| **Total** | **478 MB em 3 processos** |

No Windows o navegador embutido é o WebView2 (Edge), que abre de 4 a 6 processos e costuma
somar 150–300 MB. O motor (áudio, IA de ruído, vídeo, rede) já é Rust e é a menor parte do peso.
A interface web também gasta processador desenhando a onda do áudio e os medidores pelo navegador.

## Linguagem

Fica **Rust**. Não existe linguagem mais eficiente para isto: C/C++ teriam o mesmo desempenho com
mais risco de travamentos e falhas de segurança; Go, C#, Java, Python e JavaScript usam coletor de
lixo e um runtime pesado. O que muda é a **interface**: sai a página web dentro de um navegador e
entra uma interface **nativa em Rust (Slint)**, desenhada pelo próprio app, num único processo.

Por que Slint: renderizador por software (não depende de placa de vídeo nem de driver OpenGL),
redesenha só a parte da tela que mudou (CPU quase zero parado), visual declarativo que reproduz o
design atual (cantos, gradientes, fontes da Bezratech), binário pequeno. Licença royalty-free para
apps desktop (crédito “Feito com Slint” no Sobre e no site).

## Metas (comparar com a mesma medição acima)

- Memória total: **≤ 60 MB** (de 478 MB) num único processo.
- CPU parado/na bandeja: **≈ 0 %**; conectado só com áudio: **≤ 5 % de um núcleo** (inclui a IA).
- Instalador do Windows: igual ou menor que os 12 MB atuais (5 MB são o modelo da IA de ruído).
- Mesmas funções, mesmo visual, mesmos arquivos de configuração (pareamentos preservados) e
  atualização automática da 1.3.6 para a 1.4.0 instalando por cima, sem desinstalar.

## Etapas e responsáveis

1. **Motor e IA de ruído (subagente “motor”)** — `desktop/core`: medir os pontos quentes numa sessão
   simulada; reduzir acordadas de threads e cópias; IA de ruído: pular processamento em silêncio
   digital/microfone mudo, otimizar o laço do DeepFilterNet (código vendorizado se preciso) sem mudar
   o som (diferença ≤ 1e-4). Se não houver ganho seguro, fica como está.
2. **Interface nativa (subagente “interface”)** — novo `desktop/app` (pacote `bezra-mic`) no lugar de
   `desktop/src-tauri` + `desktop/ui`: janela sem moldura com barra de título própria, todas as telas e
   estados atuais, bandeja, atalho global, instância única, prévia da câmera, atualização (faixa +
   tela “Atualizando”), tema claro/escuro, modo demonstração para capturas.
3. **Instaladores e CI (subagente “pacotes”)** — instalador NSIS próprio, compatível com a instalação
   da 1.3.6 (mesma pasta, mesmas chaves de registro, flags `/S /R /UPDATE`), .deb, AppImage e .dmg sem o
   Tauri; CI com teste real de atualização 1.3.6 → 1.4.0 no Windows.
4. **Integração e lançamento (agente principal)** — juntar, revisar, medir de novo, v1.4.0, site.
