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
let usbBusy = false; // refresh_usb em andamento (o adb pode levar segundos)
let connecting = false; // um pedido de conexão por vez (cliques repetidos criavam sessões em paralelo)
let badPinAsked = false; // PIN novo já pedido para esta falha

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
/* Desativa os botões "Conectar" enquanto um pedido está em andamento. */
function applyConnectBusy() {
  $$("#discovered .btn, #usb-list .btn, #manual-go").forEach((b) => {
    if (connecting && !b.disabled) { b.disabled = true; b.dataset.busy = "1"; }
    else if (!connecting && b.dataset.busy) { b.disabled = false; delete b.dataset.busy; }
  });
}
async function guardedConnect(cmd, args, onPin) {
  if (connecting) return;
  connecting = true;
  applyConnectBusy();
  try {
    await api.invoke(cmd, args);
  } catch (e) {
    if (errText(e) === "PIN_REQUIRED") onPin();
    else toast(errText(e), "err");
  } finally {
    connecting = false;
    applyConnectBusy();
  }
}
function connectWifi(address, pin, deviceId, label) {
  return guardedConnect("connect_wifi", { address, pin: pin || null, deviceId: deviceId || null },
    () => askPin(label || address, (p) => connectWifi(address, p, deviceId, label)));
}
function connectUsb(serial, pin, label) {
  return guardedConnect("connect_usb", { serial, pin: pin || null },
    () => askPin(label || serial, (p) => connectUsb(serial, p, label)));
}
function refreshUsb() {
  if (usbBusy) return;
  usbBusy = true;
  Promise.resolve(api.invoke("refresh_usb")).catch(() => {}).finally(() => (usbBusy = false));
}
/* PIN recusado por um celular já pareado (o PIN dele mudou): pede o novo uma vez por falha.
   O PIN digitado substitui o salvo quando a conexão dá certo. */
function checkBadPin(c) {
  if (c.status !== "error") { badPinAsked = false; return; }
  if (c.code !== "bad_pin" || badPinAsked || !c.retryAddress) return;
  badPinAsked = true;
  const label = c.deviceName || c.retryAddress;
  const desc = `O PIN de “${label}” não confere (ele pode ter mudado). Digite o PIN que aparece agora no celular.`;
  if (c.transport === "usb") askPin(label, (p) => connectUsb(c.retryAddress, p, label), desc);
  else askPin(label, (p) => connectWifi(c.retryAddress, p, c.deviceId, label), desc);
}

/* ------------------------------------------------------------------ PIN */
let pinCb = null;
function askPin(label, cb, desc) {
  pinCb = cb;
  $("#pin-desc").textContent = desc || `PIN que aparece no Bezra Mic de “${label}”. Só é pedido na primeira vez.`;
  const boxes = $$("#pin-boxes input");
  boxes.forEach((b) => (b.value = ""));
  openModal($("#pin-modal"), boxes[0]);
}
function closePin() { closeModal($("#pin-modal")); pinCb = null; }

/* ------------------------------------------------------------------ janelas (modais)
   Foco entra ao abrir, fica preso dentro (Tab) e volta para onde estava ao fechar. */
function openModal(m, first) {
  if (m.classList.contains("hidden")) m._ret = document.activeElement;
  m.classList.remove("hidden");
  setTimeout(() => {
    const f = first || focusables(m)[0];
    if (f) f.focus();
  }, 30);
}
function closeModal(m) {
  if (m.classList.contains("hidden")) return;
  m.classList.add("hidden");
  const r = m._ret;
  m._ret = null;
  if (r && document.contains(r) && typeof r.focus === "function") r.focus();
}
function closeAnyModal(m) { if (m.id === "pin-modal") closePin(); else closeModal(m); }
function focusables(m) {
  return $$("button, input, select, textarea, a[href], [tabindex]:not([tabindex='-1'])", m).filter((n) => !n.disabled && n.offsetParent !== null);
}
function trapFocus(e) {
  if (e.key !== "Tab") return;
  const m = $$(".modal").find((x) => !x.classList.contains("hidden"));
  if (!m) return;
  const f = focusables(m);
  if (!f.length) return;
  const first = f[0], last = f[f.length - 1];
  if (!m.contains(document.activeElement)) { e.preventDefault(); first.focus(); }
  else if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
  else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
}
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
        el("button", { class: "icon-btn forget", title: "Esquecer este celular", "aria-label": `Esquecer ${d.name}`, onclick: (e) => forgetClick(e.currentTarget, d) }, icon("i-x"))))
  );
}

/* "Esquecer": o primeiro clique pede confirmação no próprio botão; o segundo (em até 4 s) apaga. */
function forgetClick(b, d) {
  if (!b.classList.contains("armed")) {
    b.classList.add("armed");
    b.replaceChildren("Esquecer?");
    b.title = `Clique de novo para esquecer “${d.name}” (o PIN será pedido de novo)`;
    b._timer = setTimeout(() => { b.classList.remove("armed"); b.replaceChildren(icon("i-x")); b.title = "Esquecer este celular"; }, 4000);
    return;
  }
  clearTimeout(b._timer);
  b.disabled = true;
  Promise.resolve(api.invoke("forget_device", { id: d.id }))
    .then(() => toast(`“${d.name}” esquecido.`))
    .catch((e) => { b.disabled = false; toast(errText(e), "err"); });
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
      // tentativa automática depois de uma falha: continua mostrando o motivo
      if (c.message) parts.push("Última tentativa: " + c.message);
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
  off: "Áudio original do celular, sem tratamento e sem atraso.",
  soft: "Tira cerca de 12 dB do ruído e mantém um pouco do ambiente. O som mais natural.",
  normal: "A IA tira cerca de 24 dB de ventilador, ar-condicionado, rua, teclado e chiado, sem cortar a voz.",
  strong: "Tira cerca de 40 dB: quase silêncio entre as falas. Para lugares bem barulhentos.",
};

