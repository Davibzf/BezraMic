"use strict";
/* Bezra Mic — interface desktop. Sem framework: estado vindo do Rust por eventos,
   DOM atualizado de forma direcionada e medidores animados com requestAnimationFrame. */

const LINUX_VIRTUAL = "Bezra Mic (virtual)";
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => Array.from(r.querySelectorAll(s));

/* ------------------------------------------------------------------ ponte */
const T = window.__TAURI__;
const api = T
  ? {
      invoke: (cmd, args) => T.core.invoke(cmd, args),
      listen: (ev, cb) => T.event.listen(ev, (e) => cb(e.payload)),
      minimize: () => T.window.getCurrentWindow().minimize(),
    }
  : createDemoBackend();

let S = null; // último snapshot
let lastNotice = "";
let M = null; // último medidor
let tab = "wifi";
let usbTimer = null;

/* ------------------------------------------------------------------ util */
function el(tag, attrs = {}, ...kids) {
  const n = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === "class") n.className = v;
    else if (k === "text") n.textContent = v;
    else if (k.startsWith("on")) n.addEventListener(k.slice(2), v);
    else if (v !== undefined && v !== null && v !== false) n.setAttribute(k, v === true ? "" : v);
  }
  for (const k of kids) if (k != null) n.append(k);
  return n;
}
function icon(id) {
  const s = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  const u = document.createElementNS("http://www.w3.org/2000/svg", "use");
  u.setAttribute("href", "#" + id);
  s.append(u);
  return s;
}
function toast(msg, kind = "") {
  const box = $("#toasts");
  // mesma mensagem já na tela: só renova o tempo, sem empilhar
  const same = $$(":scope > .toast", box).find((t) => t.dataset.msg === msg && !t.classList.contains("out"));
  if (same) { clearTimeout(same._timer); same._timer = arm(same); return; }
  const t = el("div", { class: "toast " + kind }, el("i"), el("span", { text: msg }));
  t.dataset.msg = msg;
  box.append(t);
  // no máximo 3 avisos de uma vez
  const live = $$(":scope > .toast:not(.out)", box);
  live.slice(0, Math.max(0, live.length - 3)).forEach((o) => { o.classList.add("out"); setTimeout(() => o.remove(), 300); });
  t._timer = arm(t);
  function arm(n) { return setTimeout(() => { n.classList.add("out"); setTimeout(() => n.remove(), 300); }, kind === "err" ? 6500 : 3200); }
}
function errText(e) { return typeof e === "string" ? e : (e && e.message) || String(e); }
function shortName(n) { return (n || "").replace(/\s*\(VB-Audio Virtual Cable\)/i, "").replace(/^Speakers? \((.*)\)$/i, "$1"); }
function sameChildren(list, keys) {
  const cur = $$(":scope > li", list).map((li) => li.dataset.key).join("|");
  return cur === keys.join("|");
}

/* ------------------------------------------------------------------ ações */
async function connectWifi(address, pin, deviceId, label) {
  try {
    await api.invoke("connect_wifi", { address, pin: pin || null, deviceId: deviceId || null });
  } catch (e) {
    if (errText(e) === "PIN_REQUIRED") askPin(label || address, (p) => connectWifi(address, p, deviceId, label));
    else toast(errText(e), "err");
  }
}
async function connectUsb(serial, pin, label) {
  try {
    await api.invoke("connect_usb", { serial, pin: pin || null });
  } catch (e) {
    if (errText(e) === "PIN_REQUIRED") askPin(label || serial, (p) => connectUsb(serial, p, label));
    else toast(errText(e), "err");
  }
}

/* ------------------------------------------------------------------ PIN */
let pinCb = null;
function askPin(label, cb) {
  pinCb = cb;
  $("#pin-desc").textContent = `PIN que aparece no Bezra Mic de “${label}”. Só é pedido na primeira vez.`;
  const boxes = $$("#pin-boxes input");
  boxes.forEach((b) => (b.value = ""));
  $("#pin-modal").classList.remove("hidden");
  setTimeout(() => boxes[0].focus(), 30);
}
function closePin() { $("#pin-modal").classList.add("hidden"); pinCb = null; }
function submitPin() {
  const pin = $$("#pin-boxes input").map((b) => b.value).join("");
  if (pin.length !== 6) {
    const pb = $("#pin-boxes");
    pb.classList.remove("shake"); void pb.offsetWidth; pb.classList.add("shake");
    return;
  }
  const cb = pinCb;
  closePin();
  cb && cb(pin);
}
function setupPinBoxes() {
  const boxes = $$("#pin-boxes input");
  boxes.forEach((b, i) => {
    b.addEventListener("input", () => {
      b.value = b.value.replace(/\D/g, "").slice(-1);
      if (b.value && i < boxes.length - 1) boxes[i + 1].focus();
      if (boxes.every((x) => x.value)) submitPin();
    });
    b.addEventListener("keydown", (e) => {
      if (e.key === "Backspace" && !b.value && i > 0) boxes[i - 1].focus();
      if (e.key === "Enter") submitPin();
      if (e.key === "Escape") closePin();
    });
    b.addEventListener("paste", (e) => {
      const d = (e.clipboardData.getData("text") || "").replace(/\D/g, "").slice(0, 6);
      if (!d) return;
      e.preventDefault();
      d.split("").forEach((c, j) => boxes[j] && (boxes[j].value = c));
      (boxes[d.length] || boxes[5]).focus();
      if (d.length === 6) submitPin();
    });
  });
  $("#pin-ok").addEventListener("click", submitPin);
  $("#pin-cancel").addEventListener("click", closePin);
}

