// Dashboard UI. Talks to the Rust backend via Tauri's global API
// (app.withGlobalTauri = true), so no bundler is required.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const dialog = window.__TAURI__.dialog;

// Over the OS sidebar material (window.rs), draw the sidebar and title bar clear.
invoke("window_vibrancy").then(
  (on) => on && document.documentElement.setAttribute("data-vibrancy", ""),
  () => {}
);

// The OS accent colour (appearance.rs) in place of the app's own blue. Read
// again on coming back to the app or a light/dark change, when the user may
// have changed it in System Settings.
function followAccent() {
  const root = document.documentElement;
  const apply = (a) => {
    if (a) {
      root.dataset.accent = "";
      root.style.setProperty("--os-accent", a.color);
      root.style.setProperty("--os-accent-text", a.text);
    } else {
      delete root.dataset.accent;
      root.style.removeProperty("--os-accent");
      root.style.removeProperty("--os-accent-text");
    }
  };
  const refresh = () => invoke("system_accent").then(apply, () => apply(null));
  refresh();
  addEventListener("focus", refresh);
  matchMedia("(prefers-color-scheme: dark)").addEventListener("change", refresh);
}
followAccent();

// The sidebar's width: drag its right edge (or focus it and use the arrow
// keys); double-click puts it back. Remembered on this machine.
function sidebarResizer() {
  const KEY = "scuttle.sidebarWidth", DEFAULT = 200, MIN = 160, MAX = 360;
  const root = document.documentElement, handle = document.getElementById("sidebar-resizer");
  const clamp = (w) => Math.round(Math.min(MAX, Math.max(MIN, w)));
  const set = (w, save = true) => {
    w = clamp(w);
    root.style.setProperty("--sidebar-width", `${w}px`);
    handle.setAttribute("aria-valuenow", String(w));
    if (save) try { localStorage.setItem(KEY, String(w)); } catch {}
    return w;
  };
  let width = DEFAULT;
  try { width = Number(localStorage.getItem(KEY)) || DEFAULT; } catch {}
  width = set(width, false);
  handle.setAttribute("aria-valuemin", String(MIN));
  handle.setAttribute("aria-valuemax", String(MAX));

  handle.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    handle.setPointerCapture(e.pointerId);
    const startX = e.clientX, start = width;
    handle.classList.add("dragging");
    document.body.classList.add("resizing");
    let cur = start;
    const move = (ev) => (cur = set(start + ev.clientX - startX, false));
    const up = () => {
      width = set(cur);
      handle.classList.remove("dragging");
      document.body.classList.remove("resizing");
      handle.removeEventListener("pointermove", move);
      handle.removeEventListener("pointerup", up);
      handle.removeEventListener("pointercancel", up);
    };
    handle.addEventListener("pointermove", move);
    handle.addEventListener("pointerup", up);
    handle.addEventListener("pointercancel", up);
  });
  handle.addEventListener("dblclick", () => (width = set(DEFAULT)));
  handle.addEventListener("keydown", (e) => {
    const step = e.shiftKey ? 40 : 10;
    if (e.key === "ArrowLeft") width = set(width - step);
    else if (e.key === "ArrowRight") width = set(width + step);
    else if (e.key === "Home") width = set(MIN);
    else if (e.key === "End") width = set(MAX);
    else return;
    e.preventDefault();
  });
}
sidebarResizer();

const $ = (sel) => document.querySelector(sel);
const el = (tag, props = {}, ...children) => {
  const n = Object.assign(document.createElement(tag), props);
  for (const c of children) n.append(c instanceof Node ? c : document.createTextNode(c ?? ""));
  return n;
};

let status = null;
let providers = [];
let images = [];
const selectedImages = new Set();
let taskSeq = 0;
const newTask = (kind) => `${kind}-${Date.now()}-${++taskSeq}`;

// ------------------------------------------------------------------ helpers

function toast(msg, isError = false) {
  const t = $("#toast");
  // An open modal sits in the top layer; show the toast inside it.
  const host = document.querySelector("dialog[open]") ?? document.body;
  if (t.parentElement !== host) host.append(t);
  t.textContent = msg;
  t.className = "toast show" + (isError ? " error" : "");
  clearTimeout(toast.timer);
  toast.timer = setTimeout(() => (t.className = "toast"), isError ? 6000 : 3000);
}

function bytes(n) {
  if (n == null) return "—";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let i = 0;
  while (n >= 1024 && i < units.length - 1) { n /= 1024; i++; }
  return `${n % 1 === 0 ? n : n.toFixed(1)} ${units[i]}`;
}

async function call(cmd, args, { quiet = false } = {}) {
  try {
    return await invoke(cmd, args);
  } catch (e) {
    if (!quiet) toast(String(e), true);
    throw e;
  }
}

async function confirmAction(message, title = "Confirm", okLabel) {
  if (dialog?.ask) {
    return dialog.ask(message, { title, kind: "warning", ...(okLabel ? { okLabel, cancelLabel: "Cancel" } : {}) });
  }
  return window.confirm(message);
}

const engineUp = () => !!status?.engineVersion;

function logActivity(line) {
  const log = $("#activity-log");
  const stick = log.scrollTop + log.clientHeight >= log.scrollHeight - 4;
  log.append(line + "\n");
  // Keep the activity buffer bounded.
  if (log.textContent.length > 200_000) log.textContent = log.textContent.slice(-150_000);
  if (stick) log.scrollTop = log.scrollHeight;
  const n = (logActivity.count = (logActivity.count || 0) + 1);
  $("#activity-count").textContent = `(${n})`;
}

// --------------------------------------------------------------- navigation

document.querySelectorAll(".nav").forEach((b) =>
  b.addEventListener("click", () => showView(b.dataset.view))
);

$("#status-pill").addEventListener("click", () => showView("runtime"));

function showView(name) {
  document.querySelectorAll(".nav").forEach((b) => b.classList.toggle("active", b.dataset.view === name));
  document.querySelectorAll(".view").forEach((v) => v.classList.toggle("active", v.id === `view-${name}`));
  if (name === "images") loadImages();
  if (name === "volumes") loadVolumes();
  if (name === "containers") {
    loadContainers();
    renderPresets();
    if ($("#containers-networks").classList.contains("active")) loadNetworks();
  }
  if (name === "runtime") { loadProfiles(); loadKube(); }
  if (name === "history") loadHistory();
  if (name === "compose") loadStacks();
  resourcesShown(name === "resources");
}

// Sub-tabs inside a view (Images: Local/Build, Containers: Containers/Run).
document.querySelectorAll(".tabs").forEach((group) =>
  group.querySelectorAll(".tab").forEach((t) => (t.onclick = () => showTab(t.dataset.tab)))
);
function showTab(id) {
  const target = document.getElementById(id);
  // Tabs live in a view or in a modal dialog.
  const view = target.closest(".view, dialog");
  if (view.classList.contains("view")) showView(view.id.replace("view-", ""));
  view.querySelectorAll(".tab").forEach((t) => t.classList.toggle("active", t.dataset.tab === id));
  view.querySelectorAll(".subview").forEach((v) => v.classList.toggle("active", v === target));
  if (id === "containers-run") updatePreview();
  if (id === "images-registries") loadRegistries();
  if (id === "images-builds") loadBuilds();
  if (id === "images-build") refreshBuilderChoices();
  if (id === "containers-networks") loadNetworks();
}

// ------------------------------------------------------------------ status

// Each provider's mark, with a dark-mode variant where the light one would
// vanish against a dark background.
const PROVIDER_ICONS = {
  colima: ["providers/colima.png", "providers/colima-dark.png"],
  "docker-context": ["providers/docker.svg"],
  podman: ["providers/podman.svg", "providers/podman-dark.svg"],
};
function providerIcon(id) {
  const [light, dark = light] = PROVIDER_ICONS[id] ?? [];
  if (!light) return [];
  return [el("img", { className: "light", src: light, alt: "" }), el("img", { className: "dark", src: dark, alt: "" })];
}
// Give a dropdown option its provider's icon (see select.js).
function withIcon(option, id) {
  const [light, dark] = PROVIDER_ICONS[id] ?? [];
  if (light) option.dataset.icon = light;
  if (dark) option.dataset.iconDark = dark;
  return option;
}

