/* The circuit board behind the video. It is drawn once; only its few signals move. */
(() => {
  const c = document.getElementById("ground"); if (!c) return;
  const x = c.getContext("2d"), still = matchMedia("(prefers-reduced-motion: reduce)");
  let seed = 7; const rnd = () => ((seed = (seed * 16807) % 2147483647) - 1) / 2147483646;
  const traces = Array.from({ length: 34 }, (_, i) => {
    const left = i % 2 === 0, y0 = 40 + rnd() * 1000, pts = [[left ? -20 : 1940, y0]]; let px = left ? 0 : 1920, py = y0;
    for (let n = 0; n < 3 + rnd() * 2; n++) { px += (left ? 1 : -1) * (60 + rnd() * 170); pts.push([px, py]); const dy = (rnd() < .5 ? -1 : 1) * (24 + rnd() * 90); px += (left ? 1 : -1) * Math.abs(dy); py += dy; pts.push([px, py]); }
    let len = 0; const cum = [0]; for (let n = 1; n < pts.length; n++) { len += Math.hypot(pts[n][0] - pts[n - 1][0], pts[n][1] - pts[n - 1][1]); cum.push(len); }
    return { pts, cum, len, off: rnd() * 9, every: 5 + rnd() * 6, hot: rnd() < .3 };
  });
  const along = (t, d) => { let n = 1; while (n < t.cum.length - 1 && t.cum[n] < d) n++; const k = (d - t.cum[n - 1]) / (t.cum[n] - t.cum[n - 1]); return [t.pts[n - 1][0] + (t.pts[n][0] - t.pts[n - 1][0]) * k, t.pts[n - 1][1] + (t.pts[n][1] - t.pts[n - 1][1]) * k]; };
  let board, s, dx, dy;
  const draw = (t) => {
    x.setTransform(1, 0, 0, 1, 0, 0); x.drawImage(board, 0, 0); x.setTransform(s, 0, 0, s, dx, dy);
    for (const tr of traces) {
      const k = ((t + tr.off) % tr.every) / 2.6; if (k >= 1) continue;
      for (let i = 0; i < 9; i++) { const d = k * tr.len - i * 9; if (d < 0) break; const [a, b] = along(tr, d); x.fillStyle = `rgba(${tr.hot ? "255,169,77" : "99,230,190"},${.4 * (1 - i / 9)})`; x.beginPath(); x.arc(a, b, 2.6, 0, 7); x.fill(); }
    }
  };
  const size = () => {
    const r = Math.min(devicePixelRatio || 1, 2), w = innerWidth, h = innerHeight; c.width = w * r; c.height = h * r;
    s = Math.max(w / 1920, h / 1080) * r; dx = (w * r - 1920 * s) / 2; dy = (h * r - 1080 * s) / 2;
    board = document.createElement("canvas"); board.width = c.width; board.height = c.height;
    const b = board.getContext("2d"); b.fillStyle = "#121212"; b.fillRect(0, 0, board.width, board.height); b.setTransform(s, 0, 0, s, dx, dy);
    const g = b.createRadialGradient(960, 500, 60, 960, 540, 1100); g.addColorStop(0, "rgba(99,230,190,.055)"); g.addColorStop(1, "rgba(99,230,190,0)"); b.fillStyle = g; b.fillRect(-960, -540, 3840, 2160);
    b.lineWidth = 2; b.lineJoin = b.lineCap = "round";
    for (const t of traces) { b.strokeStyle = "rgba(99,230,190,.06)"; b.beginPath(); t.pts.forEach(([a, d], i) => (i ? b.lineTo(a, d) : b.moveTo(a, d))); b.stroke(); const e = t.pts.at(-1); b.fillStyle = "rgba(99,230,190,.1)"; b.beginPath(); b.arc(e[0], e[1], 4.5, 0, 7); b.fill(); }
    draw(3);
  };
  let last = 0;
  const tick = (now) => { if (!still.matches && !document.hidden && now - last > 32) { last = now; draw(now / 1000); } requestAnimationFrame(tick); };
  addEventListener("resize", size); size(); requestAnimationFrame(tick);
})();
