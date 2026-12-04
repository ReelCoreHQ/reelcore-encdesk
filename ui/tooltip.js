(() => {
  const tip = document.createElement("div");
  tip.className = "tooltip-pop";
  tip.setAttribute("role", "tooltip");
  document.body.appendChild(tip);

  let active = null;

  function place(el) {
    const text = el.getAttribute("data-tip");
    if (!text) return hide();
    tip.textContent = text;
    tip.classList.remove("below");
    tip.style.left = "0px";
    tip.style.top = "-9999px";
    tip.classList.add("show");

    const r = el.getBoundingClientRect();
    const tr = tip.getBoundingClientRect();
    const gap = 8;
    const vw = window.innerWidth;
    const cx = r.left + r.width / 2;

    let top = r.top - tr.height - gap;
    let below = false;
    if (top < 8) {
      top = r.bottom + gap;
      below = true;
    }
    const left = Math.max(8, Math.min(vw - tr.width - 8, cx - tr.width / 2));
    const arrowX = Math.max(10, Math.min(tr.width - 10, cx - left));

    tip.classList.toggle("below", below);
    tip.style.left = `${Math.round(left)}px`;
    tip.style.top = `${Math.round(top)}px`;
    tip.style.setProperty("--ax", `${Math.round(arrowX)}px`);
  }

  function show(el) {
    active = el;
    place(el);
  }

  function hide() {
    active = null;
    tip.classList.remove("show");
  }

  function targetOf(node) {
    return node && node.closest ? node.closest("[data-tip]") : null;
  }

  document.addEventListener("pointerover", e => {
    const el = targetOf(e.target);
    if (el && el !== active) show(el);
  });

  document.addEventListener("pointerout", e => {
    if (!active) return;
    const next = targetOf(e.relatedTarget);
    if (next !== active) hide();
  });

  document.addEventListener("focusin", e => {
    const el = targetOf(e.target);
    if (el) show(el);
  });

  document.addEventListener("focusout", e => {
    if (active && targetOf(e.target) === active) hide();
  });

  document.addEventListener("keydown", e => {
    if (e.key === "Escape" && active) hide();
  });

  window.addEventListener("scroll", hide, true);
  window.addEventListener("resize", () => { if (active) place(active); });
  window.refreshTooltip = el => { if (active && el === active) place(el); };
})();