function renderStatus(s) {
  status = s;
  const dot = $("#status-dot");
  dot.className = "dot " + (s.busy ? "busy" : s.vmState);
  const state = s.busy ? `${s.busy}…` : s.vmState[0].toUpperCase() + s.vmState.slice(1);
  // Just the provider's mark and a state dot; the words are in the tooltip.
  $("#status-icon").replaceChildren(...providerIcon(s.providerId));
  const label = `${s.providerName} · ${s.profile} · ${state}`;
  $("#status-pill").title = `${label} (open Runtime)`;
  $("#status-pill").setAttribute("aria-label", label);

  const grid = $("#status-grid");
  grid.replaceChildren(
    ...[
      ["Provider", s.providerName],
      ["Profile", s.profile],
      ["State", state],
      ["Engine", s.engineVersion ? `Docker API ${s.engineVersion}` : "Not reachable"],
      ...(s.engineError && s.vmState !== "stopped" ? [["Last error", s.engineError]] : []),
    ].map(([k, v]) => el("div", {}, el("span", {}, k), el("span", {}, v)))
  );

  const running = s.vmState === "running";
  $("#vm-start").disabled = !s.managesVm || !!s.busy || running;
  $("#vm-stop").disabled = !s.managesVm || !!s.busy || !running;
  $("#vm-restart").disabled = !s.managesVm || !!s.busy || !running;
  $("#vm-delete-data").hidden = s.providerId !== "colima";
  $("#vm-delete-data").disabled = !!s.busy;
  for (const id of ["#prune-dangling", "#prune-unused", "#prune-cache", "#build-submit", "#pull-submit", "#run-submit"]) {
    $(id).disabled = !engineUp() || !!s.busy;
  }
}

async function vmAction(action) {
  try {
    await call("vm_action", { action, taskId: newTask("vm") });
    toast(`${action[0].toUpperCase() + action.slice(1)} complete`);
  } finally {
    loadProfiles();
  }
}
$("#vm-start").onclick = () => vmAction("start");
$("#vm-stop").onclick = () => vmAction("stop");
$("#vm-restart").onclick = () => vmAction("restart");

// colima delete --data for the selected profile.
$("#vm-delete-data").onclick = async () => {
  const profile = status?.profile;
  if (!profile || status?.providerId !== "colima") return;
  const ok = await confirmAction(
    `Delete ALL data for the Colima profile “${profile}”?\n\n` +
      "This runs “colima delete --data”: the VM is stopped and removed, along with every image, " +
      "container and volume in it. Images will need to be pulled or rebuilt again.\n\n" +
      "This can't be undone.",
    "Delete Colima data",
    "Delete Data"
  );
  if (!ok) return;
  $("#activity").open = true;
  try {
    await call("colima_delete", { profile, deleteData: true, taskId: newTask("colima") });
    toast(`Deleted ${profile} and all its data`);
  } finally {
    loadProfiles();
  }
};

// ---------------------------------------------------------- provider/profile

async function loadProviders() {
  providers = await call("list_providers");
  const sel = await call("get_selection");
  const ps = $("#provider-select");
  ps.replaceChildren(
    ...providers.map((p) =>
      withIcon(
        el("option", { value: p.id, disabled: !p.installed, selected: p.id === sel.provider },
          p.installed ? p.name : `${p.name} (not installed)`),
        p.id
      )
    )
  );
  await loadProfiles(sel);
}

async function loadProfiles(sel) {
  sel ??= await call("get_selection", undefined, { quiet: true });
  const providerId = $("#provider-select").value || sel.provider;
  const provider = providers.find((p) => p.id === providerId);
  const colima = providerId === "colima";
  $("#configure-colima").hidden = !colima;
  $("#provider-hint").textContent = provider?.managesVm
    ? ""
    : "This provider's engine lifecycle is managed by its own app (Docker Desktop, OrbStack, Rancher Desktop…). Images, builds and containers still work here.";
  let profiles = [];
  try {
    profiles = await call("list_profiles", { provider: providerId }, { quiet: true });
  } catch (e) {
    $("#profiles-body").replaceChildren(el("tr", {}, el("td", { colSpan: 8, className: "empty" }, String(e))));
  }
  const current = providerId === sel.provider ? sel.profile : profiles.find((p) => p.isDefault)?.name;
  $("#profile-select").replaceChildren(
    ...profiles.map((p) => el("option", { value: p.name, selected: p.name === current }, p.name))
  );
  if (profiles.length) {
    $("#profiles-body").replaceChildren(
      ...profiles.map((p) =>
        el("tr", {},
          el("td", {}, p.name + (p.isDefault ? " (default)" : "")),
          el("td", {}, el("span", { className: `badge ${p.state}` }, p.state)),
          el("td", {}, p.arch ?? "—"),
          el("td", {}, p.cpus ?? "—"),
          el("td", {}, bytes(p.memory)),
          el("td", {}, bytes(p.disk)),
          el("td", { className: "mono" }, [p.runtime, p.detail].filter(Boolean).join(" · ") || "—"),
          el("td", { className: "actions" }, ...(colima ? [configureButton(p.name)] : [])))
      )
    );
  } else if (!$("#profiles-body").querySelector(".empty")) {
    $("#profiles-body").replaceChildren(el("tr", {}, el("td", { colSpan: 8, className: "empty" }, "No profiles found")));
  }
}

function configureButton(profile) {
  const b = el("button", { className: "small secondary" }, "Configure");
  b.onclick = () => window.openColimaDialog(profile);
  return b;
}

$("#configure-colima").onclick = () => window.openColimaDialog($("#profile-select").value || null);

async function applySelection() {
  const provider = $("#provider-select").value;
  const profile = $("#profile-select").value;
  if (!provider || !profile) return;
  renderStatus(await call("set_selection", { selection: { provider, profile } }));
}

$("#provider-select").onchange = async () => {
  await loadProfiles({ provider: "", profile: "" });
  await applySelection();
};
$("#profile-select").onchange = applySelection;
$("#refresh-profiles").onclick = async () => {
  await loadProfiles();
  renderStatus(await call("get_status"));
};

// ------------------------------------------------------------------ images

async function loadImages() {
  if (!engineUp()) {
    $("#images-body").replaceChildren(el("tr", {}, el("td", { colSpan: 8, className: "empty" }, "Engine not running")));
    $("#disk-usage").replaceChildren();
    return;
  }
  const [imgs, usage] = await Promise.all([
    call("list_images", undefined, { quiet: true }).catch((e) => (toast(String(e), true), [])),
    call("disk_usage", undefined, { quiet: true }).catch(() => []),
  ]);
  images = imgs;
  $("#image-names").replaceChildren(
    ...images.filter((i) => i.repository !== "<none>").map((i) => el("option", { value: imageRef(i) }))
  );
  for (const id of [...selectedImages]) if (!images.some((i) => i.id === id)) selectedImages.delete(id);
  renderImages();
  $("#disk-usage").replaceChildren(
    ...usage.map((u) =>
      el("div", {}, el("small", {}, u.kind), el("b", {}, u.size), el("small", {}, `${u.totalCount} total · ${u.reclaimable} reclaimable`))
    )
  );
}

function renderImages() {
  const q = $("#images-filter").value.trim().toLowerCase();
  const rows = images.filter((i) => !q || `${i.repository}:${i.tag} ${i.id}`.toLowerCase().includes(q));
  $("#images-body").replaceChildren(
    ...(rows.length
      ? rows.map((i) => {
          const cb = el("input", { type: "checkbox", checked: selectedImages.has(i.id) });
          const tr = el("tr", { className: selectedImages.has(i.id) ? "selected" : "" },
            el("td", {}, cb),
            el("td", {}, imageLink(i)),
            el("td", {}, i.tag),
            el("td", { className: "mono" }, i.id.replace(/^sha256:/, "").slice(0, 12)),
            el("td", {}, i.size),
            el("td", {}, i.createdSince),
            el("td", {}, i.containers && i.containers !== "0" && i.containers !== "N/A" ? i.containers : ""),
            el("td", { className: "actions" }, ...imageActions(i)));
          cb.onchange = () => {
            cb.checked ? selectedImages.add(i.id) : selectedImages.delete(i.id);
            tr.classList.toggle("selected", cb.checked);
            updateImageButtons();
          };
          return tr;
        })
      : [el("tr", {}, el("td", { colSpan: 8, className: "empty" }, images.length ? "No matches" : "No images"))])
  );
  updateImageButtons();
}