/* ------------------------------------------------------------------ render: conexão */
function renderDiscovered() {
  const list = $("#discovered");
  const items = S.discovered || [];
  $("#discovered-empty").classList.toggle("hidden", items.length > 0);
  const live = S.conn.status === "connected" ? S.conn.deviceId : null;
  const keys = items.map((d) => `${d.id}:${d.address}:${d.busy}:${d.saved}:${live === d.id}`);
  if (sameChildren(list, keys)) return;
  list.replaceChildren(
    ...items.map((d, i) => {
      const current = live === d.id;
      const meta = el("div", { class: "device-meta" }, el("span", { class: "mono", text: d.address }));
      if (current) meta.append(el("span", { class: "tag", text: "• conectado" }));
      else if (d.busy) meta.append(el("span", { class: "tag warn", text: "• em uso" }));
      else if (d.saved) meta.append(el("span", { class: "tag", text: "• pareado" }));
      const btn = el(
        "button",
        { class: "btn sm " + (current ? "ghost" : "primary"), disabled: current || d.busy, onclick: () => connectWifi(d.address, null, d.id, d.name) },
        current ? "Conectado" : "Conectar",
        current ? null : icon("i-arrow")
      );
      return el("li", { class: "device" + (current ? " current" : ""), "data-key": keys[i] },
        el("div", { class: "device-ico" }, icon("i-phone")),
        el("div", { class: "device-main" }, el("div", { class: "device-name", text: d.name }), meta),
        btn);
    })
  );
}

function renderUsb() {
  const u = S.usb || {};
  const list = $("#usb-list");
  const devs = u.devices || [];
  const live = S.conn.status === "connected" && S.conn.transport === "usb";
  $("#usb-empty").classList.toggle("hidden", devs.length > 0);
  const emptyText = $("#usb-empty-text");
  if (!u.adbFound) {
    emptyText.replaceChildren("ADB não encontrado. ", el("a", { href: "#", onclick: (e) => { e.preventDefault(); api.invoke("open_link", { which: "platform-tools" }); } }, "Baixar Platform-Tools ↗"));
  } else if (u.error) {
    emptyText.textContent = u.error;
  } else {
    emptyText.textContent = "Nenhum celular no cabo. Conecte e confirme a depuração USB.";
  }
  const keys = devs.map((d) => `${d.serial}:${d.state}:${live}`);
  if (sameChildren(list, keys)) return;
  list.replaceChildren(
    ...devs.map((d, i) => {
      const ready = d.state === "device";
      const label = ready ? (live ? "• conectado" : d.saved ? "• pareado" : "• pronto") : d.state === "unauthorized" ? "• toque em Permitir no celular" : `• ${d.state}`;
      return el("li", { class: "device" + (live && ready ? " current" : ""), "data-key": keys[i] },
        el("div", { class: "device-ico" }, icon("i-usb")),
        el("div", { class: "device-main" },
          el("div", { class: "device-name", text: d.model }),
          el("div", { class: "device-meta" }, el("span", { class: "mono", text: d.serial }), el("span", { class: "tag" + (ready ? "" : " warn"), text: label }))),
        el("button", { class: "btn sm primary", disabled: !ready || live, onclick: () => connectUsb(d.serial, null, d.model) }, live && ready ? "Conectado" : "Conectar", live ? null : icon("i-arrow")));
    })
  );
}