function renderControls() {
  const g = $("#gain");
  if (document.activeElement !== g) {
    g.value = S.gainDb;
    paintRange(g);
  }
  $("#gain-val").textContent = `${S.gainDb > 0 ? "+" : ""}${(+S.gainDb).toFixed(1).replace(".0", "")} dB`;
  setSeg("#latency", S.latency);
  const noise = S.noise || "normal";
  setSeg("#noise", noise);
  $("#noise-hint").textContent = NOISE_HINT[noise] || "";
  $("#noise-val").textContent = noise === "off" ? "" : S.noiseEngine || "IA";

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
  const sw = $("#shortcut-warn");
  sw.classList.toggle("hidden", S.shortcutOk !== false);
  sw.textContent = S.shortcutOk === false ? `O atalho ${prettyShortcut(S.shortcut)} está em uso por outro programa.` : "";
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

const UPD_ICON = {
  download: '<svg viewBox="0 0 24 24"><path d="M12 4v11"/><path d="m7 10 5 5 5-5"/><path d="M5 20h14"/></svg>',
  spin: '<svg viewBox="0 0 24 24" class="spin"><path d="M21 12a9 9 0 1 1-6.2-8.55"/></svg>',
  ready: '<svg viewBox="0 0 24 24"><path d="M20 6 9 17l-5-5"/></svg>',
  error: '<svg viewBox="0 0 24 24"><path d="M12 8v5"/><path d="M12 16.5h.01"/><circle cx="12" cy="12" r="9"/></svg>',
};
let updIcon = "";

function renderUpdate() {
  const u = S.update;
  const bar = $("#update-bar");
  const overlay = $("#update-overlay");
  // instalando: a faixa some e entra a tela de instalação
  const installing = !!u && u.state === "installing";
  overlay.classList.toggle("hidden", !installing);
  bar.classList.toggle("hidden", !u || installing);
  if (!u) return;
  $("#uo-ver").textContent = u.version ? "Versão " + u.version : "";
  if (installing) return;
  bar.classList.toggle("error", u.state === "error");
  bar.classList.toggle("ready", u.state === "ready");
  const pct = Math.round((u.progress || 0) * 100);
  const downloading = u.state === "downloading";
  $("#update-progress").classList.toggle("hidden", !downloading);
  $("#update-fill").style.width = pct + "%";
  const pctEl = $("#update-pct");
  pctEl.classList.toggle("hidden", !downloading);
  pctEl.textContent = pct + "%";
  const t = {
    checking: ["Procurando atualização…", "", "", "spin"],
    available: ["Nova versão disponível", u.inApp ? "Preparando o download…" : "Baixe a versão nova no site.", u.inApp ? "" : "Baixar", "download"],
    downloading: ["Baixando a atualização", "Pode continuar usando o app normalmente.", "", "download"],
    ready: ["Atualização pronta", "Leva poucos segundos: o app fecha, atualiza e abre de novo sozinho.", "Atualizar agora", "ready"],
    error: ["Não deu para atualizar", u.message || "", "Tentar de novo", "error"],
  }[u.state] || ["Nova versão disponível", "", "Atualizar", "download"];
  $("#update-title").textContent = t[0];
  $("#update-ver").textContent = u.version && u.state !== "checking" ? "v" + String(u.version).replace(/^v/, "") : "";
  const sub = $("#update-sub");
  sub.textContent = t[1];
  sub.title = t[1];
  const btn = $("#update-action");
  btn.textContent = t[2];
  btn.classList.toggle("hidden", !t[2]);
  if (updIcon !== t[3]) { updIcon = t[3]; $("#update-icon").innerHTML = UPD_ICON[t[3]]; }
}

/** Depois que o app reabre já atualizado, avisa uma vez. */
function announceUpdated() {
  try {
    const prev = localStorage.getItem("bzmic.lastVersion");
    if (S && S.version) {
      if (prev && prev !== S.version) toast(`Bezra Mic atualizado para a versão ${S.version}`, "ok");
      localStorage.setItem("bzmic.lastVersion", S.version);
    }
  } catch (_) {}
}

function render() {
  if (!S) return;
  checkBadPin(S.conn);
  renderUpdate();
  renderDiscovered();
  renderUsb();
  renderSaved();
  renderHero();
  renderOutput();
  renderControls();
  renderCamera();
  if (connecting) applyConnectBusy();
}

/* ------------------------------------------------------------------ câmera */
const CAM_STATE = {
  off: ["", "Desligada"],
  waiting: ["", "Aguardando o celular"],
  starting: ["coral", "Iniciando…"],
  streaming: ["ok", "Ao vivo"],
  reconnecting: ["warn", "Reconectando o vídeo…"],
  unsupported: ["warn", "App do celular antigo"],
  permission: ["warn", "Sem permissão no celular"],
  unavailable: ["warn", "Câmera ocupada"],
  usb_tunnel: ["warn", "Vídeo indisponível no cabo"],
  error: ["err", "Erro na câmera"],
};
const CAM_CALLOUT = {
  unsupported: ["warn", "Atualize o app do celular", null],
  permission: ["warn", "Permita a câmera no celular", ["Verificar de novo", () => api.invoke("refresh_cameras")]],
  unavailable: ["warn", "A câmera do celular está ocupada", ["Verificar de novo", () => api.invoke("refresh_cameras")]],
  usb_tunnel: ["warn", "Vídeo pelo cabo indisponível", null],
  reconnecting: ["", "Reconectando o vídeo…", null],
  error: ["err", "A câmera não abriu", ["Tentar de novo", () => api.invoke("refresh_cameras")]],
};
const FACING = { front: "Frontal", back: "Traseira", external: "Externa", other: "Câmera" };
let VM = null; // último bzmic://video

function camLabel(c) {
  const l = (c.label || "").trim();
  return l || FACING[c.facing] || "Câmera";
}
function setSeg(sel, value, enabled) {
  $$(sel + " button").forEach((b) => {
    const on = b.dataset.v === String(value);
    b.classList.toggle("active", on);
    b.setAttribute("aria-checked", String(on));
    b.tabIndex = on ? 0 : -1;
    if (enabled) b.disabled = !enabled(b.dataset.v);
  });
}

function renderCamera() {
  const v = S.video;
  if (!v) return;
  const card = $("#camera-card");
  card.dataset.mode = v.mode;
  $("#cam-body").classList.toggle("hidden", v.mode === "audio");
  setSeg("#media-mode", v.mode);

  const [cls, text] = CAM_STATE[v.state] || ["", v.state];
  const badge = $("#cam-badge");
  badge.className = "badge " + cls;
  const st = v.stream;
  badge.textContent = v.state === "streaming" && st ? `● ${text} · ${st.width}×${st.height}` : (v.mode === "audio" ? "Só áudio" : text);

  // aviso
  const call = $("#cam-callout");
  const info = CAM_CALLOUT[v.state];
  const show = !!info && v.mode !== "audio" && !!v.message;
  call.classList.toggle("hidden", !show);
  if (show) {
    call.className = "callout " + info[0];
    $("#cam-callout-title").textContent = info[1];
    $("#cam-callout-text").textContent = v.message;
    const act = $("#cam-callout-action");
    act.classList.toggle("hidden", !info[2]);
    if (info[2]) { act.textContent = info[2][0]; act.onclick = () => info[2][1]().catch((e) => toast(errText(e), "err")); }
  }

  // câmeras
  const sel = $("#cam-select");
  const cams = v.cameras || [];
  const key = cams.map((c) => c.id + ":" + c.label).join("|") + "#" + (v.cameraId || "");
  if (sel.dataset.key !== key) {
    sel.replaceChildren(...(cams.length ? cams.map((c) => el("option", { value: c.id, text: camLabel(c) })) : [el("option", { value: "", text: S.conn.status === "connected" ? "Carregando as câmeras…" : "Conecte o celular" })]));
    sel.value = v.cameraId || (cams[0] && cams[0].id) || "";
    sel.dataset.key = key;
  }
  sel.disabled = cams.length === 0;
  const cam = cams.find((c) => c.id === v.cameraId) || null;
  setSeg("#cam-res", v.resolution, (r) => !cam || cam.resolutions.includes(r));
  setSeg("#cam-fps", v.fps, (f) => f !== "60" || !cam || cam.fps60);
  setSeg("#cam-mirror", v.mirror);
  const q = $("#cam-quality");
  if (!$$("option", q).some((o) => o.value === String(v.kbps))) q.append(el("option", { value: String(v.kbps), text: `${(v.kbps / 1000).toLocaleString("pt-BR")} Mb/s` }));
  if (document.activeElement !== q) q.value = String(v.kbps);
  $("#torch-row").classList.toggle("hidden", !v.torchAvailable);
  $("#cam-torch").checked = !!v.torch;
  $("#cam-avsync").checked = !!v.avSync;

  // prévia
  const pb = $("#btn-preview");
  pb.setAttribute("aria-pressed", String(!!v.previewVisible));
  $("span", pb).textContent = v.previewVisible ? "Ocultar prévia" : "Mostrar prévia";
  $("use", pb).setAttribute("href", v.previewVisible ? "#i-eye-off" : "#i-eye");
  $("#btn-overlay").setAttribute("aria-pressed", String(!!v.previewOverlay));
  renderVcam();
  Preview.sync();
  renderPreviewChrome();
}

function renderVcam() {
  const vc = S.video.vcam || {};
  const p = vc.probe || {};
  const fs = vc.state || {};
  const status = $("#vcam-status");
  const tog = $("#vcam-toggle");
  tog.checked = !!vc.enabled;
  tog.disabled = !p.supported;
  let cls = "", text;
  if (!p.supported) text = "Indisponível neste sistema";
  else if (!vc.enabled) text = p.ready ? "Desligada · pronta para usar" : "Desligada";
  else if (fs.running && fs.inUse) { cls = "ok"; text = "● Em uso por um app" + (fs.placeholder ? " · aguardando o celular" : ""); }
  else if (fs.running) { cls = "ok"; text = fs.placeholder ? "Ligada · mostrando “aguardando o celular”" : "Ligada · enviando a câmera"; }
  else if (fs.error) { cls = "warn"; text = fs.error; }
  else { cls = "warn"; text = "Ligando…"; }
  status.className = "vcam-status " + cls;
  status.textContent = text;

  const hint = $("#vcam-hint");
  const cmd = $("#vcam-cmd");
  const install = $("#vcam-install");
  install.classList.add("hidden");
  cmd.classList.add("hidden");
  if (S.platform === "macos") {
    hint.replaceChildren("A câmera virtual ainda não existe no macOS. Por enquanto, no OBS adicione ", el("b", { text: "Captura de janela" }), " desta janela e use a ", el("b", { text: "Câmera virtual do OBS" }), ".");
  } else if (S.platform === "linux") {
    if (p.ready) hint.replaceChildren("Nos seus apps (Meet, Zoom, OBS, Discord…), escolha ", el("b", { text: "Bezra Cam" }), " como câmera.", p.device ? ` Dispositivo: ${p.device}.` : "");
    else {
      hint.textContent = p.message || "Crie a câmera virtual com o v4l2loopback:";
      if (p.command) { cmd.classList.remove("hidden"); $("#vcam-cmd-text").textContent = p.command; }
    }
  } else {
    hint.replaceChildren(p.ready ? "Nos seus apps (Meet, Zoom, Teams, OBS, Discord…), escolha " : (p.message || "") + " ", ...(p.ready ? [el("b", { text: "Bezra Cam" }), " como câmera."] : []));
    if (p.supported && !p.ready && !/em breve/i.test(p.message || "")) install.classList.remove("hidden");
  }
  $("#vcam-row").classList.toggle("hidden", !p.supported || !(p.ready || vc.enabled || !install.classList.contains("hidden")));
  const size = $("#vcam-size");
  if (document.activeElement !== size) size.value = String(vc.height || 720);
}

function renderPreviewChrome() {
  const v = S && S.video;
  if (!v) return;
  const box = $("#preview");
  const live = Preview.live && v.state === "streaming";
  box.dataset.state = !v.previewVisible ? "hidden" : live ? "live" : "off";
  $("#preview-live").classList.toggle("hidden", !live);
  $("#preview-ov").classList.toggle("hidden", !(live && v.previewOverlay));
  $("#preview-msg").textContent =
    !v.previewVisible ? "Prévia oculta (economiza CPU). A câmera continua indo para a Bezra Cam." :
    v.state === "waiting" ? "Conecte o celular para ver a câmera." :
    v.state === "streaming" ? "Recebendo o vídeo…" :
    v.state === "starting" ? "Abrindo a câmera do celular…" :
    (CAM_STATE[v.state] || ["", ""])[1];
  $("#preview-path").textContent = Preview.running ? (Preview.codec === "h264" ? "H.264 · WebCodecs" : Preview.codec === "jpeg" ? "JPEG · reduzida" : "demonstração") : "";
}

function onVideoMeter(m) {
  VM = m;
  if (!S || !S.video) return;
  const set = (id, value, cls = "") => { const n = $(id); n.textContent = value; n.className = cls; };
  const lat = m.latencyMs;
  set("#ov-fps", m.active ? fmt(m.fps) : "—", m.fps >= 24 ? "good" : m.fps >= 15 ? "warn" : "bad");
  set("#ov-lat", lat != null ? `${fmt(lat)} ms` : "—", lat == null ? "" : lat < 80 ? "good" : lat < 150 ? "warn" : "bad");
  set("#ov-p95", m.latencyP95Ms != null ? `${fmt(m.latencyP95Ms)} ms` : "—");
  set("#ov-res", m.width ? `${m.width}×${m.height}` : "—");
  set("#ov-rate", m.kbps ? `${(m.kbps / 1000).toFixed(1)} Mb/s` : "—");
  set("#ov-drop", String((m.dropped || 0) + (m.gaps || 0)), (m.dropped || 0) + (m.gaps || 0) > 0 ? "warn" : "");
  const h = $("#avsync-hint");
  h.textContent = S.video.avSync && S.video.mode === "both" && m.avDelayMs > 0
    ? `Bezra Cam atrasada ${fmt(m.avDelayMs)} ms para casar com o microfone.`
    : S.video.avSync && S.video.mode !== "both" ? "Vale no modo Áudio + Câmera." : "Atrasa a Bezra Cam para a boca casar com a voz do microfone.";
}

/* Prévia: H.264 decodificado na própria janela (WebCodecs, por hardware) ou, se o webview não
   tiver H.264, JPEG já reduzido pelo app. Só roda com a prévia visível e a janela à mostra. */
const Preview = {
  running: false, live: false, codec: null, ch: null, dec: null, cfg: null, waitKey: true, ts: 0,
  pending: null, drawQueued: false, lastMsg: 0, errors: 0, forceJpeg: false, starting: false, demoTimer: 0,

  want() {
    return !!(S && S.video && S.video.mode !== "audio" && S.video.previewVisible && !document.hidden && (S.conn.status === "connected" || !T));
  },
  sync() {
    const w = this.want();
    if (w && !this.running && !this.starting) this.start();
    else if (!w && this.running) this.stop();
  },
  async pickCodec() {
    if (this.forceJpeg || typeof VideoDecoder === "undefined") return "jpeg";
    if (this._h264 === undefined) {
      try {
        const r = await VideoDecoder.isConfigSupported({ codec: "avc1.42E01F", optimizeForLatency: true });
        this._h264 = !!r.supported;
      } catch (_) { this._h264 = false; }
    }
    return this._h264 ? "h264" : "jpeg";
  },
  async start() {
    this.starting = true;
    try {
      if (!T) { this.startDemo(); return; }
      this.codec = await this.pickCodec();
      const ch = new T.core.Channel();
      ch.onmessage = (buf) => this.onMessage(buf);
      this.ch = ch;
      this.waitKey = true;
      this.lastMsg = performance.now();
      await api.invoke("preview_start", { channel: ch, codec: this.codec, maxWidth: 640, maxFps: 20 });
      this.running = true;
    } catch (e) {
      console.warn("prévia:", e);
    } finally {
      this.starting = false;
      renderPreviewChrome();
    }
  },
  stop() {
    this.running = false;
    this.live = false;
    if (this.ch) this.ch.onmessage = () => {};
    this.ch = null;
    clearInterval(this.demoTimer);
    this.closeDecoder();
    if (this.pending) { this.pending.close && this.pending.close(); this.pending = null; }
    if (T) api.invoke("preview_stop").catch(() => {});
    renderPreviewChrome();
  },
  restart() { this.stop(); this.sync(); },
  closeDecoder() {
    if (this.dec && this.dec.state !== "closed") { try { this.dec.close(); } catch (_) {} }
    this.dec = null;
  },
  onMessage(buf) {
    if (!(buf instanceof ArrayBuffer) || buf.byteLength < 12) return;
    this.lastMsg = performance.now();
    const dv = new DataView(buf);
    const type = dv.getUint8(0);
    if (type === 1) this.onConfig(dv, buf);
    else if (type === 2) this.onH264(dv, buf);
    else if (type === 3) this.onJpeg(dv, buf);
  },
  onConfig(dv, buf) {
    const desc = new Uint8Array(buf, 12);
    const hex = (b) => b.toString(16).padStart(2, "0").toUpperCase();
    const codec = `avc1.${hex(desc[1])}${hex(desc[2])}${hex(desc[3])}`;
    this.cfg = { mirror: dv.getUint8(1) === 1, rotation: dv.getUint16(2, true) };
    this.closeDecoder();
    try {
      this.dec = new VideoDecoder({
        output: (f) => this.present(f),
        error: (e) => this.onDecodeError(e),
      });
      this.dec.configure({ codec, description: desc, optimizeForLatency: true, hardwareAcceleration: "no-preference" });
      this.waitKey = true;
    } catch (e) { this.onDecodeError(e); }
  },
  onH264(dv, buf) {
    const d = this.dec;
    if (!d || d.state !== "configured") return;
    const key = (dv.getUint8(1) & 1) === 1;
    if (this.waitKey && !key) return;
    if (!key && d.decodeQueueSize > 2) {
      // janela ocupada: descarta e recomeça no próximo quadro-chave
      this.waitKey = true;
      if (T) api.invoke("request_keyframe").catch(() => {});
      return;
    }
    this.waitKey = false;
    this.ts += 33333;
    try { d.decode(new EncodedVideoChunk({ type: key ? "key" : "delta", timestamp: this.ts, data: new Uint8Array(buf, 12) })); }
    catch (e) { this.onDecodeError(e); }
  },
  onDecodeError(e) {
    console.warn("decodificador:", e);
    this.closeDecoder();
    if (++this.errors >= 3) { this.forceJpeg = true; this.errors = 0; }
    // reabre (H.264 de novo com config + quadro-chave novos, ou JPEG depois de 3 erros)
    setTimeout(() => this.restart(), 300);
  },
  async onJpeg(dv, buf) {
    const mirror = (dv.getUint8(1) & 1) === 1;
    try {
      const bmp = await createImageBitmap(new Blob([new Uint8Array(buf, 12)], { type: "image/jpeg" }));
      this.cfg = { mirror, rotation: 0 };
      this.present(bmp);
    } catch (_) {}
  },
  present(img) {
    if (!this.running) { img.close && img.close(); return; }
    if (this.pending) this.pending.close && this.pending.close();
    this.pending = img;
    if (!this.live) { this.live = true; renderPreviewChrome(); }
    if (!this.drawQueued) { this.drawQueued = true; requestAnimationFrame(() => this.draw()); }
  },
  draw() {
    this.drawQueued = false;
    const img = this.pending;
    if (!img) return;
    this.pending = null;
    const cv = $("#preview-canvas");
    const iw = img.displayWidth || img.width, ih = img.displayHeight || img.height;
    const rot = (this.cfg && this.cfg.rotation) || 0;
    const swap = rot === 90 || rot === 270;
    const w = swap ? ih : iw, h = swap ? iw : ih;
    if (cv.width !== w || cv.height !== h) { cv.width = w; cv.height = h; }
    const mode = S && S.video ? S.video.mirror : "auto";
    const mirror = mode === "on" || (mode === "auto" && this.cfg && this.cfg.mirror);
    const c = cv.getContext("2d");
    c.setTransform(1, 0, 0, 1, w / 2, h / 2);
    if (mirror) c.scale(-1, 1);
    if (rot) c.rotate((rot * Math.PI) / 180);
    c.drawImage(img, -iw / 2, -ih / 2);
    c.setTransform(1, 0, 0, 1, 0, 0);
    img.close && img.close();
  },
  /* demonstração (sem Tauri): padrão de teste animado, ou quadros H.264 injetados pelo teste */
  startDemo() {
    this.running = true;
    this.codec = "demo";
    if (new URLSearchParams(location.search).get("feed")) { this.codec = "h264"; return; }
    const cv = document.createElement("canvas");
    cv.width = 1280; cv.height = 720;
    const c = cv.getContext("2d");
    let n = 0;
    this.demoTimer = setInterval(() => {
      n++;
      const bars = ["#FAF9F5", "#E3A58F", "#CC785C", "#5DB872", "#8E8B82", "#9C5038", "#3D3D3A"];
      bars.forEach((b, i) => { c.fillStyle = b; c.fillRect((i * 1280) / 7, 0, 1280 / 7 + 1, 470); });
      c.fillStyle = "#141413"; c.fillRect(0, 470, 1280, 250);
      const x = 640 + Math.sin(n / 20) * 480;
      c.fillStyle = "#CC785C"; c.beginPath(); c.arc(x, 595, 70, 0, Math.PI * 2); c.fill();
      c.fillStyle = "#FAF9F5"; c.font = "600 54px Sora, sans-serif"; c.textAlign = "left";
      c.fillText("Bezra Cam · demonstração", 48, 560);
      c.font = "40px 'JetBrains Mono', monospace";
      c.fillText(new Date().toLocaleTimeString("pt-BR") + "." + String(n % 30).padStart(2, "0"), 48, 640);
      createImageBitmap(cv).then((b) => { this.cfg = { mirror: false, rotation: 0 }; this.present(b); });
    }, 1000 / 30);
  },
};
document.addEventListener("visibilitychange", () => Preview.sync());
// a prévia parou de chegar (ex.: a janela foi para a bandeja e o app desligou a prévia): religa
setInterval(() => {
  if (Preview.running && T && S && S.video && S.video.state === "streaming" && performance.now() - Preview.lastMsg > 3000) Preview.restart();
}, 1500);

function setupCamera() {
  const call = (cmd, args) => api.invoke(cmd, args).catch((e) => toast(errText(e), "err"));
  $$("#media-mode button").forEach((b) => b.addEventListener("click", () => call("set_media_mode", { mode: b.dataset.v })));
  $("#cam-select").addEventListener("change", (e) => e.target.value && call("set_camera", { id: e.target.value }));
  const fmtArgs = (o) => Object.assign({ resolution: S.video.resolution, fps: S.video.fps, kbps: S.video.kbps }, o);
  $$("#cam-res button").forEach((b) => b.addEventListener("click", () => call("set_video_format", fmtArgs({ resolution: b.dataset.v }))));
  $$("#cam-fps button").forEach((b) => b.addEventListener("click", () => call("set_video_format", fmtArgs({ fps: +b.dataset.v }))));
  $("#cam-quality").addEventListener("change", (e) => call("set_video_format", fmtArgs({ kbps: +e.target.value })));
  $$("#cam-mirror button").forEach((b) => b.addEventListener("click", () => call("set_mirror", { mode: b.dataset.v })));
  $("#cam-torch").addEventListener("change", (e) => call("set_torch", { on: e.target.checked }));
  $("#cam-avsync").addEventListener("change", (e) => call("set_av_sync", { on: e.target.checked }));
  $("#btn-preview").addEventListener("click", () => call("set_pref", { key: "previewVisible", value: !S.video.previewVisible }));
  $("#btn-overlay").addEventListener("click", () => call("set_pref", { key: "previewOverlay", value: !S.video.previewOverlay }));
  $("#vcam-toggle").addEventListener("change", (e) => call("set_vcam", { enabled: e.target.checked, height: null }));
  $("#vcam-size").addEventListener("change", (e) => call("set_vcam", { enabled: !!S.video.vcam.enabled, height: +e.target.value }));
  $("#vcam-install").addEventListener("click", async () => {
    try { toast(await api.invoke("install_vcam"), "ok"); } catch (e) { toast(errText(e), "err"); }
  });
  $("#vcam-copy").addEventListener("click", async () => {
    const t = $("#vcam-cmd-text").textContent;
    try { await navigator.clipboard.writeText(t); toast("Comando copiado. Cole no terminal.", "ok"); }
    catch (_) {
      const r = document.createRange(); r.selectNodeContents($("#vcam-cmd-text"));
      const s = getSelection(); s.removeAllRanges(); s.addRange(r);
      toast("Comando selecionado: use Ctrl+C.");
    }
  });
  // grupos de opções: setas movem a escolha (como botões de rádio)
  $$("[role=radiogroup]").forEach((g) => g.addEventListener("keydown", (e) => {
    if (!["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown"].includes(e.key)) return;
    const bs = $$("button:not([disabled])", g);
    const i = bs.indexOf(document.activeElement);
    if (i < 0) return;
    e.preventDefault();
    const n = bs[(i + (e.key === "ArrowLeft" || e.key === "ArrowUp" ? bs.length - 1 : 1)) % bs.length];
    n.focus(); n.click();
  }));
  if (!T) window.__bzmicPreview = { feed: (buf) => Preview.onMessage(buf), stats: () => ({ live: Preview.live, codec: Preview.codec, w: $("#preview-canvas").width, h: $("#preview-canvas").height }) };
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
      $$("#tabs button").forEach((x) => {
        const on = x === b;
        x.classList.toggle("active", on);
        x.setAttribute("aria-selected", String(on));
        x.tabIndex = on ? 0 : -1;
      });
      $$(".tab-panel").forEach((p) => p.classList.toggle("hidden", p.dataset.panel !== tab));
      clearInterval(usbTimer);
      if (tab === "usb") {
        refreshUsb();
        // a próxima consulta só sai quando a anterior terminar (refreshUsb ignora enquanto ocupado)
        usbTimer = setInterval(refreshUsb, 2000);
      }
    })
  );
  // abas: setas trocam de aba
  $("#tabs").addEventListener("keydown", (e) => {
    if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
    const bs = $$("#tabs button");
    const i = bs.indexOf(document.activeElement);
    if (i < 0) return;
    e.preventDefault();
    const n = bs[(i + (e.key === "ArrowLeft" ? bs.length - 1 : 1)) % bs.length];
    n.focus(); n.click();
  });
  $("#usb-refresh").addEventListener("click", refreshUsb);
  // registrado uma vez só (antes ficava em renderControls e acumulava um ouvinte por render)
  // e com trava: o botão fica desativado por 3 s após o clique (o lado Rust também recusa repetições)
  $("#update-action").addEventListener("click", (ev) => {
    const b = ev.currentTarget;
    if (b.disabled) return;
    b.disabled = true;
    setTimeout(() => (b.disabled = false), 3000);
    api.invoke("install_update").catch((e) => toast(errText(e), "err"));
  });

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
    api.invoke("set_gain", { db: +g.value, persist: false });
  });
  // grava no disco só ao soltar (a cada passo do arrasto travava o app gravando o arquivo)
  g.addEventListener("change", () => api.invoke("set_gain", { db: +g.value, persist: true }));
  g.addEventListener("dblclick", () => { g.value = 0; g.dispatchEvent(new Event("input")); g.dispatchEvent(new Event("change")); });
  $$("#latency button").forEach((b) => b.addEventListener("click", () => api.invoke("set_latency", { profile: b.dataset.v })));
  $$("#noise button").forEach((b) => b.addEventListener("click", () => api.invoke("set_noise", { mode: b.dataset.v })));
  $("#mon-toggle").addEventListener("change", (e) => api.invoke("set_monitor", { enabled: e.target.checked, name: $("#mon-select").value || null }));
  $("#mon-select").addEventListener("change", (e) => api.invoke("set_monitor", { enabled: true, name: e.target.value || null }));

  $$("[data-pref]").forEach((i) => i.addEventListener("change", () => api.invoke("set_pref", { key: i.dataset.pref, value: i.checked })));
  $("#btn-theme").addEventListener("click", () => api.invoke("set_pref", { key: "theme", value: S && S.theme === "light" ? "dark" : "light" }));
  $("#btn-settings").addEventListener("click", () => openModal($("#settings-modal")));
  $("#settings-close").addEventListener("click", () => closeModal($("#settings-modal")));
  $$(".modal").forEach((m) => m.addEventListener("mousedown", (e) => { if (e.target === m) closeAnyModal(m); }));
  $("#btn-site").addEventListener("click", () => api.invoke("open_link", { which: "bezratech" }));
  $("#btn-logs").addEventListener("click", () => api.invoke("open_logs").catch((e) => toast(errText(e), "err")));
  $("#btn-quit").addEventListener("click", () => api.invoke("quit_app"));
  $("#btn-min").addEventListener("click", () => api.minimize());
  $("#btn-close").addEventListener("click", () => api.invoke("hide_window"));
  // Esc fecha as janelas (a do PIN também esquece a ação pendente)
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") $$(".modal").forEach((m) => closeAnyModal(m));
    else trapFocus(e);
  });
  document.addEventListener("contextmenu", (e) => { if (!e.target.closest("input")) e.preventDefault(); });
  setupPinBoxes();
  setupCamera();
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
  await api.listen("bzmic://video", onVideoMeter);
  S = await api.invoke("get_state");
  lastStatus = S.conn.status;
  render();
  announceUpdated();
  setTimeout(resizeCanvas, 50);
}
boot();