const imageRef = (i) => (i.repository === "<none>" ? i.id : i.tag === "<none>" ? i.repository : `${i.repository}:${i.tag}`);

function imageActions(i) {
  const ref = imageRef(i);
  const shell = el("button", { className: "small", title: `Throwaway container with a shell as ${userLabel()}` }, "Shell");
  shell.onclick = () => imageShell(ref);
  const run = el("button", { className: "small secondary" }, "Run…");
  run.onclick = () => {
    fillRunForm({ image: ref, interactive: true, remove: true });
    showTab("containers-run");
  };
  const named = i.repository !== "<none>" && i.tag !== "<none>";
  const pull = el("button", { className: "small secondary", disabled: !named, title: named ? `Pull ${ref} again for the latest` : "Untagged image" }, "Pull");
  pull.onclick = async () => { pull.disabled = true; await pullImage(ref); pull.disabled = false; };
  const push = el("button", { className: "small secondary", title: "Tag this image or push it to a registry" }, "Push…");
  push.onclick = () => openPush(i);
  const del = el("button", { className: "small danger", title: `docker image rm ${ref}` }, "Delete");
  del.onclick = async () => { del.disabled = true; await deleteImage(i); del.disabled = false; };
  return [shell, run, pull, push, del];
}

/**
 * Delete one image row. Tagged rows are removed by `repo:tag`, so an image
 * with other tags keeps them; untagged rows by ID. If a stopped container
 * still uses it, offer to force the removal.
 */
async function deleteImage(i) {
  const ref = imageRef(i);
  const tagged = i.repository !== "<none>" && i.tag !== "<none>";
  const target = tagged ? ref : i.id;
  const label = tagged ? ref : `untagged image ${i.id.replace(/^sha256:/, "").slice(0, 12)}`;
  if (!(await confirmAction(`Delete ${label} (${i.size})?`, "Delete image", "Delete"))) return;
  const remove = async (force) => {
    const out = await invoke("remove_images", { ids: [target], force });
    out.split("\n").filter(Boolean).forEach(logActivity);
    selectedImages.delete(i.id);
    toast(`Deleted ${label}`);
  };
  try {
    await remove(false);
  } catch (e) {
    const msg = String(e);
    if (/cannot be forced|running container/i.test(msg)) {
      // A running container blocks it even with --force.
      toast(`${label} is used by a running container; stop or remove the container first.`, true);
    } else if (!/conflict|being used|is using its referenced image|must force/i.test(msg)) {
      toast(msg, true);
    } else if (await confirmAction(
      `${label} is used by a stopped container:\n\n${msg}\n\nForce the delete? The tag is removed; the container keeps working, and the image's space is freed once the container is removed.`,
      "Image in use", "Force Delete")) {
      try {
        await remove(true);
      } catch (e2) {
        toast(String(e2), true);
      }
    }
  } finally {
    loadImages();
  }
}

async function imageShell(ref) {
  await call("image_shell", { image: ref });
  toast(`Opening shell in ${ref} as ${userLabel()}`);
}

function updateImageButtons() {
  $("#images-remove").disabled = selectedImages.size === 0;
  $("#images-remove").textContent = selectedImages.size ? `Remove selected (${selectedImages.size})` : "Remove selected";
  $("#images-save").disabled = selectedImages.size === 0;
}

$("#images-filter").oninput = renderImages;
$("#images-refresh").onclick = loadImages;
$("#images-all").onchange = (e) => {
  const q = $("#images-filter").value.trim().toLowerCase();
  for (const i of images) {
    if (q && !`${i.repository}:${i.tag} ${i.id}`.toLowerCase().includes(q)) continue;
    e.target.checked ? selectedImages.add(i.id) : selectedImages.delete(i.id);
  }
  renderImages();
};

$("#images-remove").onclick = async () => {
  const ids = [...selectedImages];
  const force = $("#force-remove").checked;
  if (!(await confirmAction(`Remove ${ids.length} image(s)${force ? " (forced)" : ""}?`))) return;
  try {
    const out = await call("remove_images", { ids, force });
    out.split("\n").filter(Boolean).forEach(logActivity);
    selectedImages.clear();
    toast(`Removed ${ids.length} image(s)`);
  } finally {
    loadImages();
  }
};

async function prune(cmd, args, label) {
  try {
    await call(cmd, { ...args, taskId: newTask("prune") });
    toast(`${label} complete`);
  } finally {
    loadImages();
  }
}
$("#prune-dangling").onclick = () => prune("prune_images", { all: false }, "Remove dangling images");
$("#prune-unused").onclick = async () => {
  if (!(await confirmAction("Remove ALL images not used by any container? They will need to be pulled or rebuilt again.", "Remove unused images"))) return;
  prune("prune_images", { all: true }, "Remove unused images");
};
$("#prune-cache").onclick = () => prune("prune_build_cache", {}, "Prune build cache");

// --------------------------------------------------------------- tag/push

const pushDialog = $("#push-dialog");
let pushTask = null;

function openPush(i) {
  const tagged = i.repository !== "<none>" && i.tag !== "<none>";
  const source = tagged ? imageRef(i) : i.id;
  $("#push-source").value = source;
  $("#push-target").value = tagged ? source : "";
  $("#push-log").textContent = "";
  pushDialog.showModal();
  updateAws("push", $("#push-target").value.trim());
  $("#push-target").focus();
  $("#push-target").select();
}

/**
 * Tag the image as the target name, unless it already has it. Returns the
 * name, or null when there is none or tagging failed (already shown).
 */
async function tagForPush() {
  const source = $("#push-source").value;
  const target = $("#push-target").value.trim();
  if (!target) { $("#push-target").focus(); return null; }
  if (target !== source) {
    try {
      await call("tag_image", { source, target });
    } catch {
      return null;
    }
    $("#push-log").append(`Tagged ${source} as ${target}\n`);
    logActivity(`Tagged ${source} as ${target}`);
  }
  return target;
}

function pushBusy(busy) {
  for (const id of ["#push-submit", "#push-tag", "#push-target"]) $(id).disabled = busy;
  $("#push-submit").textContent = busy ? "Pushing…" : "Push";
}

$("#push-close").onclick = () => pushDialog.close();
pushDialog.addEventListener("close", loadImages);
$("#push-target").addEventListener("input", (e) => debounceAws("push", e.target.value.trim()));
$("#push-tag").onclick = async () => {
  const target = await tagForPush();
  if (target) toast(target === $("#push-source").value ? "The image already has that name" : `Tagged as ${target}`);
};
$("#push-form").onsubmit = async (e) => {
  e.preventDefault();
  pushBusy(true);
  try {
    const image = await tagForPush();
    if (!image) return;
    if (!/[/]/.test(image)) {
      // docker would push to docker.io/library/…, which few people mean.
      const ok = await confirmAction(`${image} has no registry or namespace, so docker pushes it to Docker Hub (docker.io/library/${image.split(":")[0]}). Push anyway?`, "Push to Docker Hub", "Push");
      if (!ok) return;
    }
    pushTask = newTask("push");
    const profile = awsProfile("push");
    await withAwsSignIn(() => invoke("push_image", { image, awsProfile: profile, taskId: pushTask }));
    toast(`Pushed ${image}`);
  } catch (err) {
    toast(String(err), true);
  } finally {
    pushBusy(false);
  }
};

// -------------------------------------------------------------- registries