function renderSaved() {
  const list = $("#saved-list");
  const items = S.saved || [];
  const keys = items.map((d) => `${d.id}:${d.lastAddress}:${d.usb}`);
  if (items.length === 0) {
    if (!list.querySelector(".saved-empty")) list.replaceChildren(el("li", { class: "saved-empty", "data-key": "" }, "Nenhum celular pareado ainda. O primeiro pareamento pede o PIN; depois conecta sozinho."));
    return;
  }
  if (sameChildren(list, keys)) return;
  list.replaceChildren(
    ...items.map((d, i) =>
      el("li", { "data-key": keys[i] },
        el("span", { class: "name", text: d.name }),
        el("span", { class: "meta mono", text: [d.lastAddress, d.usb ? "USB" : null].filter(Boolean).join(" · ") }),
        el("button", { class: "icon-btn forget", title: "Esquecer este celular", onclick: () => api.invoke("forget_device", { id: d.id }) }, icon("i-x"))))
  );
}

/* ------------------------------------------------------------------ render: hero */
function renderHero() {
  const c = S.conn;
  const hero = $("#hero");
  hero.dataset.status = c.status;
  hero.dataset.muted = String(c.status === "connected" && (S.muted || S.phoneMuted));
  const title = $("#hero-title");
  const sub = $("#hero-sub");
  const st = $("#status-text");
  const parts = [];
  switch (c.status) {
    case "connected": {
      st.textContent = S.muted ? "Silenciado" : S.phoneMuted ? "Silenciado no celular" : "Ao vivo";
      title.textContent = c.deviceName || "Celular";
      const tr = el("span", {}, icon(c.transport === "usb" ? "i-usb" : "i-wifi"), " ", c.transport === "usb" ? "Cabo USB" : "Wi-Fi");
      parts.push(tr, c.transport === "usb" ? null : el("span", { class: "mono", text: c.address }), `${(c.sampleRate || 48000) / 1000} kHz · 16 bits`);
      if (S.phoneBattery != null) parts.push(el("span", {}, icon("i-battery"), ` ${S.phoneBattery}%`));
      if (c.redundancy && c.transport !== "usb") parts.push("anti-perda ativo");
      break;
    }
    case "connecting":
      st.textContent = "Conectando";
      title.textContent = "Conectando…";
      parts.push(el("span", { class: "mono", text: c.address || "" }));
      break;
    case "reconnecting":
      st.textContent = `Reconectando · ${c.attempt}`;
      title.textContent = c.deviceName || "Reconectando…";
      parts.push(c.message || "Tentando de novo…");
      break;
    case "error":
      st.textContent = "Falhou";
      title.textContent = "Não foi possível conectar";
      parts.push(c.message || "");
      break;
    default:
      st.textContent = "Desconectado";
      title.textContent = "Nenhum celular conectado";
      parts.push((S.saved || []).length ? "Abra o app no celular: a conexão com celulares pareados é automática." : "Escolha um celular ao lado para começar.");
  }
  const nodes = [];
  parts.filter((p) => p != null && p !== "").forEach((p, i) => {
    if (i) nodes.push(el("span", { class: "sep", text: "•" }));
    nodes.push(typeof p === "string" ? el("span", { text: p }) : p);
  });
  sub.replaceChildren(...nodes);

  const mb = $("#btn-mute");
  mb.setAttribute("aria-pressed", String(!!S.muted));
  mb.title = (S.muted ? "Ativar microfone" : "Silenciar") + ` (${prettyShortcut(S.shortcut)})`;
  $("#btn-disconnect").classList.toggle("hidden", c.status === "idle" || c.status === "error");
  const ov = $("#viz-overlay");
  const notice = c.status === "connected" && c.phoneNotice ? c.phoneNotice : "";
  ov.classList.toggle("warn", !!notice);
  if (notice && notice !== lastNotice) toast("Celular: " + notice, c.phoneNoticeLevel >= 2 ? "err" : "");
  lastNotice = notice;
  ov.textContent =
    notice ? "Celular: " + notice :
    c.status === "connected" ? (S.output ? "" : "Escolha abaixo para onde enviar o áudio.") :
    c.status === "connecting" || c.status === "reconnecting" ? "Aguardando o áudio do celular…" :
    "O áudio do celular aparece aqui ao vivo.";
}

