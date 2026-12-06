/* Bezra Mic · site de instalação.
 * Detecta o sistema do visitante, aponta os downloads para a última versão publicada no GitHub
 * e mostra versão e tamanho dos arquivos. Sem dependências. */
(() => {
  "use strict";
  document.documentElement.classList.add("js");

  // ---------- repositório ----------
  // Em <usuario>.github.io/<repo>/ o repositório vem do próprio endereço; fora dele, usa o padrão.
  const DEFAULT = { owner: "Davibzf", repo: "BezraMic" };
  const repo = (() => {
    const h = location.hostname;
    if (h.endsWith(".github.io")) {
      const owner = h.slice(0, -".github.io".length);
      const first = location.pathname.split("/").filter(Boolean)[0];
      if (owner && first) return { owner, repo: first };
    }
    return DEFAULT;
  })();
  const isDefaultRepo = repo.owner.toLowerCase() === DEFAULT.owner.toLowerCase() && repo.repo.toLowerCase() === DEFAULT.repo.toLowerCase();
  const GH = `https://github.com/${repo.owner}/${repo.repo}`;
  const assetUrl = (name) => `${GH}/releases/latest/download/${name}`;

  const ghLinks = { repo: GH, releases: `${GH}/releases`, actions: `${GH}/actions`, issues: `${GH}/issues` };
  document.querySelectorAll("[data-gh]").forEach((a) => { a.href = ghLinks[a.dataset.gh] || GH; });
  document.querySelectorAll("[data-asset]").forEach((a) => { a.href = assetUrl(a.dataset.asset); });
  if (!isDefaultRepo) document.getElementById("qr")?.remove(); // o QR pré-gerado aponta para o repositório padrão

  // ---------- sistema do visitante ----------
  const ua = navigator.userAgent;
  const plat = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || "";
  const os = /Android/i.test(ua) ? "android"
    : /iPhone|iPad|iPod/i.test(ua) || (/Mac/i.test(plat) && navigator.maxTouchPoints > 1) ? "ios"
    : /Win/i.test(plat) || /Windows/i.test(ua) ? "windows"
    : /Mac/i.test(plat) ? "mac"
    : /Linux|X11|CrOS/i.test(plat + ua) ? "linux"
    : "windows";

  const PRIMARY = {
    windows: { asset: "BezraMic-Windows-Setup.exe", label: "Baixar para Windows", sub: ".exe · Windows 10 e 11" },
    mac: { asset: "BezraMic-macOS.dmg", label: "Baixar para macOS", sub: ".dmg · Intel e Apple Silicon" },
    linux: { asset: "BezraMic-Linux.deb", label: "Baixar para Linux", sub: ".deb · Ubuntu e Debian" },
    android: { asset: "BezraMic-Android.apk", label: "Baixar para Android", sub: "APK · Android 8 ou superior" },
  };
  const setBtn = (id, cfg) => {
    const a = document.getElementById(id);
    a.dataset.asset = cfg.asset; a.href = assetUrl(cfg.asset);
    document.getElementById(id + "-label").textContent = cfg.label;
    document.getElementById(id + "-sub").textContent = cfg.sub;
  };

  if (os === "android") {
    // No celular: APK em destaque, e o segundo botão lembra que falta o app do PC.
    setBtn("cta-main", PRIMARY.android);
    const alt = document.getElementById("cta-alt");
    alt.removeAttribute("data-asset"); alt.href = "#baixar";
    document.getElementById("cta-alt-label").textContent = "App para o computador";
    document.getElementById("cta-alt-sub").textContent = "Windows, Linux e macOS";
    alt.querySelector("svg").innerHTML = '<rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8M12 16v4"/>';
    document.getElementById("qr")?.remove();
  } else if (os === "ios") {
    document.getElementById("ios-note").hidden = false;
  } else {
    setBtn("cta-main", PRIMARY[os]);
  }
  const mineOs = os === "ios" ? null : os;
  if (mineOs) document.querySelector(`.dl-card[data-os="${mineOs}"]`)?.classList.add("mine");

  // ---------- abas ----------
  const tabs = [...document.querySelectorAll('[role="tab"]')];
  const select = (tab, focus) => {
    tabs.forEach((t) => {
      const on = t === tab;
      t.setAttribute("aria-selected", on);
      t.tabIndex = on ? 0 : -1;
      document.getElementById(t.getAttribute("aria-controls")).hidden = !on;
    });
    if (focus) tab.focus();
  };
  tabs.forEach((t, i) => {
    t.addEventListener("click", () => select(t));
    t.addEventListener("keydown", (e) => {
      const d = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
      if (d) { e.preventDefault(); select(tabs[(i + d + tabs.length) % tabs.length], true); }
    });
  });
  const startTab = tabs.find((t) => t.dataset.tab === (os === "ios" ? "android" : os));
  if (startTab) select(startTab);

  // ---------- última versão (API pública do GitHub) ----------
  const fmtSize = (b) => (b >= 1048576 ? (b / 1048576).toFixed(1).replace(".", ",") + " MB" : Math.round(b / 1024) + " KB");
  const markMissing = () => {
    document.getElementById("no-release").hidden = false;
    document.getElementById("ver").textContent = "em breve";
    // Sem versão publicada, os links de download levariam a um 404: manda para a página de versões.
    document.querySelectorAll("a[data-asset]").forEach((a) => { a.href = ghLinks.releases; });
  };
  fetch(`https://api.github.com/repos/${repo.owner}/${repo.repo}/releases/latest`, { headers: { Accept: "application/vnd.github+json" } })
    .then((r) => {
      if (r.status === 404) { markMissing(); return null; }
      return r.ok ? r.json() : null; // limite de requisições etc.: mantém os links diretos
    })
    .then((rel) => {
      if (!rel) return;
      document.getElementById("ver").textContent = rel.tag_name;
      const assets = new Map((rel.assets || []).map((a) => [a.name, a]));
      document.querySelectorAll("[data-size]").forEach((el) => {
        const a = assets.get(el.dataset.size);
        if (a) el.textContent = "· " + fmtSize(a.size);
      });
      // Arquivo que não saiu nesta versão (ex.: build do macOS falhou): esconde em vez de dar 404.
      document.querySelectorAll("a[data-asset]").forEach((a) => {
        if (assets.has(a.dataset.asset)) return;
        if (a.id === "cta-main" || a.id === "cta-alt") a.href = "#baixar";
        else if (a.classList.contains("alt-link")) a.hidden = true;
        else { a.href = ghLinks.releases; a.querySelector("small")?.remove(); }
      });
    })
    .catch(() => {});

  // ---------- detalhes de interface ----------
  const nav = document.querySelector(".nav");
  const onScroll = () => nav.classList.toggle("scrolled", scrollY > 8);
  addEventListener("scroll", onScroll, { passive: true }); onScroll();

  if ("IntersectionObserver" in window && !matchMedia("(prefers-reduced-motion: reduce)").matches) {
    const io = new IntersectionObserver((es) => es.forEach((e) => {
      if (e.isIntersecting) { e.target.classList.add("in"); io.unobserve(e.target); }
    }), { rootMargin: "0px 0px -8% 0px" });
    document.querySelectorAll(".sec h2, .sub, .dl-card, .tabs, .mode, .feat, .faq, .final-in, .stats > div")
      .forEach((el, i) => { el.classList.add("reveal"); el.style.transitionDelay = (i % 4) * 60 + "ms"; io.observe(el); });
  }
})();