async function loadRegistries() {
  let list = [];
  try {
    list = await call("registry_list", undefined, { quiet: true });
  } catch (e) {
    toast(String(e), true);
  }
  $("#registry-names").replaceChildren(...list.filter((r) => !r.managed).map((r) => el("option", { value: r.label === "Docker Hub" ? "" : r.server })));
  $("#registries-body").replaceChildren(
    ...(list.length
      ? list.map((r) => {
          const actions = [];
          if (!r.managed) {
            const out = el("button", { className: "small danger", title: `docker logout ${r.server}` }, "Sign out");
            out.onclick = async () => {
              if (!(await confirmAction(`Sign out of ${r.label}? Docker removes the stored credentials.`, "Sign out", "Sign out"))) return;
              out.disabled = true;
              try {
                const msg = await call("registry_logout", { server: r.server });
                logActivity(msg || `Signed out of ${r.label}`);
                toast(`Signed out of ${r.label}`);
              } finally {
                loadRegistries();
              }
            };
            const again = el("button", { className: "small secondary", title: "Fill the sign-in form for this registry" }, "Sign in again");
            again.onclick = () => {
              $("#login-server").value = r.label === "Docker Hub" ? "" : r.server;
              $("#login-username").value = r.username ?? "";
              $("#login-password").value = "";
              $("#login-password").focus();
            };
            actions.push(again, out);
          }
          const creds = r.managed
            ? `${r.helper} helper (signs in on its own)`
            : r.helper ? `${r.helper} store` : "config.json (plain text)";
          return el("tr", {},
            el("td", { className: "mono", title: r.server }, r.label),
            el("td", {}, r.username ?? ""),
            el("td", {}, creds),
            el("td", { className: "actions" }, ...actions));
        })
      : [el("tr", {}, el("td", { colSpan: 4, className: "empty" }, "No registries in ~/.docker/config.json yet"))])
  );
}

$("#registries-refresh").onclick = loadRegistries;
$("#login-form").onsubmit = async (e) => {
  e.preventDefault();
  const server = $("#login-server").value.trim();
  const username = $("#login-username").value.trim();
  const password = $("#login-password").value;
  if (!username || !password) return toast("Enter a username and a password or token", true);
  $("#login-submit").disabled = true;
  try {
    const msg = await call("registry_login", { server, username, password });
    $("#login-password").value = "";
    logActivity(`docker login ${server || "(Docker Hub)"}: ${msg || "ok"}`);
    toast(`Signed in to ${server || "Docker Hub"}`);
    loadRegistries();
  } finally {
    $("#login-submit").disabled = false;
  }
};

// ------------------------------------------------------------------- build

let buildTask = null;

$("#pick-context").onclick = async () => {
  const dir = await dialog.open({ directory: true, title: "Choose build context" });
  if (dir) $("#build-context").value = dir;
};
$("#pick-dockerfile").onclick = async () => {
  const file = await dialog.open({ title: "Choose Dockerfile", defaultPath: $("#build-context").value || undefined });
  if (file) {
    $("#build-dockerfile").value = file;
    if (!$("#build-context").value) $("#build-context").value = file.replace(/[\\/][^\\/]*$/, "");
  }
};

$("#build-form").onsubmit = async (e) => {
  e.preventDefault();
  const context = $("#build-context").value.trim();
  let dockerfile = $("#build-dockerfile").value.trim();
  // Docker resolves -f against the CWD, so anchor relative paths to the context.
  if (dockerfile && !/^([\\/]|[A-Za-z]:)/.test(dockerfile)) dockerfile = `${context}/${dockerfile}`;
  const request = {
    context,
    dockerfile: dockerfile || null,
    tags: $("#build-tags").value.split(",").map((s) => s.trim()).filter(Boolean),
    platform: $("#build-platform").value.trim() || null,
    target: $("#build-target").value.trim() || null,
    buildArgs: $("#build-args").value.split("\n").map((s) => s.trim()).filter(Boolean),
    noCache: $("#build-nocache").checked,
    pull: $("#build-pull").checked,
    builder: $("#build-builder").value || null,
    push: $("#build-push").checked,
  };
  $("#build-log").textContent = "";
  buildTask = newTask("build");
  $("#build-submit").disabled = true;
  $("#build-submit").textContent = "Building…";
  try {
    await call("build_image", { request, taskId: buildTask });
    toast("Build succeeded");
  } finally {
    $("#build-submit").textContent = "Build";
    $("#build-submit").disabled = !engineUp();
  }
};

// -------------------------------------------------------------------- pull

/**
 * Pull `image` without running it. `profile` is the AWS profile for
 * ecr-login registries (null = the one last used for the registry).
 */
async function pullImage(image, profile = null) {
  if (!image) return false;
  $("#activity").open = true;
  toast(`Pulling ${image}…`);
  try {
    await withAwsSignIn(() => invoke("pull_image", { image, awsProfile: profile, taskId: newTask("pull") }));
    toast(`Pulled ${image}`);
    loadImages();
    return true;
  } catch (e) {
    toast(String(e), true);
    return false;
  }
}

$("#pull-form").onsubmit = async (e) => {
  e.preventDefault();
  $("#pull-submit").disabled = true;
  try {
    await pullImage($("#pull-image").value.trim(), awsProfile("pull"));
  } finally {
    $("#pull-submit").disabled = !engineUp();
  }
};

// ------------------------------------------------------ shell preferences

// Defaults for new shell windows (changed from a shell window or the tray).
let prefs = { terminal: "auto", shellUser: "", customUser: "", shell: "auto" };
let presets = [];

function userLabel() {
  return { "": "image default user", root: "root", host: "your user" }[prefs.shellUser] ?? (prefs.customUser || "custom user");
}

async function loadSettings() {
  const s = await call("get_settings");
  prefs = s.preferences;
  presets = s.presets;
  renderPresets();
}

// ------------------------------------------------------------- AWS / ECR

/**
 * Show an AWS profile picker under `prefix` (pull / run) while `image` is an
 * ECR image. Returns once the picker reflects the image.
 */
async function updateAws(prefix, image, preferred) {
  const row = $(`#${prefix}-aws`);
  const info = image ? await call("ecr_info", { image }, { quiet: true }).catch(() => null) : null;
  row.hidden = !info;
  if (!info) return;
  const sel = $(`#${prefix}-aws-profile`);
  const want = preferred ?? (row.dataset.registry === info.registry.host ? sel.value : null) ?? info.profile;
  row.dataset.registry = info.registry.host;
  const names = [...info.profiles];
  if (want && !names.includes(want)) names.unshift(want);
  sel.replaceChildren(...(names.length ? names : [""]).map((p) => el("option", { value: p }, p || "(no profiles in ~/.aws)")));
  sel.value = want ?? info.profile ?? names[0] ?? "";
  const r = info.registry;
  $(`#${prefix}-aws-hint`).textContent = r.account
    ? `docker-credential-ecr-login · account ${r.account} · ${r.region}`
    : `docker-credential-ecr-login · ${r.host}`;
}

const SIGN_IN = /AWS sign-in required for profile `([^`]+)`/;

/**
 * Run `action`; if it fails because an AWS profile's SSO session expired,
 * offer to sign in and try once more.
 */
async function withAwsSignIn(action) {
  try {
    return await action();
  } catch (e) {
    const m = String(e).match(SIGN_IN);
    if (!m) throw e;
    if (!(await confirmAction(`${e}\n\nSign in with “aws sso login --profile ${m[1]}” now? Your browser will open.`, "AWS sign-in"))) throw e;
    $("#activity").open = true;
    await call("aws_sso_login", { profile: m[1], taskId: newTask("sso") });
    return await action();
  }
}

function awsProfile(prefix) {
  return $(`#${prefix}-aws`).hidden ? null : $(`#${prefix}-aws-profile`).value || null;
}

for (const prefix of ["pull", "run", "push"]) {
  $(`#${prefix}-aws-sso`).onclick = async () => {
    const profile = awsProfile(prefix);
    if (!profile) return;
    $("#activity").open = true;
    await call("aws_sso_login", { profile, taskId: newTask("sso") });
    toast(`Signed in to AWS profile ${profile}`);
  };
}

let awsTimer = {};
function debounceAws(prefix, image) {
  clearTimeout(awsTimer[prefix]);
  awsTimer[prefix] = setTimeout(() => updateAws(prefix, image), 200);
}
$("#pull-image").addEventListener("input", (e) => debounceAws("pull", e.target.value.trim()));
$("#run-image").addEventListener("input", (e) => debounceAws("run", e.target.value.trim()));

// -------------------------------------------------------------- containers