/* ------------------------------------------------------------------ render: saída */
function renderOutput() {
  const sel = $("#out-select");
  const outs = S.outputs || [];
  const opts = [["", "Nenhuma (pausado)"]];
  if (S.platform === "linux") opts.push([LINUX_VIRTUAL, "Bezra Mic — microfone virtual"]);
  outs.forEach((o) => opts.push([o, o]));
  const key = opts.map((o) => o[0]).join("|") + "#" + (S.outputDevice || "");
  if (sel.dataset.key !== key) {
    sel.replaceChildren(...opts.map(([v, t]) => el("option", { value: v, text: t })));
    sel.value = S.outputDevice || "";
    sel.dataset.key = key;
  }

  const badge = $("#out-badge");
  const isVirtual = !!S.virtualCable && S.outputDevice === S.virtualCable || S.linuxVirtualMic;
  if (S.output) {
    badge.className = "badge " + (isVirtual ? "ok" : "warn");
    badge.textContent = `${isVirtual ? "✓ " : ""}${shortName(S.linuxVirtualMic ? LINUX_VIRTUAL : S.output.name)} · ${S.output.sampleRate / 1000} kHz`;
  } else if (S.outputError) {
    badge.className = "badge err";
    badge.textContent = "Erro na saída";
  } else {
    badge.className = "badge";
    badge.textContent = "Pausado";
  }

  const call = $("#cable-callout");
  const action = $("#cable-action");
  let show = false;
  if (S.outputError) {
    show = true;
    $("#cable-title").textContent = "A saída de áudio falhou";
    $("#cable-text").textContent = S.outputError;
    action.textContent = "Tentar de novo";
    action.onclick = () => api.invoke("set_output", { name: S.outputDevice || null });
  } else if (!S.virtualCable) {
    show = true;
    if (S.platform === "linux") {
      $("#cable-title").textContent = "Crie o microfone virtual";
      $("#cable-text").replaceChildren("Um clique cria o dispositivo ", el("b", { text: "Bezra-Mic" }), " no PulseAudio/PipeWire. Ele aparece como microfone em qualquer app.");
      action.textContent = "Criar microfone virtual";
      action.onclick = async () => { try { await api.invoke("create_virtual_mic"); toast("Microfone virtual criado: escolha “Bezra-Mic” nos seus apps.", "ok"); } catch (e) { toast(errText(e), "err"); } };
    } else if (S.platform === "macos") {
      $("#cable-title").textContent = "Falta o driver de microfone virtual";
      $("#cable-text").replaceChildren("Instale o ", el("b", { text: "BlackHole 2ch" }), " (gratuito) e reabra o Bezra Mic.");
      action.replaceChildren("Baixar BlackHole", el("span", { class: "ext", text: "↗" }));
      action.onclick = () => api.invoke("open_link", { which: "blackhole" });
    } else {
      $("#cable-title").textContent = S.vmicInstalling ? "Instalando o microfone virtual…" : "Ative o microfone virtual";
      $("#cable-text").replaceChildren(
        ...(S.vmicInstalling
          ? ["Confirme as janelas do Windows (permissão e driver de áudio). Leva menos de um minuto."]
          : ["Um clique instala o driver gratuito ", el("b", { text: "VB-CABLE" }), " e o Windows passa a enxergar o celular como microfone."]),
      );
      action.disabled = !!S.vmicInstalling;
      action.replaceChildren(S.vmicInstalling ? "Instalando…" : "Instalar agora");
      action.onclick = async () => {
        action.disabled = true;
        action.textContent = "Instalando…";
        try { toast(await api.invoke("install_virtual_mic"), "ok"); }
        catch (e) { toast(errText(e), "err"); }
        finally {
          action.disabled = false;
          try { S = await api.invoke("get_state"); render(); } catch (_) {}
        }
      };
    }
  } else if (!isVirtual) {
    show = true;
    $("#cable-title").textContent = S.outputDevice ? "O áudio não está indo para o microfone virtual" : "Saída pausada";
    $("#cable-text").replaceChildren("Encontramos ", el("b", { text: shortName(S.virtualCable) }), ". Use-o para os apps receberem o celular como microfone.");
    action.textContent = "Usar microfone virtual";
    action.onclick = () => api.invoke("set_output", { name: S.virtualCable });
  }
  call.classList.toggle("hidden", !show);

  const hint = $("#out-hint");
  const micName = S.platform === "linux" ? "Bezra-Mic" : S.platform === "macos" ? "BlackHole 2ch" : "CABLE Output";
  hint.replaceChildren("Nos seus apps (Discord, OBS, Meet, Zoom, WhatsApp…), escolha ", el("b", { text: micName }), " como microfone.");
}

const NOISE_HINT = {
  off: "Áudio original do celular, sem tratamento.",
  soft: "Tira o ruído de fundo e mantém um pouco do ambiente. Som mais natural.",
  normal: "A IA remove ventilador, ar-condicionado, trânsito e chiado, preservando a voz.",
  strong: "Igual à IA e ainda silencia entre as falas: some teclado, cliques e barulhos curtos.",
};

