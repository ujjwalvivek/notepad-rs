// The desk around the window: small hand-drawn doodles that sway a little, and now and
// then one pings a neighbour with a short run of dots. Drawn on a canvas behind the
// window; only the space outside the frame is used. Reduced motion: drawn once, still.
// Without JS, site.css shows the same doodles as a static tile (img/scribbles.svg), built
// from the list below by scripts/scribbles-tile.mjs: rerun it after changing the list.
(() => {
  const INK = "#2c2c2c";
  const WARM = "rgba(242, 106, 58, 0.45)";
  const SCALE = 0.7;   // doodles are drawn at 70% of their path size
  const STROKE = 3.0;  // in path units: about 2.1px on screen
  const GAP = 118;     // rough spacing between doodles, px

  // Each doodle: size [w, h] in path units, and strokes [d, warm?]. The warm stroke is its
  // orange detail, shown on some doodles only.
  const ring = (cx, cy, r) => `M${cx - r} ${cy}a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0 ${-2 * r} 0`;
  const DOODLES = [
    // braces, with a caret between them
    { s: [48, 44], p: [["M14 0c-7 0-8 4-8 10s1 10-6 12c7 2 6 6 6 12s1 10 8 10M34 0c7 0 8 4 8 10s-1 10 6 12c-7 2-6 6-6 12s-1 10-8 10"], ["M24 15v14", 1]] },
    // coffee mug, steam
    { s: [50, 60], p: [["M2 20h36l-3 34c0 3-3 5-6 5H11c-3 0-6-2-6-5zM38 27c9-1 11 9 2 13"], ["M12 14c-4-5 4-7 0-12M21 14c-4-5 4-7 0-12M30 14c-4-5 4-7 0-12", 1]] },
    // mouse pointer, click marks
    { s: [36, 42], p: [["M0 0l2 36 9-9 7 15 6-3-7-15 13-1z"], ["M-5-5l-5-5M4-8v-6M-8 4h-6", 1]] },
    // bug, antennae
    { s: [44, 44], p: [["M22 10c-8 0-12 7-12 16s5 16 12 16 12-7 12-16-4-16-12-16zM22 12v29M10 22H2M34 22h8M11 32l-8 4M33 32l8 4"], ["M18 10c0-5-4-8-7-9M26 10c0-5 4-8 7-9", 1]] },
    // floppy disk, label
    { s: [40, 40], p: [["M0 2c0-1 1-2 2-2h30l8 8v30c0 1-1 2-2 2H2c-1 0-2-1-2-2zM8 0v12h20V0M8 40V24h24v16"], ["M13 31h14", 1]] },
    // Ctrl K keycap, the K
    { s: [44, 40], p: [["M0 2c0-1 1-2 2-2h40c1 0 2 1 2 2v36c0 1-1 2-2 2H2c-1 0-2-1-2-2zM1 34h42"], ["M16 9v18M28 9l-11 9 12 9", 1]] },
    // lightbulb, rays
    { s: [30, 56], p: [["M15 12C6 12 0 19 0 27c0 6 4 9 6 13 1 2 1 4 1 6h16c0-2 0-4 1-6 2-4 6-7 6-13 0-8-6-15-15-15zM8 51h14M10 56h10"], ["M15 6V0M-6 16l-5-3M36 16l5-3", 1]] },
    // sticky note, the ticks
    { s: [56, 56], p: [["M0 0h56v44L44 56H0zM44 56V44h12M22 14h24M22 28h20M22 42h14"], ["M8 14l3 3 6-7M8 28l3 3 6-7", 1]] },
    // I-beam caret, blinking stem
    { s: [16, 44], p: [["M0 0c4 0 7 1 8 4 1-3 4-4 8-4M0 44c4 0 7-1 8-4 1 3 4 4 8 4"], ["M8 6v32", 1]] },
    // semicolon
    { s: [12, 32], p: [["M6 18c2 0 3 2 2 6s-4 7-7 8"], [ring(6, 4, 3), 1]] },
    // </> tag
    { s: [60, 36], p: [["M14 4L0 18l14 14M46 4l14 14-14 14"], ["M36 0L24 36", 1]] },
    // sparkle
    { s: [20, 20], p: [["M10 0c1 7 3 9 10 10-7 1-9 3-10 10-1-7-3-9-10-10 7-1 9-3 10-10z", 1]] },
    // tangled squiggle, the bug hunt
    { s: [108, 34], p: [["M0 20c10-20 20 18 30 0s6-22-6-14 2 26 16 22 14-24 26-14-4 22 10 20 12-16 22-8"], [ring(108, 13, 1.5), 1]] },
    // terminal, the prompt
    { s: [62, 42], p: [["M0 2c0-1 1-2 2-2h58c1 0 2 1 2 2v38c0 1-1 2-2 2H2c-1 0-2-1-2-2zM0 10h62M18 31h10"], ["M8 20l6 5-6 5", 1]] },
    // paper plane, its trail
    { s: [50, 44], p: [["M0 18L50 0 38 44 24 28zM24 28l26-28M24 28l-4 14 10-8"], ["M-4 30c-6 2-8 8-16 8", 1]] },
    // smiley
    { s: [28, 28], p: [[ring(14, 14, 14) + "M9 10v2M19 10v2"], ["M8 18c3 4 9 4 12 0", 1]] },
    // hash
    { s: [18, 14], p: [["M2 0l4 14M0 4h18M0 10h18"], ["M10 0l4 14", 1]] },
    // plus
    { s: [14, 14], p: [["M0 7h14"], ["M7 0v14", 1]] },
    // git branch, one commit
    { s: [36, 48], p: [[ring(6, 6, 5) + ring(6, 42, 5) + "M6 11v26M30 19c0 12-24 8-24 18"], [ring(30, 14, 5), 1]] },
    // rain cloud
    { s: [50, 42], p: [["M12 28C5 28 2 24 2 20s3-8 8-8c1-6 6-10 12-10 7 0 11 4 12 9 6-1 12 3 12 9s-4 8-10 8z"], ["M14 34l-2 6M24 34l-2 6M34 34l-2 6", 1]] },
    // magnifier, glint
    { s: [44, 44], p: [[ring(18, 18, 14) + "M28 28l14 14"], ["M10 15c1-3 3-5 6-6", 1]] },
    // heart, shine
    { s: [40, 36], p: [["M20 34C8 26 0 18 0 10 0 4 5 0 10 0c4 0 8 2 10 6 2-4 6-6 10-6 5 0 10 4 10 10 0 8-8 16-20 24z"], ["M7 9c1-2 2-3 4-3", 1]] },
    // gear, hub
    { s: [40, 40], p: [[ring(20, 20, 12) + "M20 0v6M20 34v6M0 20h6M34 20h6M6 6l4 4M30 30l4 4M34 6l-4 4M10 30l-4 4"], [ring(20, 20, 4), 1]] },
    // padlock, keyhole
    { s: [32, 44], p: [["M2 18h28v24H2zM8 18v-6c0-6 4-10 8-10s8 4 8 10v6"], ["M16 26v7", 1]] },
    // clock, hands
    { s: [40, 40], p: [[ring(20, 20, 18)], ["M20 9v11l8 5", 1]] },
    // music notes
    { s: [36, 44], p: [["M12 36V4l22-4v32" + ring(7, 36, 5)], [ring(29, 32, 5), 1]] },
    // pencil, the tip
    { s: [48, 48], p: [["M8 30L36 2l10 10-28 28M32 6l10 10"], ["M8 30l10 10-14 4z", 1]] },
    // folder, the tab
    { s: [48, 38], p: [["M0 8v27c0 2 1 3 3 3h42c2 0 3-1 3-3V11c0-2-1-3-3-3H22"], ["M0 8c0-2 1-4 3-4h14l5 4", 1]] },
    // wifi
    { s: [40, 32], p: [["M2 10c10-10 26-10 36 0M8 17c7-6 17-6 24 0M14 24c4-3 8-3 12 0"], [ring(20, 30, 1.5), 1]] },
    // moon and a star
    { s: [44, 40], p: [["M24 2C14 4 8 12 8 21c0 10 8 18 18 18 6 0 11-2 14-6-12 2-22-8-20-20 0-4 2-8 4-11z"], ["M38 4l1 4 4 1-4 1-1 4-1-4-4-1 4-1z", 1]] },
    // battery, charging
    { s: [52, 26], p: [["M0 2c0-1 1-2 2-2h42c1 0 2 1 2 2v22c0 1-1 2-2 2H2c-1 0-2-1-2-2zM46 8h4v10h-4"], ["M7 6v14M13 6v14M19 6v14", 1]] },
    // eye, pupil
    { s: [48, 28], p: [["M0 14C8 3 16 0 24 0s16 3 24 14C40 25 32 28 24 28S8 25 0 14z" + ring(24, 14, 7)], [ring(24, 14, 2), 1]] },
    // rocket, flame
    { s: [36, 56], p: [["M18 0c10 8 12 22 8 36H10C6 22 8 8 18 0zM10 30l-8 10 9-2M26 30l8 10-9-2" + ring(18, 18, 4)], ["M13 40c0 6 5 10 5 14 0-4 5-8 5-14", 1]] },
    // paperclip
    { s: [20, 50], p: [["M16 14v24c0 6-3 10-8 10s-8-4-8-10V8c0-4 3-8 6-8s6 4 6 8v28"], ["M12 36c0 3-2 4-4 4s-4-1-4-4V14", 1]] },
    // checkbox, checked
    { s: [32, 32], p: [["M0 0h32v32H0z"], ["M7 16l6 7 13-14", 1]] },
  ].map((d) => ({ ...d, path: d.p.map(([s, w]) => ({ p: new Path2D(s), warm: !!w })) }));

  const cv = document.createElement("canvas");
  cv.className = "desk";
  cv.setAttribute("aria-hidden", "true");
  document.body.prepend(cv);
  document.documentElement.classList.add("desk-on");
  const g = cv.getContext("2d");
  const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
  const frame = document.querySelector(".window");

  // Seeded random, so the desk looks the same on every visit and every resize.
  let seed = 7;
  const rnd = () => ((seed = (seed * 16807) % 2147483647) - 1) / 2147483646;

  const RUN = 0.7, HOLD = 0.6, FADE = 0.9; // ping: dots run, target holds, fades
  let W = 0, H = 0, items = [], pings = [];

  const layout = () => {
    const dpr = Math.min(devicePixelRatio || 1, 2);
    W = innerWidth; H = innerHeight;
    cv.width = W * dpr; cv.height = H * dpr;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    const f = frame.getBoundingClientRect();
    seed = 7;
    items = [];
    // Jittered grid over the whole screen; keep the cells that sit clear of the frame.
    for (let y = GAP / 2; y < H + GAP / 2; y += GAP) {
      for (let x = GAP / 2; x < W + GAP / 2; x += GAP) {
        const d = DOODLES[Math.floor(rnd() * DOODLES.length)];
        const cx = x + (rnd() - 0.5) * GAP * 0.55, cy = y + (rnd() - 0.5) * GAP * 0.55;
        const r = Math.max(d.s[0], d.s[1]) * SCALE * 0.6;
        const skip = rnd() < 0.18; // a few empty cells, so it reads as scattered
        if (skip || (cx + r > f.left - 8 && cx - r < f.right + 8)) continue;
        // Only about one doodle in four shows its orange detail; the rest draw it in ink.
        items.push({ d, x: cx, y: cy, rot: (rnd() - 0.5) * 0.5, ph: rnd() * 6.28, sp: 0.5 + rnd() * 0.5, warm: rnd() < 0.25 });
      }
    }
    pings = [];
  };

  const drawItem = (it, t) => {
    const sway = still ? 0 : Math.sin(t * it.sp + it.ph);
    g.save();
    g.translate(it.x, it.y + sway * 1.5);
    g.rotate(it.rot + sway * 0.045);
    g.scale(SCALE, SCALE);
    g.translate(-it.d.s[0] / 2, -it.d.s[1] / 2);
    // Lit by a ping: the whole doodle goes orange, holds, then fades back to ink.
    const age = it.lit ? t - it.lit : 1e9;
    const k = age < 0 ? 0 : age < HOLD ? 1 : Math.max(0, 1 - (age - HOLD) / FADE);
    const ink = k ? `rgb(${44 + (242 - 44) * k * 0.85 | 0}, ${44 + (106 - 44) * k * 0.85 | 0}, ${44 + (58 - 44) * k * 0.85 | 0})` : INK;
    for (const s of it.d.path) {
      g.strokeStyle = s.warm && it.warm ? (k ? `rgba(242, 106, 58, ${0.45 + 0.5 * k})` : WARM) : ink;
      g.stroke(s.p);
    }
    g.restore();
  };

  // A ping: dots run from one doodle to a near neighbour, which lights up orange; the
  // dots and the glow fade together.
  const startPing = () => {
    if (items.length < 2 || pings.length >= 2) return;
    const a = items[Math.floor(Math.random() * items.length)];
    let best = null, bd = 1e9;
    for (const b of items) {
      if (b === a) continue;
      const dd = Math.hypot(b.x - a.x, b.y - a.y);
      if (dd > 60 && dd < 240 && dd < bd && Math.random() < 0.7) { best = b; bd = dd; }
    }
    if (best) pings.push({ a, b: best, t0: performance.now() / 1000 });
  };
  const drawPing = (pg, now) => {
    const age = now - pg.t0;
    if (age > RUN + HOLD + FADE) return false;
    const alpha = age < RUN + HOLD ? 1 : 1 - (age - RUN - HOLD) / FADE;
    const dx = pg.b.x - pg.a.x, dy = pg.b.y - pg.a.y, len = Math.hypot(dx, dy);
    const ux = dx / len, uy = dy / len, pad = 26, span = len - pad * 2;
    const reach = Math.min(1, age / RUN) * span;
    g.fillStyle = `rgba(242, 106, 58, ${0.55 * alpha})`;
    for (let s = 0; s <= reach; s += 9) {
      g.beginPath();
      g.arc(pg.a.x + ux * (pad + s), pg.a.y + uy * (pad + s), 1.3, 0, 6.283);
      g.fill();
    }
    if (age > RUN && !pg.lit) { pg.lit = true; pg.b.lit = pg.t0 + RUN; }
    return true;
  };

  let last = 0, nextPing = 1.5;
  const paint = (ms) => {
    const t = ms / 1000;
    g.clearRect(0, 0, W, H);
    g.lineWidth = STROKE;
    g.lineCap = g.lineJoin = "round";
    for (const it of items) drawItem(it, t);
    pings = pings.filter((pg) => drawPing(pg, t));
    if (!still && t > nextPing) { startPing(); nextPing = t + 2.2 + Math.random() * 2.8; }
  };
  const loop = (ms) => {
    // 30 frames a second is plenty for a sway; skip work while the tab is hidden.
    if (ms - last > 33) { last = ms; paint(ms); }
    requestAnimationFrame(loop);
  };

  layout();
  addEventListener("resize", () => { layout(); paint(performance.now()); });
  if (still) paint(0); else requestAnimationFrame(loop);
})();
