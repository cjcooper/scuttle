// Image details (inspect and layers), save/load, and container commit/export.

const imageDialog = $("#image-dialog");
const TAR_ONLY = [{ name: "Image archive", extensions: ["tar"] }];
let imageShown = null;

/** The repository cell: opens the details dialog. */
function imageLink(i) {
  const a = el("button", { className: "link", title: "Details and layers" }, i.repository);
  a.onclick = () => openImage(i);
  return a;
}

const isEmptyLayer = (l) => /^0\s*B$/i.test(l.size);

async function openImage(i) {
  const ref = imageRef(i);
  imageShown = { ref, item: i, details: null };
  $("#image-title").textContent = ref;
  $("#image-info").replaceChildren(el("dd", { className: "muted" }, "Loading…"));
  $("#image-layers").replaceChildren();
  $("#image-layers-foot").textContent = "";
  imageDialog.showModal();
  scoutAvailable().then((ok) => ($("#image-advice").hidden = !ok));
  try {
    const details = await invoke("image_details", { image: i.id });
    if (imageShown?.ref !== ref) return;
    imageShown.details = details;
    renderImageDetails();
  } catch (e) {
    $("#image-info").replaceChildren(el("dd", { className: "muted" }, String(e)));
  }
}

function renderImageDetails() {
  const { details } = imageShown;
  const x = details.inspect ?? {}, cfg = x.Config ?? {};
  const words = (v) => (Array.isArray(v) ? v.map(quoteWord).join(" ") : v || "");
  const platform = [x.Os, x.Architecture, x.Variant].filter(Boolean).join("/");
  const created = x.Created ? new Date(x.Created) : null;
  const rows = [
    ["ID", (x.Id ?? "").replace(/^sha256:/, "").slice(0, 12)],
    ["Tags", (x.RepoTags ?? []).join(", ") || "—"],
    ["Digest", (x.RepoDigests ?? []).map((d) => d.split("@")[1]).filter(Boolean).join(", ") || "— (not from a registry)"],
    ["Platform", platform || "—"],
    ["Created", created && !isNaN(created) ? created.toLocaleString() : "—"],
    ["Size", x.Size != null ? bytes(x.Size) : "—"],
    ["Entrypoint", words(cfg.Entrypoint) || "—"],
    ["Command", words(cfg.Cmd) || "—"],
    ["Workdir", cfg.WorkingDir || "/"],
    ["User", cfg.User || "root (default)"],
    ["Ports", Object.keys(cfg.ExposedPorts ?? {}).join(", ") || "—"],
  ];
  const mono = new Set(["ID", "Digest", "Entrypoint", "Command", "Workdir"]);
  const info = rows.flatMap(([k, v]) => [el("dt", {}, k), el("dd", { className: mono.has(k) ? "mono" : "" }, v)]);
  const env = cfg.Env ?? [], labels = Object.entries(cfg.Labels ?? {});
  const more = (title, lines) => lines.length
    ? [el("dt", {}, title), el("dd", {}, el("details", {}, el("summary", {}, `${lines.length}`), el("pre", { className: "mono" }, lines.join("\n"))))]
    : [];
  $("#image-info").replaceChildren(...info, ...more("Environment", env), ...more("Labels", labels.map(([k, v]) => `${k}=${v}`)));
  renderLayers();
}

function renderLayers() {
  const layers = imageShown?.details?.layers ?? [];
  const showEmpty = $("#image-empty-layers").checked;
  const shown = layers.filter((l) => showEmpty || !isEmptyLayer(l));
  $("#image-layers").replaceChildren(
    ...(shown.length
      ? shown.map((l) => {
          const text = l.instruction || l.createdBy || "(no instruction recorded)";
          const instr = el("div", { className: "instruction", title: "Click to show it all" }, text);
          instr.onclick = () => instr.classList.toggle("open");
          return el("tr", { className: isEmptyLayer(l) ? "empty-layer" : "" },
            el("td", {}, l.size), el("td", {}, instr), el("td", {}, l.createdSince));
        })
      : [el("tr", {}, el("td", { colSpan: 3, className: "empty" }, "No layers"))])
  );
  const hidden = layers.length - shown.length;
  $("#image-layers-foot").textContent =
    `${layers.length} history entries, newest first` + (hidden ? `; ${hidden} metadata-only (0 B) hidden` : "") + ".";
}