function renderControls() {
  const g = $("#gain");
  if (document.activeElement !== g) {
    g.value = S.gainDb;
    paintRange(g);
  }
  $("#gain-val").textContent = `${S.gainDb > 0 ? "+" : ""}${(+S.gainDb).toFixed(1).replace(".0", "")} dB`;
  $$("#latency button").forEach((b) => b.classList.toggle("active", b.dataset.v === S.latency));
  const noise = S.noise || "normal";
  $$("#noise button").forEach((b) => b.classList.toggle("active", b.dataset.v === noise));
  $("#noise-hint").textContent = NOISE_HINT[noise] || "";
  $("#noise-val").textContent = noise === "off" ? "" : "RNNoise";

  const mt = $("#mon-toggle");
  mt.checked = !!S.monitorEnabled;
  const ms = $("#mon-select");
  const outs = (S.outputs || []).filter((o) => o !== S.outputDevice);
  const key = outs.join("|") + "#" + (S.monitorDevice || "");
  if (ms.dataset.key !== key) {
    ms.replaceChildren(el("option", { value: "", text: "Saída padrão do sistema" }), ...outs.map((o) => el("option", { value: o, text: o })));
    ms.value = S.monitorDevice || "";
    ms.dataset.key = key;
  }
  ms.disabled = !S.monitorEnabled;
  ms.parentElement.style.opacity = S.monitorEnabled ? 1 : 0.5;

  $$("[data-pref]").forEach((i) => (i.checked = !!S[i.dataset.pref]));
  $("#shortcut").textContent = prettyShortcut(S.shortcut);
  $("#about-text").textContent = `Bezra Mic v${S.version} · ${S.pcName} · ${S.platform}`;

  document.documentElement.dataset.theme = S.theme === "light" ? "light" : "dark";
  $("#btn-theme use").setAttribute("href", S.theme === "light" ? "#i-moon" : "#i-sun");
}

function prettyShortcut(s) {
  const mac = S && S.platform === "macos";
  return (s || "").replace("CommandOrControl", mac ? "⌘" : "Ctrl").split("+").join(" + ");
}
function paintRange(r) {
  const p = ((r.value - r.min) / (r.max - r.min)) * 100;
  r.style.setProperty("--p", p + "%");
}

function renderUpdate() {
  const u = S.update;
  const bar = $("#update-bar");
  bar.classList.toggle("hidden", !u);
  if (!u) return;
  bar.classList.toggle("error", u.state === "error");
  const btn = $("#update-action");
  const prog = $("#update-progress");
  prog.classList.toggle("hidden", u.state !== "downloading");
  $("#update-fill").style.width = Math.round((u.progress || 0) * 100) + "%";
  const v = "Bezra Mic " + u.version;
  const t = {
    available: [v + " disponível", u.inApp ? "Preparando o download…" : "Baixe a versão nova no site.", u.inApp ? "" : "Baixar"],
    downloading: ["Baixando " + v, Math.round((u.progress || 0) * 100) + "% · você pode continuar usando o app", ""],
    ready: [v + " pronto para instalar", "Leva poucos segundos. O app fecha, atualiza e abre de novo sozinho.", "Atualizar agora"],
    installing: ["Instalando " + v + "…", "O app vai reabrir sozinho.", ""],
    error: ["Falha na atualização", u.message || "", "Tentar de novo"],
  }[u.state] || [v, "", "Atualizar"];
  $("#update-title").textContent = t[0];
  $("#update-sub").textContent = t[1];
  btn.textContent = t[2];
  btn.classList.toggle("hidden", !t[2]);
}

function render() {
  if (!S) return;
  renderUpdate();
  renderDiscovered();
  renderUsb();
  renderSaved();
  renderHero();
  renderOutput();
  renderControls();
}

/* ------------------------------------------------------------------ medidores */
const canvas = $("#wave");
const ctx = canvas.getContext("2d");
const HIST = 180;
const hist = new Float32Array(HIST);
let vu = 0, peakHold = 0, peakAt = 0, lvlCss = 0;

function dbToNorm(db) { return Math.max(0, Math.min(1, (db + 60) / 60)); }

function onMeter(m) {
  M = m;
  hist.copyWithin(0, 1);
  hist[HIST - 1] = m.active ? dbToNorm(m.rmsDb) : 0;
  renderStats();
}

