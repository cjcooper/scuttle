// Volumes view: list with size and users, create, remove, prune, and a
// throwaway shell with a volume mounted. Shares helpers with app.js.

let volumes = [];
const selectedVolumes = new Set();

/** Image for the "Browse" shell: small, and has a shell. */
const BROWSE_IMAGE = "alpine";
const BROWSE_PATH = "/volume";

// docker prints decimal units: "199.5MB", "1.2GB", "0B".
const SIZE_UNITS = { B: 1, KB: 1e3, MB: 1e6, GB: 1e9, TB: 1e12 };
function parseSize(s) {
  const m = /^([\d.]+)\s*([kKMGT]?B)$/.exec(s?.trim() ?? "");
  return m ? parseFloat(m[1]) * SIZE_UNITS[m[2].toUpperCase()] : null;
}
function formatSize(n) {
  const units = ["B", "kB", "MB", "GB", "TB"];
  let i = 0;
  while (n >= 1000 && i < units.length - 1) { n /= 1000; i++; }
  return `${i ? n.toFixed(1) : n} ${units[i]}`;
}

const known = (v) => v && v !== "N/A";
// Anonymous volumes get a 64-hex-digit name.
const isAnonymous = (v) => /^[0-9a-f]{64}$/.test(v.name) || /(^|,)com\.docker\.volume\.anonymous=/.test(v.labels);
const inUse = (v) => v.containers.length > 0 || (known(v.links) && v.links !== "0");

function volumeMatches(v, q, unusedOnly) {
  if (unusedOnly && inUse(v)) return false;
  return !q || `${v.name} ${v.project ?? ""} ${v.driver} ${v.containers.join(" ")}`.toLowerCase().includes(q);
}

async function loadVolumes() {
  if (!engineUp()) {
    volumes = [];
    selectedVolumes.clear();
    $("#volumes-body").replaceChildren(el("tr", {}, el("td", { colSpan: 7, className: "empty" }, "Engine not running")));
    $("#volumes-summary").textContent = "";
    updateVolumeButtons();
    return;
  }
  $("#volumes-refresh").disabled = true;
  try {
    volumes = await call("list_volumes", undefined, { quiet: true });
  } catch (e) {
    toast(String(e), true);
    volumes = [];
  } finally {
    $("#volumes-refresh").disabled = false;
  }
  for (const n of [...selectedVolumes]) if (!volumes.some((v) => v.name === n)) selectedVolumes.delete(n);
  renderVolumes();
}

function renderVolumes() {
  const q = $("#volumes-filter").value.trim().toLowerCase();
  const unusedOnly = $("#volumes-unused").checked;
  const rows = volumes.filter((v) => volumeMatches(v, q, unusedOnly));
  $("#volumes-body").replaceChildren(
    ...(rows.length
      ? rows.map((v) => {
          const cb = el("input", { type: "checkbox", checked: selectedVolumes.has(v.name) });
          const anon = isAnonymous(v);
          const name = el("td", { className: anon ? "mono" : "", title: `${v.name}\n${v.mountpoint}` },
            anon ? `${v.name.slice(0, 12)}…` : v.name);
          if (anon) name.append(" ", el("span", { className: "badge" }, "anonymous"));
          const users = v.containers.length
            ? v.containers.join(", ")
            : known(v.links) && v.links !== "0" ? `${v.links} container(s)` : "";
          const tr = el("tr", { className: selectedVolumes.has(v.name) ? "selected" : "" },
            el("td", {}, cb),
            name,
            el("td", {}, v.project ?? ""),
            el("td", {}, v.driver),
            el("td", {}, known(v.size) ? v.size : "—"),
            el("td", {}, users || el("span", { className: "hint" }, "unused")),
            el("td", { className: "actions" }, ...volumeActions(v)));
          cb.onchange = () => {
            cb.checked ? selectedVolumes.add(v.name) : selectedVolumes.delete(v.name);
            tr.classList.toggle("selected", cb.checked);
            updateVolumeButtons();
          };
          return tr;
        })
      : [el("tr", {}, el("td", { colSpan: 7, className: "empty" }, volumes.length ? "No matches" : "No volumes"))])
  );

  const sizes = volumes.map((v) => parseSize(v.size));
  const total = sizes.reduce((a, n) => a + (n ?? 0), 0);
  const unused = volumes.filter((v) => !inUse(v));
  const unusedSize = unused.reduce((a, v) => a + (parseSize(v.size) ?? 0), 0);
  $("#volumes-summary").textContent = volumes.length
    ? `${volumes.length} volume(s)` +
      (sizes.some((n) => n != null) ? ` · ${formatSize(total)} in all · ${unused.length} unused (${formatSize(unusedSize)})` : ` · ${unused.length} unused`)
    : "No volumes";
  updateVolumeButtons();
}