$("#image-empty-layers").onchange = renderLayers;
$("#image-close").onclick = () => imageDialog.close();
imageDialog.addEventListener("close", () => { imageShown = null; });
$("#image-save").onclick = () => {
  if (!imageShown) return;
  const i = imageShown.item;
  const tagged = i.repository !== "<none>" && i.tag !== "<none>";
  saveImages([tagged ? imageShown.ref : i.id], imageShown.ref);
};

// ------------------------------------------------------------------- scan

/** The shown image by name, or by ID when it's untagged. */
function shownImage() {
  const i = imageShown.item;
  return i.repository !== "<none>" && i.tag !== "<none>" ? imageShown.ref : i.id;
}

let scoutKnown = null;
/** Whether the Scout plugin is installed; a "no" is asked again next time
 *  (the engine may just have been down). */
async function scoutAvailable() {
  if (scoutKnown) return true;
  scoutKnown = await call("scout_available", {}, { quiet: true }).catch(() => false);
  return scoutKnown;
}

/** Asked once per session: Trivy runs as a container with the engine's socket. */
let trivyAgreed = false;
async function agreeTrivy(why, title, okLabel) {
  if (trivyAgreed) return true;
  trivyAgreed = await confirmAction(
    `${why}\n\nThis pulls aquasec/trivy from Docker Hub the first time, mounts the engine's socket into it so it can read the image, ` +
    "and keeps its data in the volume scuttle-trivy-cache.",
    title, okLabel);
  return trivyAgreed;
}

/**
 * Scan with Docker Scout when its CLI plugin is installed, otherwise offer
 * Trivy in a throwaway container. Results open in a window.
 */
$("#image-scan").onclick = async () => {
  if (!imageShown) return;
  const image = shownImage();
  const btn = $("#image-scan");
  btn.disabled = true;
  try {
    let tool = "scout";
    if (!(await scoutAvailable())) {
      if (!(await agreeTrivy("Docker Scout isn't installed, so Scuttle can scan with Trivy in a throwaway container instead.", "Scan with Trivy", "Scan"))) return;
      tool = "trivy";
    }
    await call("scan_image", { image, tool });
  } catch {
    // call showed the error.
  } finally {
    btn.disabled = false;
  }
};

$("#image-advice").onclick = () => imageShown && call("base_image_advice", { image: shownImage() });

$("#image-debug").onclick = async () => {
  if (!imageShown) return;
  const btn = $("#image-debug");
  btn.disabled = true;
  try {
    await call("debug_image", { image: shownImage() });
  } catch {
    // call showed the error.
  } finally {
    btn.disabled = false;
  }
};

// ------------------------------------------------------------- packages

const packagesDialog = $("#packages-dialog");
let sbom = null;

$("#image-packages").onclick = async () => {
  if (!imageShown) return;
  const image = shownImage();
  if (!(await agreeTrivy("Scuttle lists the image's packages with Trivy, in a throwaway container.", "List packages", "List"))) return;
  sbom = null;
  $("#packages-title").textContent = `Packages in ${imageShown.ref}`;
  $("#packages-status").textContent = "Reading the image with Trivy… (the first run pulls Trivy)";
  $("#packages-body").replaceChildren();
  $("#packages-save").disabled = true;
  $("#packages-filter").value = "";
  packagesDialog.showModal();
  try {
    const result = await invoke("image_packages", { image });
    if (!packagesDialog.open) return;
    sbom = { image, ...result };
    renderPackages();
    $("#packages-save").disabled = false;
  } catch (e) {
    $("#packages-status").textContent = String(e);
  }
};

function renderPackages() {
  if (!sbom) return;
  const q = $("#packages-filter").value.trim().toLowerCase();
  const rows = sbom.packages.filter((p) => !q || `${p.name} ${p.version} ${p.kind} ${p.licenses.join(" ")}`.toLowerCase().includes(q));
  const kinds = new Set(sbom.packages.map((p) => p.kind));
  $("#packages-status").textContent = `${sbom.packages.length} packages (${[...kinds].join(", ") || "none"})` + (q ? ` · ${rows.length} shown` : "");
  $("#packages-body").replaceChildren(...rows.map((p) =>
    el("tr", {},
      el("td", { className: "mono" }, p.name),
      el("td", { className: "mono" }, p.version || "—"),
      el("td", {}, p.kind),
      el("td", {}, p.licenses.join(", ") || "—"))));
}