function fmt(v, d = 0) { return Number.isFinite(v) ? v.toFixed(d) : "—"; }
function renderStats() {
  const on = S && S.conn.status === "connected" && M;
  // sem innerHTML: valor e unidade montados com textContent
  const set = (id, value, unit = "", cls = "") => {
    const n = $(id);
    n.className = cls;
    if (unit) n.replaceChildren(value, el("small", { text: unit }));
    else n.textContent = value;
  };
  if (!on) {
    ["#st-lat", "#st-rtt", "#st-jit", "#st-buf", "#st-loss", "#st-rate"].forEach((id) => set(id, "—"));
    return;
  }
  const lat = M.latencyMs;
  set("#st-lat", `≈${fmt(lat)}`, "ms", lat < 80 ? "good" : lat < 150 ? "warn" : "bad");
  set("#st-rtt", fmt(M.rttMs, M.rttMs < 10 ? 1 : 0), "ms", M.rttMs < 20 ? "" : M.rttMs < 60 ? "warn" : "bad");
  set("#st-jit", fmt(M.jitterMs, 1), "ms", M.jitterMs < 5 ? "" : M.jitterMs < 15 ? "warn" : "bad");
  set("#st-buf", fmt(M.bufferMs), "ms");
  set("#st-loss", fmt(M.lossPct, M.lossPct < 10 ? 1 : 0), "%", M.lossPct < 1 ? "" : M.lossPct < 5 ? "warn" : "bad");
  set("#st-rate", fmt(M.kbps), "kb/s");
}

function resizeCanvas() {
  const r = canvas.getBoundingClientRect();
  const dpr = window.devicePixelRatio || 1;
  canvas.width = Math.max(1, Math.round(r.width * dpr));
  canvas.height = Math.max(1, Math.round(r.height * dpr));
  $(".vu-fill").style.setProperty("--vu-w", $(".vu-track").clientWidth + "px");
}
window.addEventListener("resize", resizeCanvas);

function frame(t) {
  requestAnimationFrame(frame);
  const W = canvas.width, H = canvas.height;
  const dpr = window.devicePixelRatio || 1;
  ctx.clearRect(0, 0, W, H);

  // grade sutil
  ctx.strokeStyle = "rgba(250,249,245,0.045)";
  ctx.lineWidth = 1;
  for (let i = 1; i < 4; i++) {
    const y = Math.round((H * i) / 4) + 0.5;
    ctx.beginPath(); ctx.moveTo(0, y); ctx.lineTo(W, y); ctx.stroke();
  }

  // barras espelhadas (histórico RMS)
  const gap = 2 * dpr;
  const bw = (W - gap * (HIST - 1)) / HIST;
  const mid = H / 2;
  const grad = ctx.createLinearGradient(0, 0, 0, H);
  grad.addColorStop(0, "#E3A58F");
  grad.addColorStop(0.5, "#CC785C");
  grad.addColorStop(1, "#E3A58F");
  for (let i = 0; i < HIST; i++) {
    const v = hist[i];
    const h = Math.max(1.5 * dpr, v * v * (H * 0.86));
    const x = i * (bw + gap);
    const age = i / HIST;
    ctx.globalAlpha = 0.15 + 0.85 * age * age;
    ctx.fillStyle = v > 0.02 ? grad : "rgba(160,157,150,0.35)";
    roundRect(ctx, x, mid - h / 2, Math.max(1, bw), h, Math.min(bw / 2, 3 * dpr));
  }
  ctx.globalAlpha = 1;

  // VU (ataque rápido, retorno suave) + marcador de pico
  const target = M && M.active ? dbToNorm(M.peakDb) : 0;
  vu = target > vu ? vu + (target - vu) * 0.6 : vu + (target - vu) * 0.12;
  if (target >= peakHold || t - peakAt > 1200) { peakHold = target; peakAt = t; }
  $("#vu-fill").style.width = (vu * 100).toFixed(2) + "%";
  $("#vu-peak").style.left = `calc(${(peakHold * 100).toFixed(2)}% - 2px)`;
  lvlCss += ((M && M.active ? dbToNorm(M.rmsDb) : 0) - lvlCss) * 0.25;
  $("#btn-mute").style.setProperty("--lvl", (lvlCss * lvlCss).toFixed(3));
}
function roundRect(c, x, y, w, h, r) {
  c.beginPath();
  c.moveTo(x + r, y);
  c.arcTo(x + w, y, x + w, y + h, r);
  c.arcTo(x + w, y + h, x, y + h, r);
  c.arcTo(x, y + h, x, y, r);
  c.arcTo(x, y, x + w, y, r);
  c.fill();
}

