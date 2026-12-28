/* The circuit board behind the headline. It is drawn once; now and then a signal runs along it, while it can be seen. */
(() => {
  const c = document.getElementById("ground"), x = c.getContext("2d"), still = matchMedia("(prefers-reduced-motion: reduce)");
  let seed = 7; const rnd = () => ((seed = (seed * 16807) % 2147483647) - 1) / 2147483646;
  const traces = Array.from({ length: 30 }, (_, i) => {
    const left = i % 2 === 0, y0 = 20 + rnd() * 900, pts = [[left ? -20 : 1940, y0]]; let px = left ? 0 : 1920, py = y0;
    for (let n = 0; n < 3 + rnd() * 2; n++) { px += (left ? 1 : -1) * (60 + rnd() * 170); pts.push([px, py]); const dy = (rnd() < .5 ? -1 : 1) * (24 + rnd() * 90); px += (left ? 1 : -1) * Math.abs(dy); py += dy; pts.push([px, py]); }
    let len = 0; const cum = [0]; for (let n = 1; n < pts.length; n++) { len += Math.hypot(pts[n][0] - pts[n - 1][0], pts[n][1] - pts[n - 1][1]); cum.push(len); }
    return { pts, cum, len, off: rnd() * 12, every: 11 + rnd() * 9, hot: rnd() < .3, runs: i % 5 < 2 };
  });
  const along = (t, d) => { let n = 1; while (n < t.cum.length - 1 && t.cum[n] < d) n++; const k = (d - t.cum[n - 1]) / (t.cum[n] - t.cum[n - 1]); return [t.pts[n - 1][0] + (t.pts[n][0] - t.pts[n - 1][0]) * k, t.pts[n - 1][1] + (t.pts[n][1] - t.pts[n - 1][1]) * k]; };
  let board, s, dx;
  const draw = (t) => {
    x.setTransform(1, 0, 0, 1, 0, 0); x.clearRect(0, 0, c.width, c.height); x.drawImage(board, 0, 0); x.setTransform(s, 0, 0, s, dx, 0);
    for (const tr of traces) {
      const k = ((t + tr.off) % tr.every) / 3.6; if (!tr.runs || k >= 1) continue;
      for (let i = 0; i < 10; i++) { const d = k * tr.len - i * 9; if (d < 0) break; const [a, b] = along(tr, d); x.fillStyle = `rgba(${tr.hot ? "255,169,77" : "99,230,190"},${.45 * (1 - i / 10)})`; x.beginPath(); x.arc(a, b, 2.5, 0, 7); x.fill(); }
    }
  };
  const size = () => {
    const r = Math.min(devicePixelRatio || 1, 2), w = c.clientWidth, h = c.clientHeight; c.width = w * r; c.height = h * r;
    s = Math.max(w / 1920, h / 1000) * r; dx = (w * r - 1920 * s) / 2;
    board = document.createElement("canvas"); board.width = c.width; board.height = c.height;
    const b = board.getContext("2d"); b.setTransform(s, 0, 0, s, dx, 0); b.lineWidth = 2; b.lineJoin = b.lineCap = "round";
    for (const t of traces) { b.strokeStyle = "rgba(99,230,190,.085)"; b.beginPath(); t.pts.forEach(([a, d], i) => (i ? b.lineTo(a, d) : b.moveTo(a, d))); b.stroke(); const e = t.pts.at(-1); b.fillStyle = "rgba(99,230,190,.14)"; b.beginPath(); b.arc(e[0], e[1], 4.5, 0, 7); b.fill(); }
    draw(3);
  };
  let last = 0, seen = false;
  const tick = (now) => { if (!seen || still.matches) return; if (now - last > 32) { last = now; draw(now / 1000); } requestAnimationFrame(tick); };
  const go = () => { if (seen && !still.matches) requestAnimationFrame(tick); };
  addEventListener("resize", size); still.addEventListener("change", go); size();
  new IntersectionObserver(([e]) => { const was = seen; seen = e.isIntersecting; if (!was) go(); }).observe(c);
})();
