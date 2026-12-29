/* The copy button, the drawings, and the video in its place on the page. Without this script the video is a link and the command is selected by hand. */
(() => {
  const button = document.querySelector(".install button"), command = document.getElementById("install");
  if (navigator.clipboard) {
    button.hidden = false;
    button.addEventListener("click", async () => {
      try { await navigator.clipboard.writeText(command.textContent); button.textContent = "Copied"; } catch { getSelection().selectAllChildren(command); button.textContent = "Selected"; }
      setTimeout(() => { button.textContent = "Copy"; }, 1600);
    });
  }
  // Each drawing plays when it is seen first, and when the pointer comes to its card.
  const play = (drawing) => { drawing.classList.remove("plays"); drawing.getBoundingClientRect(); drawing.classList.add("plays"); };
  const seen = new IntersectionObserver((entries) => { for (const e of entries) if (e.isIntersecting) { seen.unobserve(e.target); play(e.target); } }, { threshold: 0.7 });
  for (const drawing of document.querySelectorAll(".draw")) {
    seen.observe(drawing);
    drawing.parentElement.addEventListener("pointerenter", () => { if (!drawing.getAnimations({ subtree: true }).some((a) => a.playState === "running")) play(drawing); });
  }
  const film = document.querySelector("a.film");
  film.addEventListener("click", (event) => {
    if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return; // a new tab or a download, as usual
    event.preventDefault();
    const video = document.createElement("video"), frame = document.createElement("div");
    // On a phone that is held upright, the video that was made for one. Its captions are part of the picture.
    const tall = matchMedia("(max-width: 40rem) and (orientation: portrait)").matches;
    Object.assign(video, { controls: true, playsInline: true, src: tall ? film.dataset.tall : film.href, poster: film.querySelector("img").currentSrc });
    if (!tall) video.append(Object.assign(document.createElement("track"), { kind: "captions", src: "captions.vtt", srclang: "en", label: "English" }));
    frame.className = tall ? "film tall" : "film";
    frame.append(video);
    film.replaceWith(frame);
    video.focus();
    video.play().catch(() => {}); // the controls are there if the browser wants a second click
  });
})();