/* ------------------------------------------------------------------ eventos da UI */
function setupUi() {
  $$("#tabs button").forEach((b) =>
    b.addEventListener("click", () => {
      tab = b.dataset.tab;
      $$("#tabs button").forEach((x) => x.classList.toggle("active", x === b));
      $$(".tab-panel").forEach((p) => p.classList.toggle("hidden", p.dataset.panel !== tab));
      clearInterval(usbTimer);
      if (tab === "usb") {
        api.invoke("refresh_usb");
        usbTimer = setInterval(() => api.invoke("refresh_usb"), 2000);
      }
    })
  );
  $("#usb-refresh").addEventListener("click", () => api.invoke("refresh_usb"));
  // registrado uma vez só (antes ficava em renderControls e acumulava um ouvinte por render)
  $("#update-action").addEventListener("click", () => api.invoke("install_update").catch((e) => toast(errText(e), "err")));

  $("#manual-form").addEventListener("submit", (e) => {
    e.preventDefault();
    const ip = $("#manual-ip").value.trim();
    const pin = $("#manual-pin").value.replace(/\D/g, "");
    if (!ip) { $("#manual-ip").focus(); return toast("Digite o IP que aparece no celular."); }
    connectWifi(ip, pin, null, ip);
  });
  $("#manual-pin").addEventListener("input", (e) => (e.target.value = e.target.value.replace(/\D/g, "").slice(0, 6)));

  $("#btn-mute").addEventListener("click", () => api.invoke("set_muted", { muted: !(S && S.muted) }));
  $("#btn-disconnect").addEventListener("click", () => api.invoke("disconnect"));

  $("#out-select").addEventListener("change", (e) => api.invoke("set_output", { name: e.target.value || null }));
  const g = $("#gain");
  g.addEventListener("input", () => {
    paintRange(g);
    $("#gain-val").textContent = `${g.value > 0 ? "+" : ""}${(+g.value).toFixed(1).replace(".0", "")} dB`;
    api.invoke("set_gain", { db: +g.value });
  });
  g.addEventListener("dblclick", () => { g.value = 0; g.dispatchEvent(new Event("input")); });
  $$("#latency button").forEach((b) => b.addEventListener("click", () => api.invoke("set_latency", { profile: b.dataset.v })));
  $$("#noise button").forEach((b) => b.addEventListener("click", () => api.invoke("set_noise", { mode: b.dataset.v })));
  $("#mon-toggle").addEventListener("change", (e) => api.invoke("set_monitor", { enabled: e.target.checked, name: $("#mon-select").value || null }));
  $("#mon-select").addEventListener("change", (e) => api.invoke("set_monitor", { enabled: true, name: e.target.value || null }));

  $$("[data-pref]").forEach((i) => i.addEventListener("change", () => api.invoke("set_pref", { key: i.dataset.pref, value: i.checked })));
  $("#btn-theme").addEventListener("click", () => api.invoke("set_pref", { key: "theme", value: S && S.theme === "light" ? "dark" : "light" }));
  $("#btn-settings").addEventListener("click", () => $("#settings-modal").classList.remove("hidden"));
  $("#settings-close").addEventListener("click", () => $("#settings-modal").classList.add("hidden"));
  $$(".modal").forEach((m) => m.addEventListener("mousedown", (e) => { if (e.target === m) m.classList.add("hidden"); }));
  $("#btn-site").addEventListener("click", () => api.invoke("open_link", { which: "bezratech" }));
  $("#btn-logs").addEventListener("click", () => api.invoke("open_logs").catch((e) => toast(errText(e), "err")));
  $("#btn-quit").addEventListener("click", () => api.invoke("quit_app"));
  $("#btn-min").addEventListener("click", () => api.minimize());
  $("#btn-close").addEventListener("click", () => api.invoke("hide_window"));
  document.addEventListener("keydown", (e) => { if (e.key === "Escape") $$(".modal").forEach((m) => m.classList.add("hidden")); });
  document.addEventListener("contextmenu", (e) => { if (!e.target.closest("input")) e.preventDefault(); });
  setupPinBoxes();
}

/* ------------------------------------------------------------------ início */
let lastStatus = null;
async function boot() {
  setupUi();
  resizeCanvas();
  requestAnimationFrame(frame);
  await api.listen("bzmic://state", (s) => {
    const prev = lastStatus;
    S = s;
    lastStatus = s.conn.status;
    if (prev && prev !== "connected" && s.conn.status === "connected") toast(`Conectado a ${s.conn.deviceName}`, "ok");
    render();
  });
  await api.listen("bzmic://meter", onMeter);
  S = await api.invoke("get_state");
  lastStatus = S.conn.status;
  render();
  setTimeout(resizeCanvas, 50);
}
boot();

/* ------------------------------------------------------------------ modo demonstração
   Abrir ui/index.html direto no navegador (sem Tauri) mostra a interface com dados
   fictícios — útil para revisar o visual. ?demo=idle | nocable | light */