/* ------------------------------------------------------------------ modo demonstração
   Abrir ui/index.html direto no navegador (sem Tauri) mostra a interface com dados
   fictícios — útil para revisar o visual. ?demo=idle | nocable | light | badpin,
   ?update=available | downloading | ready | checking | error, ?shortcut=busy
   Câmera: ?video=on | starting | old | perm | busy | usb | err | reconnecting (padrão: só áudio),
   ?platform=windows | linux | macos, ?vcam=on, ?feed=1 (prévia espera quadros H.264 injetados). */
function createDemoBackend() {
  const params = new URLSearchParams(location.search);
  const q = params.get("demo") || "connected";
  const vq = params.get("video");
  const platform = params.get("platform") || "windows";
  const vstate = { on: "streaming", starting: "starting", old: "unsupported", perm: "permission", busy: "unavailable", usb: "usb_tunnel", err: "error", reconnecting: "reconnecting" }[vq] || "off";
  const vmsg = {
    unsupported: "O app do celular é de uma versão sem câmera. Atualize o Bezra Mic no celular para usar a câmera.",
    permission: "Falta a permissão de câmera no celular. Abra o Bezra Mic no celular e toque em Permitir.",
    unavailable: "A câmera do celular está ocupada (outro app usando ou celular bloqueado).",
    usb_tunnel: "Não consegui abrir o túnel do vídeo pelo cabo. Reconecte o USB ou use o Wi-Fi.",
    error: "A câmera traseira está em uso por outro app.",
    reconnecting: "Canal de vídeo caiu; reconectando…",
  }[vstate] || null;
  const linux = platform === "linux";
  const video = {
    mode: vq ? "both" : "audio", state: vq ? vstate : "off", message: vmsg, capVideo: vstate !== "unsupported",
    cameras: vstate === "unsupported" ? [] : [
      { id: "0", label: "Traseira · principal", facing: "back", torch: true, resolutions: ["480p", "720p", "1080p"], fps60: true },
      { id: "2", label: "Traseira · grande-angular", facing: "back", torch: true, resolutions: ["480p", "720p", "1080p"], fps60: false },
      { id: "1", label: "Frontal", facing: "front", torch: false, resolutions: ["480p", "720p"], fps60: false },
    ],
    cameraId: "0", resolution: "720p", fps: 30, kbps: 0, mirror: "auto", torch: false, torchAvailable: true, avSync: true,
    stream: vstate === "streaming" ? { width: 1280, height: 720, codedWidth: 1280, codedHeight: 720, rotation: 0, mirror: false, fps: 30 } : null,
    previewOverlay: true, previewVisible: true,
    vcam: {
      enabled: params.get("vcam") === "on", height: 720,
      probe: platform === "macos" ? { supported: false, ready: false, message: "" }
        : linux ? { supported: true, ready: params.get("vcam") === "on", device: "Bezra Cam (/dev/video10)", message: "Instale o v4l2loopback (pacote v4l2loopback-dkms) e crie a câmera com o comando abaixo.", command: 'sudo modprobe v4l2loopback devices=1 video_nr=10 card_label="Bezra Cam" exclusive_caps=1' }
        : { supported: true, ready: true, device: "Bezra Cam", message: "Bezra Cam registrada. Nos seus apps, escolha “Bezra Cam” como câmera." },
      state: params.get("vcam") === "on" ? { running: true, inUse: true, placeholder: vstate !== "streaming", width: 1280, height: 720 } : { running: false },
    },
  };
  const handlers = {};
  const st = {
    conn: q === "badpin"
      ? { status: "error", message: "PIN incorreto. Confira o PIN que aparece na tela do celular.", code: "bad_pin", retryAddress: "192.168.0.14:48650", transport: "wifi", deviceId: "a1", deviceName: "Galaxy S24 do Davi", redundancy: false, attempt: 0 }
      : q === "idle" || q === "nocable"
      ? { status: "idle", redundancy: false, attempt: 0 }
      : { status: "connected", deviceName: "Galaxy S24 do Davi", deviceId: "a1", transport: "wifi", address: "192.168.0.14", sampleRate: 48000, frameMs: 10, redundancy: true, attempt: 0 },
    phoneMuted: false, phoneBattery: 82, muted: false, gainDb: 3, latency: "balanced", noise: "normal", noiseEngine: "DeepFilterNet",
    autoReconnect: true, connectOnStart: true, startMinimized: false, closeToTray: true,
    theme: q === "light" ? "light" : "dark", shortcut: "CommandOrControl+Shift+M", shortcutOk: params.get("shortcut") !== "busy",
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
    platform, version: "1.0.0", pcName: "DAVI-PC", linuxVirtualMic: false, video,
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
    if (Math.round(t / 0.05) % 5 === 0 && st.video.mode !== "audio") {
      const live = st.video.state === "streaming";
      emit("bzmic://video", { active: live, fps: live ? 29.8 + Math.random() * 0.4 : 0, fpsIn: 30, kbps: live ? 2380 + Math.random() * 90 : 0, latencyMs: live ? 41 + Math.random() * 6 : null, latencyP95Ms: live ? 58 : null, decodeMs: 3.1, width: live ? 1280 : 0, height: live ? 720 : 0, dropped: 0, gaps: 0, reconnects: 0, avDelayMs: st.video.avSync ? 22 : 0 });
    }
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
        case "set_pref":
          if (a.key === "previewVisible" || a.key === "previewOverlay") st.video[a.key] = a.value;
          else st[a.key] = a.value;
          break;
        case "set_media_mode":
          if (a.mode !== "audio" && !st.video.capVideo) { st.video.mode = a.mode; setTimeout(() => emit("bzmic://state", JSON.parse(JSON.stringify(st))), 10); throw "Atualize o app do celular para usar a câmera."; }
          st.video.mode = a.mode;
          if (a.mode === "audio") st.video.state = "off";
          else if (st.video.state === "off") {
            st.video.state = "starting";
            setTimeout(() => { st.video.state = "streaming"; st.video.stream = { width: 1280, height: 720, rotation: 0, mirror: false, fps: 30 }; emit("bzmic://state", JSON.parse(JSON.stringify(st))); }, 900);
          }
          break;
        case "set_camera": {
          st.video.cameraId = a.id;
          const c = st.video.cameras.find((x) => x.id === a.id);
          st.video.torchAvailable = !!(c && c.torch);
          if (c && !c.resolutions.includes(st.video.resolution)) st.video.resolution = c.resolutions[c.resolutions.length - 1];
          if (c && !c.fps60) st.video.fps = 30;
          break;
        }
        case "set_video_format": Object.assign(st.video, { resolution: a.resolution, fps: a.fps, kbps: a.kbps }); break;
        case "set_mirror": st.video.mirror = a.mode; break;
        case "set_torch": st.video.torch = a.on; break;
        case "set_av_sync": st.video.avSync = a.on; break;
        case "set_vcam":
          st.video.vcam.enabled = a.enabled;
          if (a.height) st.video.vcam.height = a.height;
          st.video.vcam.state = a.enabled && st.video.vcam.probe.ready ? { running: true, inUse: false, placeholder: st.video.state !== "streaming" }
            : a.enabled ? { running: false, error: platform === "linux" ? "Nenhum dispositivo v4l2loopback encontrado." : null } : { running: false };
          break;
        case "install_vcam": return "Bezra Cam instalada! Nos seus apps, escolha “Bezra Cam” como câmera.";
        case "refresh_cameras": case "request_keyframe": case "preview_start": case "preview_stop": return null;
        case "disconnect": st.conn = { status: "idle", attempt: 0 }; break;
        case "set_output": st.outputDevice = a.name; break;
        case "install_virtual_mic":
          await new Promise((r) => setTimeout(r, 1500));
          st.virtualCable = "CABLE Input (VB-Audio Virtual Cable)"; st.outputDevice = st.virtualCable;
          st.outputs = [...(st.outputs || []), st.virtualCable];
          return "Microfone virtual instalado! Nos seus apps, escolha “CABLE Output” como microfone.";
        case "open_logs": break;
        case "forget_device": st.saved = st.saved.filter((d) => d.id !== a.id); break;
        case "install_update":
          if (st.update && st.update.state === "ready") st.update.state = "installing";
          else if (st.update && st.update.state === "error") {
            st.update.state = "checking";
            setTimeout(() => { st.update.state = "error"; st.update.message = "Não consegui procurar a atualização. Verifique a conexão com a internet e tente de novo mais tarde."; emit("bzmic://state", JSON.parse(JSON.stringify(st))); }, 800);
          }
          break;
        case "connect_usb":
          await new Promise((r) => setTimeout(r, 300));
          st.conn = { status: "connected", deviceName: "SM S921B", deviceId: "a1", transport: "usb", address: "USB · " + a.serial, sampleRate: 48000, redundancy: false, attempt: 0 };
          break;
        case "connect_wifi":
          await new Promise((r) => setTimeout(r, 300));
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
