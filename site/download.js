/* The two download buttons, in the menu bar and under the headline: the package for this computer, and behind the arrow all others.
   Without this script there is one button that opens the list. Nothing is sent anywhere: the browser says what it runs on. */
(() => {
  const box = document.getElementById("download"), about = document.getElementById("about-it"), link = document.querySelector(".to-download");
  const bar = box.cloneNode(true), hints = navigator.userAgentData, agent = navigator.userAgent, platform = hints?.platform || navigator.platform || "";
  bar.removeAttribute("id");
  link.replaceWith(bar);

  // On a phone or a tablet there is nothing to install, so the button stays the list. An iPad says that it is a Mac, and a
  // large Android tablet that it is a Linux computer.
  const hand = /Android|iPhone|iPad|iPod|Mobile|CrOS/i.test(agent) || (navigator.maxTouchPoints > 1 && /^mac|^linux (arm|aarch)/i.test(navigator.platform || platform));
  const system = hand ? "" : /^win/i.test(platform) ? "windows" : /^mac/i.test(platform) ? "macos" : /linux/i.test(platform + agent) ? "linux" : "";
  const name = { windows: "Windows", macos: "macOS", linux: "Linux" }[system];

  /** "Download for macOS"; the bar leaves out the second part where it is narrow. */
  const label = (span) => { span.replaceChildren("Download", Object.assign(document.createElement("span"), { className: "for", textContent: ` for ${name}` })); return span; };
  const show = (arm) => {
    for (const place of [box, bar]) {
      const rows = [...place.querySelectorAll(`[data-system="${system}"]`)], details = place.querySelector("details"), summary = place.querySelector("summary");
      // On Linux only some browsers say which one it is, and there are packages for two kinds of processor. A wrong one helps nobody:
      // then the button opens the list.
      const known = (it) => /x86_64|amd64|aarch64|arm64/i.test(agent + platform) && it.dataset.distro?.split(" ").some((word) => agent.toLowerCase().includes(word));
      const row = system === "linux" ? rows.find(known) : rows[0];
      for (const it of rows) it.classList.add("mine");
      place.querySelector("ul").prepend(...rows);
      const file = row && ((arm && row.querySelector(".arm")) || row.querySelector("a"));
      if (!file) { label(summary.querySelector("span")); continue; }
      let go = place.querySelector(".go");
      if (!go) {
        go = document.createElement("a");
        go.className = "go";
        go.append(summary.querySelector(".down"), label(document.createElement("span")));
        summary.querySelector("span").className = "hidden";
        summary.querySelector("span").textContent = "Other systems";
        details.before(go);
      }
      go.href = file.href;
    }
  };
  if (name) {
    show(/aarch64|arm64/i.test(agent + platform));
    hints?.getHighEntropyValues?.(["architecture"]).then((it) => { if (it.architecture === "arm" && system !== "macos") show(true); }, () => {});
    const help = about.querySelector("a");
    help.href = help.href.replace(/#.*/, `#${system}`);
    about.querySelector("span").textContent = { macos: "Circuitry Studio, for macOS 13 or later.", windows: "Circuitry Studio, for Windows 10 or later.", linux: "Circuitry Studio, as .deb, .rpm and AppImage." }[system];
    if (system === "linux") help.textContent = "How to install it";
  }

  // The list closes when something is chosen, with Escape, and when one looks elsewhere.
  const lists = document.querySelectorAll('details[name="download"]');
  const close = (list) => { list.open = false; }, back = (list) => { close(list); list.querySelector("summary").focus(); };
  for (const list of lists) {
    list.addEventListener("toggle", () => { if (list.open) list.querySelector("ul").scrollIntoView({ block: "nearest" }); });
    list.addEventListener("click", (event) => { if (event.target.closest("ul a")) back(list); });
    list.addEventListener("focusout", (event) => { if (event.relatedTarget && !list.contains(event.relatedTarget)) close(list); });
  }
  document.addEventListener("pointerdown", (event) => { for (const list of lists) if (list.open && !list.contains(event.target)) close(list); });
  document.addEventListener("keydown", (event) => { if (event.key === "Escape") for (const list of lists) if (list.open) back(list); });
})();