function volumeActions(v) {
  const browse = el("button", { className: "small", title: `Throwaway ${BROWSE_IMAGE} shell with ${v.name} mounted at ${BROWSE_PATH}` }, "Browse");
  browse.onclick = () => browseVolume(v);
  const exp = el("button", { className: "small secondary", title: "Save the volume's files as a .tar.gz" }, "Export…");
  exp.onclick = async () => { exp.disabled = true; await exportVolume(v); exp.disabled = false; };
  const imp = el("button", { className: "small secondary", title: "Unpack a .tar.gz export into this volume" }, "Import…");
  imp.onclick = async () => { imp.disabled = true; await importVolume(v.name, true); imp.disabled = false; };
  const clone = el("button", { className: "small secondary", title: "Copy into a new volume" }, "Clone…");
  clone.onclick = () => showClone(v, clone);
  const del = el("button", { className: "small danger", title: `docker volume rm ${v.name}` }, "Delete");
  del.onclick = async () => { del.disabled = true; await deleteVolumes([v.name]); del.disabled = false; };
  return [browse, exp, imp, clone, del];
}

const TAR_FILTER = [{ name: "Volume export", extensions: ["tar.gz", "tgz"] }];
const volumeName = (name) => (/^[0-9a-f]{64}$/.test(name) ? name.slice(0, 12) : name);

async function exportVolume(v) {
  const stamp = new Date().toISOString().slice(0, 10);
  const file = await dialog.save({ title: `Export ${volumeName(v.name)}`, defaultPath: `${volumeName(v.name)}-${stamp}.tar.gz`, filters: TAR_FILTER });
  if (!file) return;
  if (inUse(v)) toast(`Exporting ${volumeName(v.name)} while containers use it; stop them first for a consistent copy.`);
  logActivity(`Exporting volume ${v.name} to ${file}…`);
  try {
    await call("export_volume", { name: v.name, file });
    logActivity(`Exported volume ${v.name} to ${file}`);
    toast(`Exported to ${file}`);
  } catch {
    // call showed the error.
  }
}

/**
 * Unpack an export into volume `name`. For an existing volume, `ask` offers
 * the choice of replacing its files or merging into them.
 */
async function importVolume(name, ask) {
  const file = await dialog.open({ title: `Import into ${volumeName(name)}`, filters: TAR_FILTER });
  if (!file) return;
  let replace = false;
  if (ask) {
    replace = await confirmAction(
      `Replace everything in ${volumeName(name)} with the contents of ${baseFile(file)}?\n\nChoose Merge to keep existing files (files in the export overwrite ones with the same path).`,
      "Import volume", "Replace");
    if (!replace && !(await confirmAction(`Merge ${baseFile(file)} into ${volumeName(name)}?`, "Import volume", "Merge"))) return;
  }
  logActivity(`Importing ${file} into volume ${name}…`);
  try {
    await call("import_volume", { name, file, replace });
    logActivity(`Imported ${file} into volume ${name}`);
    toast(`Imported into ${volumeName(name)}`);
  } catch {
    // call showed the error.
  } finally {
    loadVolumes();
  }
}
const baseFile = (p) => p.split(/[\\/]/).pop();

/** Swap the Clone… button for a name field. */
function showClone(v, button) {
  const input = el("input", { value: `${volumeName(v.name)}-copy`, placeholder: "New volume name" });
  const go = el("button", { className: "small" }, "Clone");
  const cancel = el("button", { className: "small ghost" }, "Cancel");
  const box = el("span", { className: "row" }, input, go, cancel);
  button.replaceWith(box);
  input.focus();
  input.select();
  cancel.onclick = renderVolumes;
  const run = async () => {
    const target = input.value.trim();
    if (!target) return input.focus();
    go.disabled = input.disabled = true;
    logActivity(`Cloning volume ${v.name} to ${target}…`);
    try {
      await call("clone_volume", { source: v.name, target });
      logActivity(`Cloned volume ${v.name} to ${target}`);
      toast(`Cloned to ${target}`);
    } finally {
      loadVolumes();
    }
  };
  go.onclick = run;
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") run();
    if (e.key === "Escape") { e.stopPropagation(); renderVolumes(); }
  });
}

/** A throwaway shell window with the volume mounted, for looking around. */
async function browseVolume(v) {
  try {
    await runRequest({
      image: BROWSE_IMAGE,
      name: null,
      user: "",
      entrypoint: null,
      command: ["sh"],
      ports: [],
      env: [],
      volumes: [`${v.name}:${BROWSE_PATH}`],
      workdir: BROWSE_PATH,
      platform: null,
      network: "none",
      interactive: true,
      remove: true,
      extraArgs: [],
      awsProfile: null,
    });
  } catch {
    // runRequest has shown the error.
  }
}

