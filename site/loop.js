/* The loop of the mark, at work once: something disturbs the signal, and the loop steers it back. Then it rests.
   Without this script, or for people who ask for less motion, the drawing in the page stays as it is: calm. */
(() => {
  const loop = document.querySelector("svg.loop"), less = matchMedia("(prefers-reduced-motion: reduce)");
  if (!loop) return;
  const wave = loop.querySelector(".wave"), token = loop.querySelector(".token"), calm = wave.getAttribute("d");
  const bezier = (a, b, c, d, k) => (1 - k) ** 3 * a + 3 * (1 - k) ** 2 * k * b + 3 * (1 - k) * k * k * c + k ** 3 * d;
  // the calm wave as points
  const points = Array.from({ length: 49 }, (_, i) => { const u = i / 24; return u <= 1 ? [bezier(212, 226, 244, 256, u), bezier(260, 232, 232, 260, u)] : [bezier(256, 268, 286, 300, u - 1), bezier(260, 288, 268, 260, u - 1)]; });
  const shape = (noise, t) => points.map(([x, y], i) => {
    const u = i / 48, ends = Math.sin(Math.PI * Math.min(1, Math.max(0, u * 1.04 - 0.02)));
    const n = Math.sin(u * 21 + t * 5) * 15 + Math.sin(u * 37 - t * 7) * 10 + Math.sin(u * 9 + t * 3) * 9;
    return `${i ? "L" : "M"}${x.toFixed(2)} ${(y + (260 - y) * noise * 0.8 + n * ends * noise).toFixed(2)}`;
  }).join(" ");
  const TURN = 1.6, TURNS = 3; // three times round, in less than five seconds
  const level = (turn) => [1, 0.5, 0.18, 0][Math.min(3, turn)];
  const rest = () => { wave.setAttribute("d", calm); wave.setAttribute("stroke-width", 20); token.setAttribute("opacity", 0); };
  let began = 0;
  /** One picture of it. Says whether another one follows. */
  const draw = (now) => {
    began ||= now;
    const t = now / 1000, at = (now - began) / 1000, turn = at / TURN, k = Math.floor(turn), part = turn - k;
    if (less.matches || turn >= TURNS) { rest(); return false; }
    const steered = Math.min(1, Math.max(0, (part - 0.72) / 0.28)); // the signal settles where the loop steers
    const noise = (level(k) + (level(k + 1) - level(k)) * steered) * Math.min(1, at / 0.4);
    wave.setAttribute("d", shape(noise, t));
    wave.setAttribute("stroke-width", (20 - 12 * Math.min(1, noise * 1.6)).toFixed(2));
    const angle = (part * 2 - 0.5) * Math.PI;
    token.setAttribute("cx", (256 + 84 * Math.cos(angle)).toFixed(2));
    token.setAttribute("cy", (256 + 84 * Math.sin(angle)).toFixed(2));
    token.setAttribute("opacity", 1);
    return true;
  };
  const go = (now) => { if (draw(now)) requestAnimationFrame(go); };
  // when it is seen first
  new IntersectionObserver(([e], observer) => { if (e.isIntersecting) { observer.disconnect(); requestAnimationFrame(go); } }).observe(loop);
})();