function createDemoBackend() {
  const q = new URLSearchParams(location.search).get("demo") || "connected";
  const handlers = {};
  const st = {
    conn: q === "idle" || q === "nocable"
      ? { status: "idle", redundancy: false, attempt: 0 }
      : { status: "connected", deviceName: "Galaxy S24 do Davi", deviceId: "a1", transport: "wifi", address: "192.168.0.14", sampleRate: 48000, frameMs: 10, redundancy: true, attempt: 0 },
    phoneMuted: false, phoneBattery: 82, muted: false, gainDb: 3, latency: "balanced", noise: "normal",
    autoReconnect: true, connectOnStart: true, startMinimized: false, closeToTray: true,
    theme: q === "light" ? "light" : "dark", shortcut: "CommandOrControl+Shift+M",
    outputs: q === "nocable" ? ["Alto-falantes (Realtek(R) Audio)", "Fones (WH-1000XM5)"] : ["CABLE Input (VB-Audio Virtual Cable)", "Alto-falantes (Realtek(R) Audio)", "Fones (WH-1000XM5)"],
    outputDevice: q === "nocable" ? null : "CABLE Input (VB-Audio Virtual Cable)",
    output: q === "nocable" ? null : { name: "CABLE Input (VB-Audio Virtual Cable)", sampleRate: 48000, channels: 2, bufferFrames: 240 },
    outputError: null, virtualCable: q === "nocable" ? null : "CABLE Input (VB-Audio Virtual Cable)",
    monitorEnabled: false, monitorDevice: null, monitor: null, monitorError: null,
    discovered: [
      { id: "a1", name: "Galaxy S24 do Davi", address: "192.168.0.14", busy: false, saved: true },
      { id: "b2", name: "Moto G84", address: "192.168.0.31", busy: false, saved: false },
    ].slice(0, q === "nocable" ? 0 : 2),
    saved: q === "nocable" ? [] : [{ id: "a1", name: "Galaxy S24 do Davi", lastAddress: "192.168.0.14", usb: true }],
    usb: { adbFound: true, devices: [{ serial: "R5CT80ABCD", state: "device", model: "SM S921B", saved: true }] },
    platform: "windows", version: "1.0.0", pcName: "DAVI-PC", linuxVirtualMic: false,
    update: new URLSearchParams(location.search).get("update")
      ? { state: new URLSearchParams(location.search).get("update"), version: "1.0.4", notes: "", progress: 0.62, message: "sem internet", inApp: true }
      : null,
  };
  const emit = (ev, p) => (handlers[ev] || []).forEach((h) => h(p));
  let t = 0;
  setInterval(() => {
    t += 0.05;
    const on = st.conn.status === "connected" && !st.muted;
    const env = on ? Math.max(0, Math.sin(t * 1.7) * 0.5 + Math.sin(t * 5.3) * 0.35 + Math.random() * 0.3) : 0;
    const db = env > 0.02 ? -50 + env * 46 : -120;
    emit("bzmic://meter", { peakDb: db + 6, rmsDb: db, active: st.conn.status === "connected", rttMs: 3.4 + Math.random(), jitterMs: 1.2 + Math.random() * 0.4, bufferMs: 31 + Math.random() * 3, targetMs: 32, latencyMs: 58 + Math.random() * 3, received: 1, concealed: 0, late: 0, underruns: 0, lossPct: 0, kbps: 1534 + Math.random() * 8, driftPpm: 120 });
  }, 50);
  return {
    async invoke(cmd, a) {
      switch (cmd) {
        case "get_state": return JSON.parse(JSON.stringify(st));
        case "set_muted": st.muted = a.muted; break;
        case "set_gain": st.gainDb = a.db; break;
        case "set_latency": st.latency = a.profile; break;
        case "set_noise": st.noise = a.mode; break;
        case "set_pref": st[a.key] = a.value; break;
        case "disconnect": st.conn = { status: "idle", attempt: 0 }; break;
        case "set_output": st.outputDevice = a.name; break;
        case "install_virtual_mic":
          await new Promise((r) => setTimeout(r, 1500));
          st.virtualCable = "CABLE Input (VB-Audio Virtual Cable)"; st.outputDevice = st.virtualCable;
          st.outputs = [...(st.outputs || []), st.virtualCable];
          return "Microfone virtual instalado! Nos seus apps, escolha “CABLE Output” como microfone.";
        case "open_logs": break;
        case "connect_wifi":
          if (!a.pin && !st.saved.find((d) => d.id === a.deviceId)) throw "PIN_REQUIRED";
          st.conn = { status: "connected", deviceName: "Moto G84", deviceId: "b2", transport: "wifi", address: a.address, sampleRate: 48000, redundancy: true, attempt: 0 };
          break;
        default: return null;
      }
      setTimeout(() => emit("bzmic://state", JSON.parse(JSON.stringify(st))), 10);
      return null;
    },
    async listen(ev, cb) { (handlers[ev] = handlers[ev] || []).push(cb); },
    minimize() {},
  };
}