async function loadContainers() {
  const body = $("#containers-body");
  const empty = (msg) => body.replaceChildren(el("tr", {}, el("td", { colSpan: 6, className: "empty" }, msg)));
  if (!engineUp()) return empty("Engine not running");
  let list = [];
  try {
    list = await call("list_containers", undefined, { quiet: true });
  } catch (e) {
    return empty(String(e));
  }
  const q = $("#containers-filter").value.trim().toLowerCase();
  const runningOnly = $("#containers-running").checked;
  list = list.filter((c) => (!runningOnly || c.state === "running") && (!q || `${c.names} ${c.image}`.toLowerCase().includes(q)));
  if (!list.length) return empty(runningOnly ? "No running containers" : "No containers");
  body.replaceChildren(
    ...list.map((c) => {
      const running = c.state === "running";
      const btn = (label, action, cls = "secondary") => {
        const b = el("button", { className: `small ${cls}` }, label);
        b.onclick = async () => {
          if (action === "remove" && !(await confirmAction(`Remove container ${c.names}?`))) return;
          b.disabled = true;
          try {
            await call("container_action", { id: c.id, action });
          } finally {
            loadContainers();
          }
        };
        return b;
      };
      const shell = el("button", { className: "small", title: `docker exec as ${userLabel()}` }, "Shell");
      shell.onclick = async () => {
        await call("open_shell", { container: c.names || c.id });
        toast(`Opening shell in ${c.names} as ${userLabel()}`);
      };
      const stats = el("button", { className: "small ghost", title: "CPU, memory, network and disk graphs" }, "Stats");
      stats.onclick = () => resGo({ kind: "container", id: c.id });
      const files = el("button", { className: "small ghost", title: "Browse, download and upload files" }, "Files");
      files.onclick = () => openFiles(c);
      const logs = el("button", { className: "small ghost", title: "docker logs --follow, in a terminal window" }, "Logs");
      logs.onclick = () => call("container_logs", { id: c.id, name: c.names });
      return el("tr", {},
        el("td", {}, c.names),
        el("td", { className: "mono" }, c.image),
        el("td", {}, el("span", { className: `badge ${c.state}` }, c.state)),
        el("td", {}, c.status),
        el("td", { className: "mono" }, c.ports),
        el("td", { className: "actions" },
          ...(running ? [shell, stats, logs, files, btn("Stop", "stop"), btn("Restart", "restart")] : [logs, files, btn("Start", "start")]),
          btn("Remove", "remove", "danger")));
    })
  );
}
$("#containers-refresh").onclick = loadContainers;
$("#containers-filter").oninput = loadContainers;
$("#containers-running").onchange = loadContainers;

// --------------------------------------------------------------------- run

/** Split a string into shell words (handles '…', "…" and backslash escapes). */
function shellWords(str) {
  const out = [];
  let cur = "", quote = null, has = false;
  for (let i = 0; i < str.length; i++) {
    const ch = str[i];
    if (quote) {
      if (ch === quote) quote = null;
      else if (ch === "\\" && quote === '"' && i + 1 < str.length) cur += str[++i];
      else cur += ch;
    } else if (ch === "'" || ch === '"') { quote = ch; has = true; }
    else if (ch === "\\" && i + 1 < str.length) {
      const next = str[++i];
      if (next !== "\n") { cur += next; has = true; }
    } else if (/\s/.test(ch)) { if (has || cur) out.push(cur); cur = ""; has = false; }
    else { cur += ch; has = true; }
  }
  if (has || cur) out.push(cur);
  return out;
}

