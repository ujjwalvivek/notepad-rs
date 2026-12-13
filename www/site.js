// notepad-rs site: the editor's gestures on a web page. Ctrl+K command bar, the rail
// (breadcrumb, left edge, Ctrl+B pins it), copy buttons, the secret-masking demo
// and a line:col style footer chip. Without it the rail sits at the top as a plain list.
(() => {
  const $ = (s, r = document) => r.querySelector(s);
  const $$ = (s, r = document) => [...r.querySelectorAll(s)];

  const PAGES = [
    { t: "Home", u: "/", r: "index.md" },
    { t: "Docs", u: "/docs/", r: "docs.md" },
    { t: "Changelog", u: "/changelog/", r: "changelog.md" },
    { t: "Privacy policy", u: "/privacy/", r: "privacy.md" },
  ];
  const LINKS = [
    { t: "Source on GitHub", u: "https://github.com/ujjwalvivek/notepad-rs", r: "github.com" },
    { t: "Latest release", u: "https://github.com/ujjwalvivek/notepad-rs/releases/latest", r: "github.com" },
  ];
  const here = location.pathname.replace(/index\.html$/, "");
  // Section titles without the markdown marks; a changelog date goes to the right column.
  const heads = $$("main h2[id], main h3[id]").map((h) => {
    const c = h.cloneNode(true);
    const when = c.querySelector(".when");
    c.querySelectorAll(".md, .when").forEach((n) => n.remove());
    return { t: c.textContent.trim(), u: "#" + h.id, r: when ? when.textContent.trim() : "", sub: h.tagName === "H3" };
  });
  const esc = (v) => String(v).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

  // ---- the frame's left edge, for the rail (100vw would count the scrollbar) ------
  const frame = $(".window");
  const place = () => frame.style.setProperty("--frame-left", frame.getBoundingClientRect().left + "px");
  addEventListener("resize", place);
  place();

  // ---- copy buttons --------------------------------------------------------------
  $$("[data-copy]").forEach((b) => {
    b.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(b.dataset.copy);
        const was = b.textContent;
        b.textContent = "copied";
        setTimeout(() => (b.textContent = was), 1200);
      } catch {}
    });
  });

  // ---- secret masking demo -------------------------------------------------------
  $$(".secret").forEach((s) => {
    const real = s.dataset.v;
    const dots = '<i></i>'.repeat(8);
    s.innerHTML = dots;
    s.setAttribute("role", "button");
    s.setAttribute("tabindex", "0");
    s.setAttribute("aria-label", "masked value, click to show");
    const flip = () => {
      const shown = s.classList.toggle("shown");
      s.innerHTML = shown ? real : dots;
    };
    s.addEventListener("click", flip);
    s.addEventListener("keydown", (e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), flip()));
  });

  // ---- rail: the site's only navigation, like the editor's -------------------------
  // Opens from the breadcrumb (as the editor's Crumb does), from the left edge, or with
  // Ctrl+B, which pins it. Pinned pushes the page right; the choice is remembered.
  // Wide screens start pinned (boot.js decides before the first paint).
  const rail = $(".rail");
  const railList = $(".rail-in");
  const edge = $(".edge");
  const root = document.documentElement;
  const crumbs = $$("[data-rail]");
  let closeT = 0;
  const isPinned = () => root.classList.contains("pinned");
  const sync = () => crumbs.forEach((c) => c.setAttribute("aria-expanded", String(isPinned() || rail.classList.contains("open"))));
  const open = () => { clearTimeout(closeT); rail.classList.add("open"); sync(); };
  const close = (now) => {
    if (isPinned()) return;
    clearTimeout(closeT);
    const go = () => { rail.classList.remove("open"); sync(); };
    now ? go() : (closeT = setTimeout(go, 220));
  };
  const pin = (on) => {
    root.classList.toggle("pinned", on);
    rail.classList.toggle("open", on);
    try { localStorage.setItem("np-rail", on ? "pin" : "auto"); } catch {}
    place();
    sync();
  };
  if (rail) {
    if (heads.length) {
      railList.insertAdjacentHTML("beforeend", "<h4>On this page</h4>" +
        heads.map((h) => `<a href="${h.u}"${h.sub ? ' class="sub"' : ""}>${h.r ? `<span class="f">${esc(h.r)}</span>` : ""}${esc(h.t)}</a>`).join(""));
    }
    railList.insertAdjacentHTML("beforeend", '<p class="hint">click the breadcrumb or rest on the left edge<br>Ctrl+B pins · Ctrl+K finds</p>');
    const first = $("h4", rail);
    first.insertAdjacentHTML("beforeend",
      '<button class="pin" title="Pin the rail (Ctrl+B)" aria-label="Pin the rail"><svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4"><path d="M6 2h4l-.5 4 2.5 2.5v1H4v-1L6.5 6z"/><path d="M8 9.5V14"/></svg></button>');
    $(".pin", rail).addEventListener("click", () => pin(!isPinned()));

    crumbs.forEach((c) => c.addEventListener("click", () => {
      if (isPinned()) pin(false), close(true);
      else rail.classList.contains("open") ? close(true) : open();
    }));
    let dwell = 0;
    edge.addEventListener("mouseenter", () => (dwell = setTimeout(open, 140)));
    edge.addEventListener("mouseleave", () => clearTimeout(dwell));
    rail.addEventListener("mouseenter", () => clearTimeout(closeT));
    rail.addEventListener("mouseleave", (e) => { if (!e.relatedTarget || !e.relatedTarget.closest("[data-rail]")) close(); });
    rail.addEventListener("click", (e) => { if (e.target.closest("a")) close(true); });
    document.addEventListener("pointerdown", (e) => {
      if (rail.classList.contains("open") && !isPinned() && !e.target.closest(".rail, [data-rail], .edge")) close(true);
    });
    window.addEventListener("keydown", (e) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "b") { e.preventDefault(); pin(!isPinned()); }
      else if (e.key === "Escape") close(true);
    });
    // No saved choice yet: follow the screen, the way boot.js picked.
    addEventListener("resize", () => {
      let s = null;
      try { s = localStorage.getItem("np-rail"); } catch {}
      if (!s && isPinned() !== innerWidth >= 1420) { root.classList.toggle("pinned", innerWidth >= 1420); place(); }
      rail.classList.toggle("open", isPinned() || rail.classList.contains("open"));
      sync();
    });
    if (isPinned()) rail.classList.add("open");
    sync();
  }

  // ---- command bar --------------------------------------------------------------
  const bar = $(".bar"), scrim = $(".scrim"), input = $(".bar input"), list = $(".bar ul");
  let items = [], sel = 0;

  const fuzzy = (q, s) => {
    q = q.toLowerCase(); s = s.toLowerCase();
    if (!q) return 1;
    const i = s.indexOf(q);
    if (i >= 0) return 100 - i;
    // Otherwise every query letter must start a word, in order ("ks" finds "Keys ... Secret").
    const starts = s.split(/[^a-z0-9]+/).filter(Boolean).map((w) => w[0]).join("");
    let j = 0;
    for (const c of starts) if (c === q[j] && ++j === q.length) return 10;
    return 0;
  };

  const COMMANDS = [
    { t: "Copy download link", run: () => navigator.clipboard.writeText("https://github.com/ujjwalvivek/notepad-rs/releases/latest"), r: "clipboard" },
    { t: "Copy winget command", run: () => navigator.clipboard.writeText("winget install ujjwalvivek.notepad-rs"), r: "clipboard" },
    { t: "Pin or unpin the rail", run: () => rail && pin(!isPinned()), r: "Ctrl+B" },
    { t: "Go to top", run: () => scrollTo({ top: 0 }), r: "Home" },
  ];

  // Grouped like the rail: Pages, Links, On this page, Commands. ">" keeps only the
  // commands and "@" only the sections. Inside a group the best match comes first.
  const GROUPS = () => [
    { h: "Pages", k: "", x: PAGES.map((p) => ({ ...p, ic: "·", cur: p.u === here })) },
    { h: "Links", k: "", x: LINKS.map((p) => ({ ...p, ic: "↗" })) },
    { h: "On this page", k: "@", x: heads.map((h) => ({ ...h, ic: h.sub ? "·" : "#" })) },
    { h: "Commands", k: ">", x: COMMANDS.map((c) => ({ ...c, ic: ">" })) },
  ];
  const render = () => {
    const q = input.value;
    const mode = q[0] === ">" || q[0] === "@" ? q[0] : "";
    const needle = (mode ? q.slice(1) : q).trim();
    items = [];
    let html = "";
    for (const g of GROUPS()) {
      if (mode && g.k !== mode) continue;
      const hits = g.x.map((x) => ({ x, s: fuzzy(needle, x.t) })).filter((o) => o.s > 0).sort((a, b) => b.s - a.s).map((o) => o.x);
      if (!hits.length) continue;
      html += `<li class="grp" aria-hidden="true">${g.h}<span>${hits.length}</span></li>`;
      for (const x of hits) {
        const i = items.push(x) - 1;
        html += `<li data-i="${i}" class="${[i === sel && "on", x.sub && "sub", x.cur && "cur"].filter(Boolean).join(" ")}"><span class="ic">${x.ic}</span>${esc(x.t)}<span class="r">${esc(x.cur ? "open" : x.r || "")}</span></li>`;
      }
    }
    sel = Math.min(sel, Math.max(0, items.length - 1));
    list.innerHTML = items.length ? html : '<div class="empty">Nothing matches.</div>';
    const on = $("li.on", list);
    if (on) on.scrollIntoView({ block: "nearest" });
  };
  const choose = (x) => {
    if (!x) return;
    hide();
    if (x.run) return x.run();
    if (x.u.startsWith("http")) window.open(x.u, "_blank", "noopener");
    else location.href = x.u;
  };
  const show = () => { bar.classList.add("open"); scrim.classList.add("open"); input.value = ""; sel = 0; render(); input.focus(); };
  const hide = () => { bar.classList.remove("open"); scrim.classList.remove("open"); };

  if (bar) {
    $$("[data-bar]").forEach((b) => b.addEventListener("click", show));
    scrim.addEventListener("click", hide);
    input.addEventListener("input", () => { sel = 0; render(); });
    list.addEventListener("click", (e) => { const li = e.target.closest("li[data-i]"); li && choose(items[+li.dataset.i]); });
    input.addEventListener("keydown", (e) => {
      if (e.key === "ArrowDown") { sel = Math.min(sel + 1, items.length - 1); render(); e.preventDefault(); }
      else if (e.key === "ArrowUp") { sel = Math.max(sel - 1, 0); render(); e.preventDefault(); }
      else if (e.key === "Enter") { choose(items[sel]); e.preventDefault(); }
      else if (e.key === "Escape") hide();
    });
    window.addEventListener("keydown", (e) => {
      if ((e.ctrlKey || e.metaKey) && (e.key.toLowerCase() === "k" || e.key.toLowerCase() === "p")) {
        e.preventDefault();
        bar.classList.contains("open") ? hide() : show();
      } else if (e.key === "Escape") hide();
    });
  }

  // ---- footer chip: the section you're in, like line:col --------------------------
  const pos = $(".status .pos");
  if (pos && heads.length) {
    const hs = $$("main h2[id]");
    const tick = () => {
      let cur = null;
      for (const h of hs) if (h.getBoundingClientRect().top < 120) cur = h;
      const n = cur ? hs.indexOf(cur) + 1 : 0;
      pos.textContent = cur ? `${n}:${hs.length} ${cur.id}` : `0:${hs.length} top`;
    };
    addEventListener("scroll", tick, { passive: true });
    tick();
  }
})();