/** Remove volumes after confirming; offers to force when one is in use. */
async function deleteVolumes(names, force = $("#volumes-force").checked) {
  const label = names.length === 1 ? volumeLabel(names[0]) : `${names.length} volumes`;
  const users = names.flatMap((n) => volumes.find((v) => v.name === n)?.containers ?? []);
  const warning = users.length ? `\n\nUsed by: ${[...new Set(users)].join(", ")}` : "";
  if (!(await confirmAction(`Delete ${label}${force ? " (forced)" : ""}? Its data is lost.${warning}`, "Delete volume", "Delete"))) return;
  try {
    const out = await invoke("remove_volumes", { names, force });
    out.split("\n").filter(Boolean).forEach((l) => logActivity(`Removed volume ${l}`));
    names.forEach((n) => selectedVolumes.delete(n));
    toast(`Deleted ${label}`);
  } catch (e) {
    const msg = String(e);
    if (!force && /in use/i.test(msg)) {
      toast(`${label} is in use by a container; remove the container first.`, true);
    } else {
      toast(msg, true);
    }
  } finally {
    loadVolumes();
  }
}

const volumeLabel = (name) => (/^[0-9a-f]{64}$/.test(name) ? `volume ${name.slice(0, 12)}` : `volume ${name}`);

function updateVolumeButtons() {
  const n = selectedVolumes.size;
  $("#volumes-remove").disabled = n === 0;
  $("#volumes-remove").textContent = n ? `Remove selected (${n})` : "Remove selected";
  const up = engineUp();
  for (const id of ["#volumes-prune-anon", "#volumes-prune-all", "#volume-create", "#volume-import-new"]) $(id).disabled = !up;
}

$("#volumes-filter").oninput = renderVolumes;
$("#volumes-unused").onchange = renderVolumes;
$("#volumes-refresh").onclick = loadVolumes;
$("#volumes-all").onchange = (e) => {
  const q = $("#volumes-filter").value.trim().toLowerCase();
  const unusedOnly = $("#volumes-unused").checked;
  for (const v of volumes) {
    if (!volumeMatches(v, q, unusedOnly)) continue;
    e.target.checked ? selectedVolumes.add(v.name) : selectedVolumes.delete(v.name);
  }
  renderVolumes();
};
$("#volumes-remove").onclick = () => deleteVolumes([...selectedVolumes]);

$("#volume-form").onsubmit = async (e) => {
  e.preventDefault();
  const name = $("#volume-name").value.trim();
  const driver = $("#volume-driver").value.trim() || null;
  $("#volume-create").disabled = true;
  try {
    const created = await call("create_volume", { name, driver });
    logActivity(`Created volume ${created}`);
    toast(`Created ${volumeLabel(created)}`);
    $("#volume-name").value = "";
  } finally {
    $("#volume-create").disabled = !engineUp();
    loadVolumes();
  }
};

$("#volume-import-new").onclick = async () => {
  const name = $("#volume-name").value.trim();
  if (!name) {
    $("#volume-name").focus();
    return toast("Enter a name for the volume to import into", true);
  }
  const exists = volumes.some((v) => v.name === name);
  await importVolume(name, exists);
  if (!exists) $("#volume-name").value = "";
};

async function pruneVolumes(all) {
  const btn = $(all ? "#volumes-prune-all" : "#volumes-prune-anon");
  btn.disabled = true;
  try {
    const out = await call("prune_volumes", { all, taskId: newTask("prune") });
    const freed = /Total reclaimed space:\s*(.+)/.exec(out)?.[1];
    toast(freed ? `Reclaimed ${freed}` : "Volumes pruned");
  } finally {
    btn.disabled = !engineUp();
    loadVolumes();
  }
}
$("#volumes-prune-anon").onclick = () => pruneVolumes(false);
$("#volumes-prune-all").onclick = async () => {
  const unused = volumes.filter((v) => !inUse(v));
  const names = unused.slice(0, 8).map((v) => (isAnonymous(v) ? v.name.slice(0, 12) : v.name));
  const list = names.length ? `\n\n${names.join("\n")}${unused.length > names.length ? `\n…and ${unused.length - names.length} more` : ""}` : "";
  if (!(await confirmAction(
    `Remove EVERY volume no container uses, named ones too? Their data is lost. This includes the volumes of compose stacks that are down (no containers).${list}`,
    "Remove unused volumes", "Remove"))) return;
  pruneVolumes(true);
};