const quoteWord = (w) => (/^[A-Za-z0-9_\-./:=@%+,]+$/.test(w) ? w : `'${w.replace(/'/g, `'\\''`)}'`);

// docker run flags that take no value; anything else unknown is assumed to take one.
const BOOL_FLAGS = new Set(["-i", "-t", "-d", "-P", "--interactive", "--tty", "--detach", "--rm", "--privileged",
  "--init", "--read-only", "--publish-all", "--no-healthcheck", "--oom-kill-disable", "--sig-proxy", "-q", "--quiet"]);

/** Parse `docker [container] run …` into a run request. */
function parseDockerRun(text) {
  let w = shellWords(text.replace(/\\\n/g, " "));
  let awsProfile = null;
  while (/^[A-Za-z_][A-Za-z0-9_]*=/.test(w[0] ?? "")) {
    const [k, ...v] = w.shift().split("=");
    if (k === "AWS_PROFILE") awsProfile = v.join("=");
  }
  if (w[0] === "docker" || w[0]?.endsWith("/docker")) w = w.slice(1);
  if (w[0] === "container") w = w.slice(1);
  if (w[0] === "run") w = w.slice(1);
  const req = { image: "", name: null, user: "", entrypoint: null, command: [], ports: [], env: [], volumes: [],
    workdir: null, platform: null, network: null, interactive: false, remove: false, extraArgs: [], awsProfile: null };
  let detached = false, tty = false;
  for (let i = 0; i < w.length; i++) {
    let a = w[i];
    if (!a.startsWith("-") || a === "-") { req.image = a; req.command = w.slice(i + 1); break; }
    let val = null;
    const eq = a.startsWith("--") ? a.indexOf("=") : -1;
    if (eq > 0) { val = a.slice(eq + 1); a = a.slice(0, eq); }
    // Combined short flags such as -it / -itd
    if (/^-[a-zA-Z]{2,}$/.test(a) && [...a.slice(1)].every((c) => "itdP".includes(c))) {
      for (const c of a.slice(1)) { if (c === "i" || c === "t") tty = true; if (c === "d") detached = true; }
      continue;
    }
    const take = () => val ?? w[++i];
    switch (a) {
      case "-i": case "--interactive": case "-t": case "--tty": tty = true; break;
      case "-d": case "--detach": detached = true; break;
      case "--rm": req.remove = true; break;
      case "-u": case "--user": req.user = take(); break;
      case "--entrypoint": req.entrypoint = take(); break;
      case "--name": req.name = take(); break;
      case "-p": case "--publish": req.ports.push(take()); break;
      case "-e": case "--env": req.env.push(take()); break;
      case "-v": case "--volume": req.volumes.push(take()); break;
      case "-w": case "--workdir": req.workdir = take(); break;
      case "--platform": req.platform = take(); break;
      case "--network": case "--net": req.network = take(); break;
      default:
        if (val !== null) req.extraArgs.push(`${a}=${val}`);
        else if (BOOL_FLAGS.has(a)) req.extraArgs.push(a);
        else req.extraArgs.push(a, w[++i]);
    }
  }
  req.interactive = tty || !detached;
  req.awsProfile = awsProfile;
  return req;
}

// ---- Run form: list rows (ports, variables, folders)

const KV = {
  port: {
    list: "#run-ports-list", title: "Ports",
    left: { placeholder: "8080", title: "Port on your Mac (or IP:port); empty picks a free one", className: "mono kv-port" },
    sep: "→",
    right: { placeholder: "80", title: "Port in the container, e.g. 80 or 53/udp", className: "mono kv-port" },
    hint: "Mac → container",
    // "8080:80", "127.0.0.1:8080:80" or "80"
    split: (v) => { const i = v.lastIndexOf(":"); return i < 0 ? ["", v] : [v.slice(0, i), v.slice(i + 1)]; },
    join: (a, b) => (b ? (a ? `${a}:${b}` : b) : ""),
  },
  env: {
    list: "#run-env-list", title: "Environment",
    left: { placeholder: "NAME", className: "mono" },
    sep: "=",
    right: { placeholder: "value", className: "mono grow" },
    split: (v) => { const i = v.indexOf("="); return i < 0 ? [v, ""] : [v.slice(0, i), v.slice(i + 1)]; },
    join: (a, b) => (a ? `${a}=${b}` : ""),
  },
  volume: {
    list: "#run-volumes-list", title: "Folders and volumes",
    left: { placeholder: "~/project or a volume name", title: "A folder on your Mac, or a named volume", className: "mono grow" },
    sep: "→",
    right: { placeholder: "/app", title: "Path in the container; add :ro for read-only", className: "mono grow" },
    browse: true,
    split: (v) => { const i = v.indexOf(":"); return i < 0 ? ["", v] : [v.slice(0, i), v.slice(i + 1)]; },
    join: (a, b) => (a && b ? `${a}:${b}` : ""),
  },
};

function kvChanged() {
  for (const k of Object.values(KV)) {
    const list = $(k.list);
    list.querySelector(".kv-title")?.remove();
    if (list.querySelector(".kv-row")) list.prepend(el("div", { className: "kv-title" }, k.title));
  }
  renderPortSuggestions();
  runFormChanged();
}

function addKv(kind, value = "", focus = false) {
  const k = KV[kind];
  const [a, b] = value ? k.split(value) : ["", ""];
  const left = el("input", { ...k.left, value: a });
  const right = el("input", { ...k.right, value: b });
  const remove = el("button", { type: "button", className: "ghost small kv-remove", title: "Remove" }, "✕");
  const row = el("div", { className: `row kv-row kv-${kind}` }, left, el("span", { className: "kv-sep" }, k.sep), right);
  row.dataset.kind = kind;
  if (k.browse) {
    const browse = el("button", { type: "button", className: "ghost small", title: "Choose a folder on your Mac" }, "Browse…");
    browse.onclick = async () => {
      const dir = await dialog.open({ directory: true, title: "Share a folder with the container" });
      if (dir) { left.value = dir; if (!right.value) right.value = `/${dir.split("/").pop()}`; runFormChanged(); }
    };
    row.append(browse);
  }
  row.append(remove);
  remove.onclick = () => { row.remove(); kvChanged(); };
  $(k.list).append(row);
  kvChanged();
  if (focus) (kind === "port" && a ? right : left).focus();
  return row;
}

function readKv(kind) {
  return [...$(KV[kind].list).querySelectorAll(".kv-row")]
    .map((r) => { const [a, b] = r.querySelectorAll("input"); return KV[kind].join(a.value.trim(), b.value.trim()); })
    .filter(Boolean);
}

function setKv(kind, values) {
  $(KV[kind].list).replaceChildren();
  (values ?? []).forEach((v) => addKv(kind, v));
  kvChanged();
}

$("#run-add-port").onclick = () => addKv("port", "", true);
$("#run-add-env").onclick = () => addKv("env", "", true);
$("#run-add-volume").onclick = () => addKv("volume", "", true);

// ---- Run form: mode, and --rm following it until changed by hand

let runMode = "interactive";
let rmTouched = false;
const rmDefault = () => runMode === "interactive";

function setRunMode(mode) {
  runMode = mode;
  document.querySelectorAll("#run-mode button").forEach((b) => {
    b.classList.toggle("active", b.dataset.mode === mode);
    b.setAttribute("aria-checked", String(b.dataset.mode === mode));
  });
  if (!rmTouched) $("#run-rm").checked = rmDefault();
  runFormChanged();
}
document.querySelectorAll("#run-mode button").forEach((b) => (b.onclick = () => setRunMode(b.dataset.mode)));
$("#run-rm").addEventListener("change", () => (rmTouched = $("#run-rm").checked !== rmDefault()));

function updateModeHint() {
  const rm = $("#run-rm").checked;
  $("#run-mode-hint").textContent = runMode === "interactive"
    ? `Opens a terminal window. ${rm ? "The container is removed when you exit." : "The container is kept after you exit."}`
    : `Keeps running in the background; find it under Containers.${rm ? " Removed when it stops." : ""}`;
}

/** How many "More options" differ from their defaults. */
function moreCount() {
  const set = ["#run-name", "#run-entrypoint", "#run-command", "#run-workdir", "#run-platform", "#run-network", "#run-extra"]
    .filter((id) => $(id).value.trim()).length;
  return set + ($("#run-user-mode").value ? 1 : 0) + ($("#run-rm").checked !== rmDefault() ? 1 : 0);
}

function runFormChanged() {
  updateModeHint();
  const n = moreCount();
  $("#run-more-count").textContent = n ? `(${n} set)` : "";
  updatePreview();
}

// ---- Run form: fill and read

function fillRunForm(r) {
  $("#run-image").value = r.image ?? "";
  $("#run-name").value = r.name ?? "";
  const user = r.user ?? "";
  const mode = ["", "root", "host"].includes(user) ? user : "custom";
  $("#run-user-mode").value = mode;
  $("#run-user-custom").value = mode === "custom" ? user : "";
  $("#run-user-custom-wrap").hidden = mode !== "custom";
  $("#run-entrypoint").value = r.entrypoint ?? "";
  $("#run-command").value = (r.command ?? []).map(quoteWord).join(" ");
  $("#run-workdir").value = r.workdir ?? "";
  $("#run-platform").value = r.platform ?? "";
  $("#run-network").value = r.network ?? "";
  $("#run-extra").value = (r.extraArgs ?? []).map(quoteWord).join(" ");
  setKv("port", r.ports);
  setKv("env", r.env);
  setKv("volume", r.volumes);
  runMode = r.interactive === false ? "detached" : "interactive";
  $("#run-rm").checked = r.remove ?? rmDefault();
  rmTouched = $("#run-rm").checked !== rmDefault();
  setRunMode(runMode);
  $("#run-more").open = moreCount() > 0;
  updateAws("run", $("#run-image").value.trim(), r.awsProfile ?? undefined);
  loadPortSuggestions();
}

function readRunForm() {
  const mode = $("#run-user-mode").value;
  const opt = (id) => $(id).value.trim() || null;
  return {
    image: $("#run-image").value.trim(),
    name: opt("#run-name"),
    user: mode === "custom" ? $("#run-user-custom").value.trim() : mode,
    entrypoint: opt("#run-entrypoint"),
    command: shellWords($("#run-command").value),
    ports: readKv("port"),
    env: readKv("env"),
    volumes: readKv("volume"),
    workdir: opt("#run-workdir"),
    platform: opt("#run-platform"),
    network: opt("#run-network"),
    interactive: runMode === "interactive",
    remove: $("#run-rm").checked,
    extraArgs: shellWords($("#run-extra").value),
    awsProfile: awsProfile("run"),
  };
}

async function updatePreview() {
  const req = readRunForm();
  const out = $("#run-preview");
  if (!req.image) { out.textContent = "docker container run … (choose an image)"; out.title = ""; return; }
  try {
    out.textContent = await call("preview_run", { request: req }, { quiet: true });
  } catch (e) {
    out.textContent = String(e);
  }
  out.title = out.textContent;
}

$("#run-form").addEventListener("input", runFormChanged);
$("#run-form").addEventListener("change", runFormChanged);
$("#run-user-mode").addEventListener("change", (e) => ($("#run-user-custom-wrap").hidden = e.target.value !== "custom"));

// ---- Run form: suggested ports from the image's EXPOSE

let imagePorts = { image: "", ports: [] };
let portsTimer;
function loadPortSuggestions() {
  clearTimeout(portsTimer);
  portsTimer = setTimeout(async () => {
    const image = $("#run-image").value.trim();
    const ports = image && engineUp() ? await call("image_ports", { image }, { quiet: true }).catch(() => null) : null;
    if ($("#run-image").value.trim() !== image) return; // changed meanwhile
    imagePorts = { image, ports: ports ?? [] };
    renderPortSuggestions();
  }, 350);
}
$("#run-image").addEventListener("input", loadPortSuggestions);

/** A free-looking host port for a container port: low ports move up. */
const suggestedHostPort = (p) => (p === 80 ? 8080 : p === 443 ? 8443 : p < 1024 ? 8000 + p : p);

function renderPortSuggestions() {
  const box = $("#run-suggest");
  const mapped = new Set(readKv("port").map((v) => KV.port.split(v)[1].replace(/\/tcp$/, "")));
  const open = imagePorts.ports
    .map((spec) => ({ spec, short: spec.replace(/\/tcp$/, ""), num: parseInt(spec, 10) }))
    .filter((p) => !mapped.has(p.short));
  box.hidden = !open.length;
  if (!open.length) return box.replaceChildren();
  const name = imagePorts.image.split("/").pop().split(/[:@]/)[0];
  box.replaceChildren(
    el("span", { className: "hint" }, `${name} listens on ${imagePorts.ports.join(", ")}.`),
    ...open.map((p) => {
      const host = suggestedHostPort(p.num);
      const b = el("button", { type: "button", className: "small secondary", title: `-p ${host}:${p.short}` }, `Publish on localhost:${host}`);
      b.onclick = () => addKv("port", `${host}:${p.short}`);
      return b;
    }));
}

// ---- Run form: paste a docker run command

const LOOKS_LIKE_RUN = /^\s*([A-Za-z_][A-Za-z0-9_]*=\S*\s+)*(\S*\/)?(docker|podman)\s+(container\s+)?run\s/;

function fillFromCommand(text) {
  const req = parseDockerRun(text);
  if (!req.image) { toast("Couldn't find an image in that command", true); return false; }
  fillRunForm(req);
  toast("Form filled from the command");
  return true;
}

$("#run-image").addEventListener("paste", (e) => {
  const text = e.clipboardData?.getData("text") ?? "";
  if (!LOOKS_LIKE_RUN.test(text)) return;
  e.preventDefault();
  fillFromCommand(text);
});
$("#paste-parse").onclick = () => {
  const text = $("#paste-command").value.trim();
  if (text && fillFromCommand(text)) { $("#paste-command").value = ""; $("#run-paste").hidden = true; }
};
$("#paste-command").addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); $("#paste-parse").click(); } });
$("#paste-cancel").onclick = () => ($("#run-paste").hidden = true);

$("#run-copy").onclick = async () => {
  await updatePreview();
  await navigator.clipboard.writeText($("#run-preview").textContent);
  toast("Command copied");
};

async function runRequest(req) {
  let id;
  try {
    id = await withAwsSignIn(() => invoke("run_container", { request: req }));
  } catch (e) {
    toast(String(e), true);
    throw e;
  }
  if (id) {
    toast(`Started ${id.slice(0, 12)}`);
    logActivity(`Started container ${id}`);
    loadContainers();
  } else {
    toast(`Opening ${req.image} in a shell window`);
  }
}

$("#run-form").onsubmit = (e) => {
  e.preventDefault();
  runRequest(readRunForm());
};

// ---- Run form: ⋯ menu

const runMenu = $("#run-menu-list");
const closeRunMenu = () => (runMenu.hidden = true);
$("#run-menu").onclick = (e) => {
  e.stopPropagation();
  $("#run-menu-delete").hidden = !$("#run-preset").value;
  if ($("#run-preset").value) $("#run-menu-delete").textContent = `Delete preset “${$("#run-preset").value}”`;
  runMenu.hidden = !runMenu.hidden;
};
document.addEventListener("click", (e) => { if (!runMenu.hidden && !runMenu.contains(e.target)) closeRunMenu(); });
document.addEventListener("keydown", (e) => { if (e.key === "Escape" && !runMenu.hidden) closeRunMenu(); });

runMenu.querySelectorAll(".dd-item").forEach((item) => (item.onclick = async () => {
  closeRunMenu();
  const image = $("#run-image").value.trim();
  switch (item.dataset.action) {
    case "pull":
      if (!image) { $("#run-image").focus(); return toast("Choose an image first", true); }
      if (!engineUp()) return toast("The engine isn't running", true);
      await pullImage(image, awsProfile("run"));
      loadPortSuggestions();
      break;
    case "save":
      if (!image) { $("#run-image").focus(); return toast("Choose an image first", true); }
      $("#run-preset-save").hidden = false;
      $("#preset-name").value = $("#run-preset").value || "";
      $("#preset-name").focus();
      break;
    case "paste":
      $("#run-paste").hidden = false;
      $("#paste-command").focus();
      break;
    case "delete": {
      const name = $("#run-preset").value;
      if (!name || !(await confirmAction(`Delete preset “${name}”?`))) return;
      presets = await call("delete_preset", { name });
      $("#run-preset").value = "";
      renderPresets();
      break;
    }
    case "clear":
      $("#run-preset").value = "";
      rmTouched = false;
      fillRunForm({ interactive: true });
      $("#run-more").open = false;
      break;
  }
}));

// ----------------------------------------------------------------- presets

$("#preset-save").onclick = async () => {
  const name = $("#preset-name").value.trim();
  if (!name) { $("#preset-name").focus(); return toast("Give the preset a name", true); }
  const request = readRunForm();
  if (!request.image) return toast("Choose an image first", true);
  presets = await call("save_preset", { preset: { name, request } });
  $("#run-preset-save").hidden = true;
  renderPresets();
  $("#run-preset").value = name;
  toast(`Saved preset “${name}” (also in the menu bar ▸ Run Preset)`);
};
$("#preset-name").addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); $("#preset-save").click(); } });
$("#preset-cancel").onclick = () => ($("#run-preset-save").hidden = true);

function renderPresets() {
  const sel = $("#run-preset");
  const keep = sel.value;
  sel.replaceChildren(el("option", { value: "" }, "Choose a preset…"), ...presets.map((p) => el("option", { value: p.name }, p.name)));
  sel.value = presets.some((p) => p.name === keep) ? keep : "";
  $("#run-preset-wrap").hidden = !presets.length;
}
$("#run-preset").addEventListener("change", (e) => {
  e.stopPropagation();
  const p = presets.find((x) => x.name === e.target.value);
  if (p) fillRunForm(p.request);
});

fillRunForm({ interactive: true });

// ----------------------------------------------------------------- history

let historyEntries = [];

function ago(ms) {
  const s = Math.round((Date.now() - ms) / 1000);
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)} min ago`;
  if (s < 86400) return `${Math.floor(s / 3600)} h ago`;
  if (s < 7 * 86400) return `${Math.floor(s / 86400)} d ago`;
  return new Date(ms).toLocaleDateString();
}