$("#packages-filter").oninput = renderPackages;
$("#packages-close").onclick = () => packagesDialog.close();
$("#packages-save").onclick = async () => {
  if (!sbom) return;
  const file = await dialog.save({ title: "Save SBOM", defaultPath: `${fileStem(sbom.image)}.cdx.json`, filters: [{ name: "CycloneDX JSON", extensions: ["json"] }] });
  if (!file) return;
  try {
    await call("diagnostics_save", { file, report: sbom.document });
    toast(`Saved to ${file}`);
  } catch {
    // call showed the error.
  }
};

// ------------------------------------------------------------ save / load

const fileStem = (ref) => ref.replace(/^sha256:/, "").replace(/^.*\//, "").replace(/[:@]/g, "-").slice(0, 60) || "image";

/**
 * `docker image save` to one tarball. Saving by name keeps the tags; saving
 * an untagged image by ID loads back untagged.
 */
async function saveImages(refs, label) {
  const name = refs.length === 1 ? fileStem(refs[0]) : `images-${new Date().toISOString().slice(0, 10)}`;
  const file = await dialog.save({ title: `Save ${label}`, defaultPath: `${name}.tar`, filters: TAR_ONLY });
  if (!file) return;
  logActivity(`Saving ${refs.join(", ")} to ${file}…`);
  toast(`Saving ${label}…`);
  try {
    await call("save_images", { refs, file });
    logActivity(`Saved ${refs.length} image${refs.length === 1 ? "" : "s"} to ${file}`);
    toast(`Saved to ${file}`);
  } catch {
    // call showed the error.
  }
}

$("#images-save").onclick = () => {
  // Every name of each selected image, so tags survive the round trip.
  const refs = [];
  for (const id of selectedImages) {
    const rows = images.filter((i) => i.id === id);
    const named = rows.filter((i) => i.repository !== "<none>" && i.tag !== "<none>").map(imageRef);
    refs.push(...(named.length ? named : [id]));
  }
  const n = selectedImages.size;
  saveImages([...new Set(refs)], n === 1 ? refs[0] : `${n} images`);
};

$("#images-load").onclick = async () => {
  const file = await dialog.open({ title: "Load images", filters: [{ name: "Image archive", extensions: ["tar", "gz", "tgz", "xz", "zst"] }] });
  if (!file) return;
  const btn = $("#images-load");
  btn.disabled = true;
  toast("Loading images…");
  try {
    await call("load_images", { file, taskId: newTask("load") });
    toast("Images loaded; see the activity log for names");
    loadImages();
  } catch {
    // call showed the error.
  } finally {
    btn.disabled = false;
  }
};

// --------------------------------------------------- container commit/export

const commitDialog = $("#commit-dialog");
let committing = null;

/** `c` is `{ id, name, image }`. */
function openCommit(c) {
  committing = c;
  const base = (c.name || c.id.slice(0, 12)).replace(/^\//, "").toLowerCase().replace(/[^a-z0-9._-]+/g, "-");
  $("#commit-image").value = `${base}:snapshot`;
  $("#commit-message").value = "";
  commitDialog.showModal();
  $("#commit-image").select();
}

$("#commit-close").onclick = () => commitDialog.close();
$("#commit-form").onsubmit = async (e) => {
  e.preventDefault();
  const image = $("#commit-image").value.trim();
  const btn = $("#commit-submit");
  btn.disabled = true;
  btn.textContent = "Committing…";
  try {
    const id = await call("commit_container", { id: committing.id, image, message: $("#commit-message").value });
    logActivity(`Committed ${committing.name || committing.id} as ${image} (${id.replace(/^sha256:/, "").slice(0, 12)})`);
    toast(`Created image ${image}`);
    commitDialog.close();
    loadImages();
  } catch {
    // call showed the error.
  } finally {
    btn.disabled = false;
    btn.textContent = "Commit";
  }
};

/** `docker container export`: the filesystem only, as a plain tar. */
async function exportContainer(c) {
  const label = c.name || c.id.slice(0, 12);
  const file = await dialog.save({ title: `Export ${label}'s filesystem`, defaultPath: `${fileStem(label)}-fs.tar`, filters: TAR_ONLY });
  if (!file) return;
  logActivity(`Exporting ${label}'s filesystem to ${file}…`);
  toast(`Exporting ${label}…`);
  try {
    await call("export_container", { id: c.id, file });
    logActivity(`Exported ${label} to ${file}`);
    toast(`Exported to ${file}`);
  } catch {
    // call showed the error.
  }
}
