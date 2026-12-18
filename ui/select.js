// One dropdown style for every <select>, with optional option icons and a
// filter field: typing in the open menu narrows the list to matching options.
//
// Each <select> stays in the page as the source of truth (code keeps reading
// .value, replacing options and listening for "change"); it is hidden and a
// button + menu drawn next to it mirrors it. An option shows an icon when it
// has data-icon (and data-icon-dark for a dark-mode variant).
(() => {
  const dark = matchMedia("(prefers-color-scheme: dark)");
  const valueDesc = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value");
  const indexDesc = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "selectedIndex");
  let open = null; // the dropdown whose menu is showing
  let seq = 0; // for element ids

  // Every whitespace-separated word of the query must appear in the text.
  const matches = (text, query) => {
    const t = text.toLowerCase();
    return query.toLowerCase().split(/\s+/).filter(Boolean).every((w) => t.includes(w));
  };

  function iconFor(opt) {
    const src = (dark.matches && opt.dataset.iconDark) || opt.dataset.icon;
    if (!src) return null;
    const img = document.createElement("img");
    img.className = "dd-icon";
    img.src = src;
    img.alt = "";
    return img;
  }

  function enhance(sel) {
    if (sel.dataset.dd) return;
    sel.dataset.dd = "1";
    sel.classList.add("dd-native");
    sel.tabIndex = -1;

    const wrap = document.createElement("span");
    wrap.className = "dd";
    const button = document.createElement("button");
    button.type = "button";
    button.className = "dd-button";
    button.setAttribute("aria-haspopup", "listbox");
    const face = document.createElement("span");
    face.className = "dd-face";
    const chevron = document.createElement("span");
    chevron.className = "dd-chevron";
    chevron.setAttribute("aria-hidden", "true");
    button.append(face, chevron);
    const id = `dd-${++seq}`;
    const menu = document.createElement("div");
    menu.className = "dd-menu";
    menu.hidden = true;
    const filter = document.createElement("input");
    filter.type = "text";
    filter.className = "dd-filter";
    filter.placeholder = "Filter…";
    filter.autocomplete = "off";
    filter.spellcheck = false;
    filter.setAttribute("role", "combobox");
    filter.setAttribute("aria-autocomplete", "list");
    filter.setAttribute("aria-expanded", "true");
    filter.setAttribute("aria-controls", `${id}-list`);
    const list = document.createElement("div");
    list.className = "dd-list";
    list.id = `${id}-list`;
    list.setAttribute("role", "listbox");
    menu.append(filter, list);
    sel.after(wrap);
    wrap.append(sel, button, menu);

    // active: index into sel.options of the highlighted option.
    // shown: the option indexes the filter lets through, in order.
    const dd = { sel, button, menu, active: -1, shown: [] };
    const itemFor = (i) => list.querySelector(`[data-i="${i}"]`);

    const render = () => {
      const opt = sel.options[sel.selectedIndex];
      face.replaceChildren(...[opt && iconFor(opt), document.createTextNode(opt?.textContent ?? "")].filter(Boolean));
      button.disabled = sel.disabled;
      wrap.hidden = sel.hidden;
      button.title = sel.title || opt?.textContent || "";
      if (!menu.hidden) fill();
    };
    const fill = () => {
      const q = filter.value.trim();
      dd.shown = [...sel.options].flatMap((o, i) => (!q || matches(o.textContent, q) ? [i] : []));
      if (!dd.shown.includes(dd.active)) dd.active = dd.shown.find((i) => !sel.options[i].disabled) ?? -1;
      if (!dd.shown.length) {
        const none = document.createElement("div");
        none.className = "dd-empty";
        none.textContent = "No matches";
        list.replaceChildren(none);
      } else list.replaceChildren(
        ...dd.shown.map((i) => {
          const o = sel.options[i];
          const item = document.createElement("div");
          item.className = "dd-item";
          item.id = `${id}-${i}`;
          item.dataset.i = i;
          item.setAttribute("role", "option");
          item.setAttribute("aria-selected", String(i === sel.selectedIndex));
          if (o.disabled) item.setAttribute("aria-disabled", "true");
          if (i === dd.active) item.classList.add("active");
          item.append(...[iconFor(o), document.createTextNode(o.textContent)].filter(Boolean));
          item.onmousemove = () => setActive(i);
          item.onmousedown = (e) => e.preventDefault(); // keep focus on the button
          item.onclick = () => pick(i);
          return item;
        })
      );
      syncActive();
    };
    const syncActive = () => {
      list.querySelectorAll(".dd-item.active").forEach((n) => n.classList.remove("active"));
      const item = itemFor(dd.active);
      item?.classList.add("active");
      item?.scrollIntoView({ block: "nearest" });
      if (item) filter.setAttribute("aria-activedescendant", item.id);
      else filter.removeAttribute("aria-activedescendant");
    };
    const setActive = (i) => {
      if (i === dd.active) return;
      dd.active = i;
      syncActive();
    };
    const pick = (i) => {
      const o = sel.options[i];
      if (!o || o.disabled) return;
      close();
      if (i !== sel.selectedIndex) {
        indexDesc.set.call(sel, i);
        render();
        sel.dispatchEvent(new Event("input", { bubbles: true }));
        sel.dispatchEvent(new Event("change", { bubbles: true }));
      }
      button.focus();
    };
    const place = () => {
      const r = button.getBoundingClientRect();
      menu.style.minWidth = `${r.width}px`;
      menu.style.left = `${r.left}px`;
      const below = innerHeight - r.bottom - 8, above = r.top - 8;
      const flip = below < Math.min(menu.scrollHeight, 240) && above > below;
      menu.style.maxHeight = `${Math.max(120, flip ? above : below)}px`;
      menu.style.top = flip ? "" : `${r.bottom + 4}px`;
      menu.style.bottom = flip ? `${innerHeight - r.top + 4}px` : "";
      const overflow = menu.getBoundingClientRect().right - (innerWidth - 8);
      if (overflow > 0) menu.style.left = `${Math.max(8, r.left - overflow)}px`;
    };
    const show = (text = "") => {
      if (sel.disabled) return;
      close();
      open = dd;
      dd.active = sel.selectedIndex;
      filter.value = "";
      menu.style.width = "";
      menu.hidden = false;
      wrap.classList.add("open");
      button.setAttribute("aria-expanded", "true");
      fill();
      place();
      // Hold the width so the menu doesn't jump about as the list narrows.
      menu.style.width = `${menu.getBoundingClientRect().width}px`;
      syncActive();
      filter.focus();
      if (text) {
        filter.value = text;
        fill();
      }
    };
    // Next enabled option in sel.options order (for the closed button).
    const step = (from, dir) => {
      for (let i = from + dir; i >= 0 && i < sel.options.length; i += dir) if (!sel.options[i].disabled) return i;
      return from;
    };
    // Next enabled option among those the filter shows (for the open menu).
    const stepShown = (dir) => {
      const s = dd.shown;
      let k = s.indexOf(dd.active);
      if (k < 0) k = dir > 0 ? -1 : s.length;
      for (k += dir; k >= 0 && k < s.length; k += dir) if (!sel.options[s[k]].disabled) return s[k];
      return dd.active;
    };
    dd.close = () => {
      menu.hidden = true;
      wrap.classList.remove("open");
      button.setAttribute("aria-expanded", "false");
    };

    button.addEventListener("click", () => (menu.hidden ? show() : close()));
    button.addEventListener("keydown", (e) => {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        if (e.altKey) show();
        else pick(step(sel.selectedIndex, e.key === "ArrowDown" ? 1 : -1));
      } else if (e.key.length === 1 && e.key !== " " && !e.metaKey && !e.ctrlKey && !e.altKey) {
        // Typing on the closed dropdown opens it, filtered by what was typed.
        e.preventDefault();
        show(e.key);
      }
    });
    filter.addEventListener("input", fill);
    filter.addEventListener("keydown", (e) => {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        setActive(stepShown(e.key === "ArrowDown" ? 1 : -1));
      } else if (e.key === "Enter") {
        e.preventDefault();
        if (dd.shown.includes(dd.active)) pick(dd.active);
      } else if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation(); // don't also close an enclosing dialog
        close();
        button.focus();
      } else if (e.key === "Tab") {
        close();
        button.focus(); // and let Tab move on from the dropdown
      }
    });

    // Keep the face current when code changes the select.
    Object.defineProperty(sel, "value", {
      configurable: true,
      get() { return valueDesc.get.call(this); },
      set(v) { valueDesc.set.call(this, v); render(); },
    });
    Object.defineProperty(sel, "selectedIndex", {
      configurable: true,
      get() { return indexDesc.get.call(this); },
      set(v) { indexDesc.set.call(this, v); render(); },
    });
    new MutationObserver(render).observe(sel, {
      childList: true, subtree: true, characterData: true,
      attributes: true, attributeFilter: ["disabled", "hidden", "selected", "title", "data-icon", "data-icon-dark"],
    });
    sel.addEventListener("change", render);
    // A click on the enclosing <label> focuses the hidden select; hand it on.
    sel.addEventListener("focus", () => button.focus());
    dark.addEventListener("change", render);
    render();
  }

  function close() {
    open?.close();
    open = null;
  }

  document.addEventListener("mousedown", (e) => {
    if (open && !open.button.parentElement.contains(e.target)) close();
  });
  // The menu is position: fixed, so anything that moves the button closes it.
  addEventListener("resize", close);
  document.addEventListener("scroll", (e) => { if (open && !open.menu.contains(e.target)) close(); }, true);

  const scan = (root) => {
    if (root instanceof HTMLSelectElement) enhance(root);
    else root.querySelectorAll?.("select").forEach(enhance);
  };
  scan(document);
  new MutationObserver((records) => {
    for (const r of records) r.addedNodes.forEach(scan);
  }).observe(document.documentElement, { childList: true, subtree: true });
})();