const KIND_LABEL = { run: "Run", pull: "Pull", push: "Push", shell: "Image shell", exec: "Container shell", compose: "Compose up" };

function historyActions(h) {
  const btn = (label, cls, fn, title) => {
    const b = el("button", { className: `small ${cls}`, title: title ?? "" }, label);
    b.onclick = async () => { b.disabled = true; try { await fn(); } finally { b.disabled = false; } };
    return b;
  };
  const out = [];
  if (h.kind === "run" && h.request) {
    out.push(btn("Run again", "", () => runRequest(h.request)));
    out.push(btn("Edit", "secondary", async () => { fillRunForm(h.request); showTab("containers-run"); }, "Open in the Run form"));
  }
  if (h.kind === "shell" && h.image) out.push(btn("Open shell", "", () => call("image_shell", { image: h.image }), `As ${userLabel()}`));
  if (h.kind === "exec" && h.container) out.push(btn("Open shell", "", () => call("open_shell", { container: h.container }), `As ${userLabel()}`));
  if (h.kind === "compose" && h.container) {
    out.push(btn("Up again", "", () => call("compose_action", { id: h.container, action: "up", taskId: newTask("compose") })));
  }
  if (h.kind === "push" && h.image) {
    out.push(btn("Push again", "", async () => {
      $("#activity").open = true;
      try {
        await withAwsSignIn(() => invoke("push_image", { image: h.image, awsProfile: h.awsProfile ?? null, taskId: newTask("push") }));
        toast(`Pushed ${h.image}`);
      } catch (e) {
        toast(String(e), true);
      }
    }, "Output goes to the activity log"));
  }
  if (h.image && h.kind !== "push") out.push(btn(h.kind === "pull" ? "Pull again" : "Pull", h.kind === "pull" ? "" : "secondary", () => pullImage(h.image, h.awsProfile ?? null)));
  out.push(btn("Copy", "ghost", async () => { await navigator.clipboard.writeText(h.command); toast("Command copied"); }));
  out.push(btn("×", "ghost", async () => { historyEntries = await call("history_delete", { id: h.id }); renderHistory(); }, "Remove from history"));
  return out;
}

function renderHistory() {
  const q = $("#history-filter").value.trim().toLowerCase();
  const kind = $("#history-kind").value;
  const rows = historyEntries.filter((h) => (!kind || h.kind === kind) && (!q || h.command.toLowerCase().includes(q)));
  $("#history-body").replaceChildren(
    ...(rows.length
      ? rows.map((h) =>
          el("tr", { className: h.ok === false ? "failed" : "" },
            el("td", { className: "when", title: new Date(h.at).toLocaleString() }, ago(h.at)),
            el("td", {}, el("span", { className: `badge ${h.kind}` }, KIND_LABEL[h.kind] ?? h.kind)),
            el("td", { className: "cmd", title: h.error ?? "" }, h.command + (h.ok === false ? "  ✗" : "")),
            el("td", { className: "actions" }, ...historyActions(h))))
      : [el("tr", {}, el("td", { colSpan: 4, className: "empty" },
          historyEntries.length ? "No matches" : "Nothing yet: runs, pulls and shells you start appear here."))])
  );
}

async function loadHistory() {
  historyEntries = await call("history_list", undefined, { quiet: true }).catch(() => []);
  renderHistory();
}

$("#history-filter").oninput = renderHistory;
$("#history-kind").onchange = renderHistory;
$("#history-clear").onclick = async () => {
  if (!(await confirmAction("Clear the whole command history?", "Clear history"))) return;
  historyEntries = await call("history_clear");
  renderHistory();
};
listen("history", (e) => { historyEntries = e.payload; if ($("#view-history").classList.contains("active")) renderHistory(); });

// ------------------------------------------------------------ open at login

let loginItem = null;

function renderLoginItem(item) {
  loginItem = item;
  $("#login-enabled").checked = item.enabled;
  $("#login-start").checked = item.startProvider;
  $("#login-start").disabled = !item.enabled;
  const manages = status?.managesVm;
  $("#login-start-label").textContent = manages
    ? `…and start ${status.providerName} (${status.profile})`
    : "…and start the selected profile (Colima / Podman only)";
}

async function saveLoginItem() {
  try {
    renderLoginItem(await call("login_item_set", {
      enabled: $("#login-enabled").checked,
      startProvider: $("#login-start").checked,
    }));
  } catch {
    renderLoginItem(await call("login_item_get"));
  }
}
$("#login-enabled").onchange = saveLoginItem;
$("#login-start").onchange = saveLoginItem;
listen("login-item", (e) => renderLoginItem(e.payload));
// The label names the selected provider/profile.
listen("status", () => {
  if (loginItem) renderLoginItem(loginItem);
  else call("login_item_get", undefined, { quiet: true }).then(renderLoginItem).catch(() => {});
});

// ------------------------------------------------------------------ sleep

const SLEEP_HINTS = {
  none: "Containers and the VM keep running. macOS still suspends the VM while the Mac sleeps, but it runs during brief background wakes.",
  pause: "When the display sleeps (or the lid closes), running containers are paused (docker pause), so the VM idles. They resume where they left off on wake.",
  stop: "Containers are paused when the display sleeps; the VM stops when the Mac sleeps. On wake the VM starts again (10–30 s) and the containers that were running start again. Uses the least power.",
};

function renderSleepPolicy(p) {
  $("#sleep-action").value = p.action;
  $("#sleep-battery-only").checked = p.batteryOnly;
  $("#sleep-battery-only").disabled = p.action === "none";
  let hint = SLEEP_HINTS[p.action] || "";
  if (p.action === "stop" && status && !status.managesVm) hint += ` ${status.providerName} has no VM to stop, so its containers are paused instead.`;
  $("#sleep-hint").textContent = hint;
}

let sleepPolicy = null;
async function saveSleepPolicy() {
  const policy = { action: $("#sleep-action").value, batteryOnly: $("#sleep-battery-only").checked };
  try {
    sleepPolicy = await call("sleep_policy_set", { policy });
  } catch {
    sleepPolicy = await call("sleep_policy_get");
  }
  renderSleepPolicy(sleepPolicy);
}
$("#sleep-action").addEventListener("change", saveSleepPolicy);
$("#sleep-battery-only").addEventListener("change", saveSleepPolicy);
call("sleep_policy_get", undefined, { quiet: true }).then((p) => renderSleepPolicy((sleepPolicy = p))).catch(() => {});
// The hint names the selected provider.
listen("status", () => { if (sleepPolicy) renderSleepPolicy(sleepPolicy); });

// ------------------------------------------------------------ background

function renderBackground(p) {
  $("#idle-stop").value = String(p.idleStopMinutes);
  if ($("#idle-stop").value === "") $("#idle-stop").append(el("option", { value: String(p.idleStopMinutes), selected: true }, `${p.idleStopMinutes} minutes`));
  $("#notify-tasks").checked = p.notifyTasks;
  $("#notify-failures").checked = p.notifyContainerFailures;
}
async function saveBackground() {
  const prefs = {
    idleStopMinutes: Number($("#idle-stop").value) || 0,
    notifyTasks: $("#notify-tasks").checked,
    notifyContainerFailures: $("#notify-failures").checked,
  };
  try {
    renderBackground(await call("background_set", { prefs }));
  } catch {
    renderBackground(await call("background_get"));
  }
}
for (const id of ["#idle-stop", "#notify-tasks", "#notify-failures"]) $(id).addEventListener("change", saveBackground);
$("#notify-test").onclick = () => call("background_test_notification");
call("background_get", undefined, { quiet: true }).then(renderBackground).catch(() => {});

// ------------------------------------------------------------ diagnostics

const diagDialog = $("#diag-dialog");
$("#diag-open").onclick = async () => {
  $("#diag-text").textContent = "Collecting… (this runs a few docker and provider commands)";
  $("#diag-copy").disabled = $("#diag-save").disabled = true;
  diagDialog.showModal();
  try {
    const report = await invoke("diagnostics_report", { activity: $("#activity-log").textContent });
    $("#diag-text").textContent = report;
    $("#diag-copy").disabled = $("#diag-save").disabled = false;
  } catch (e) {
    $("#diag-text").textContent = String(e);
  }
};
$("#diag-close").onclick = () => diagDialog.close();
$("#diag-copy").onclick = async () => {
  await navigator.clipboard.writeText($("#diag-text").textContent);
  toast("Diagnostics copied");
};
$("#diag-save").onclick = async () => {
  const file = await dialog.save({ title: "Save diagnostics", defaultPath: `scuttle-diagnostics-${new Date().toISOString().slice(0, 10)}.txt`, filters: [{ name: "Text", extensions: ["txt"] }] });
  if (!file) return;
  try {
    await call("diagnostics_save", { file, report: $("#diag-text").textContent });
    toast(`Saved to ${file}`);
  } catch {
    // call showed the error.
  }
};

// ------------------------------------------------------------ reset

const resetDialog = $("#reset-dialog");
$("#reset-open").onclick = () => {
  $("#reset-form").reset();
  resetDialog.showModal();
};
$("#reset-close").onclick = $("#reset-cancel").onclick = () => resetDialog.close();
$("#reset-form").onsubmit = async (e) => {
  e.preventDefault();
  const options = {
    history: $("#reset-history").checked,
    composeStacks: $("#reset-stacks").checked,
    loginItem: $("#reset-login").checked,
  };
  $("#reset-submit").disabled = true;
  try {
    await call("factory_reset", { options });
    // The sidebar width is the only thing the page keeps itself.
    try { localStorage.clear(); } catch {}
    location.reload();
  } catch {
    // call showed the error.
  } finally {
    $("#reset-submit").disabled = false;
  }
};

// ------------------------------------------------------- pinned toolbars

// List toolbars stick right under the page header, whose height varies
// (tabs, wrapped buttons): keep --header-h equal to the visible header's.
const headerObserver = new ResizeObserver((entries) => {
  for (const e of entries) {
    if (e.target.offsetParent) {
      document.documentElement.style.setProperty("--header-h", `${e.target.offsetHeight}px`);
    }
  }
});
document.querySelectorAll(".view > header").forEach((h) => headerObserver.observe(h));

// -------------------------------------------------------------------- boot

listen("status", (e) => {
  const wasUp = engineUp();
  renderStatus(e.payload);
  if (!wasUp && engineUp()) {
    const active = document.querySelector(".view.active")?.id;
    if (active === "view-images") loadImages();
    if (active === "view-containers") loadContainers();
    if (active === "view-volumes") loadVolumes();
  }
});

listen("task-log", (e) => {
  const { taskId, line } = e.payload;
  if (taskId === buildTask || taskId === pushTask) {
    const log = $(taskId === buildTask ? "#build-log" : "#push-log");
    const stick = log.scrollTop + log.clientHeight >= log.scrollHeight - 4;
    log.append(line + "\n");
    if (stick) log.scrollTop = log.scrollHeight;
  } else {
    logActivity(line);
  }
});

listen("preferences", (e) => { prefs = e.payload; });
// The menu bar can ask the dashboard to show a page (e.g. Compose).
listen("navigate", (e) => showView(e.payload));

(async () => {
  await loadSettings();
  await loadProviders();
  renderStatus(await call("get_status"));
})();
