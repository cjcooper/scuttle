// Container file browser: list folders with `ls` inside a running container,
// and download or upload with `docker cp` (works on stopped ones too).
// Shares helpers with app.js.

const filesDialog = $("#files-dialog");
let filesCtx = null; // { id, name, path }

const joinPath = (dir, name) => (dir.endsWith("/") ? dir : dir + "/") + name;
const parentPath = (p) => p.replace(/\/+$/, "").replace(/\/[^/]*$/, "") || "/";
const baseName = (p) => p.replace(/\/+$/, "").split("/").pop() || "/";

async function openFiles(c) {
  filesCtx = { id: c.id, name: c.names || c.id, path: "/" };
  $("#files-title").textContent = `Files · ${filesCtx.name}`;
  $("#files-body").replaceChildren();
  filesDialog.showModal();
  // Start in the container's working directory, like a shell would.
  const info = await call("container_inspect", { id: c.id }, { quiet: true }).catch(() => null);
  filesGo(info?.Config?.WorkingDir || "/");
}

async function filesGo(path) {
  if (!filesCtx) return;
  path = path.trim() || "/";
  if (!path.startsWith("/")) path = joinPath(filesCtx.path, path);
  filesCtx.path = path;
  $("#files-path").value = path;
  $("#files-up").disabled = path === "/";
  const note = $("#files-note");
  const body = $("#files-body");
  body.replaceChildren(el("tr", {}, el("td", { colSpan: 6, className: "empty" }, "Loading…")));
  let entries;
  try {
    entries = await invoke("container_files", { id: filesCtx.id, path });
  } catch (e) {
    note.hidden = false;
    note.textContent = String(e);
    body.replaceChildren();
    return;
  }
  if (filesCtx?.path !== path) return; // navigated away meanwhile
  note.hidden = true;
  body.replaceChildren(
    ...(entries.length
      ? entries.map((f) => fileRow(f, path))
      : [el("tr", {}, el("td", { colSpan: 6, className: "empty" }, "Empty folder"))])
  );
}

function fileRow(f, dir) {
  const full = joinPath(dir, f.name);
  const icon = { dir: "📁", link: "↪", file: "📄" }[f.kind] ?? "•";
  const name = el("td", { className: "name", title: full }, `${icon} ${f.name}`);
  if (f.target) name.append(" ", el("span", { className: "target" }, `→ ${f.target}`));
  // Links may point at folders; try to open them, and say so if they don't list.
  if (f.kind === "dir" || f.kind === "link") {
    name.onclick = () => filesGo(f.kind === "link" && f.target?.startsWith("/") ? f.target : full);
  }
  const dl = el("button", { className: "small secondary", title: `docker cp ${filesCtx.name}:${full} …` }, "Download…");
  dl.onclick = () => filesDownload(full);
  return el("tr", { className: f.kind },
    name,
    el("td", {}, f.size != null && f.kind !== "dir" ? bytes(f.size) : ""),
    el("td", { className: "mono" }, f.modified),
    el("td", { className: "mono" }, f.mode),
    el("td", { className: "mono" }, `${f.uid}:${f.gid}`),
    el("td", { className: "actions" }, dl));
}

async function filesDownload(path) {
  const dest = await dialog.open({ directory: true, title: `Download ${baseName(path)} to…` });
  if (!dest) return;
  try {
    const saved = await call("container_download", { id: filesCtx.id, path, destDir: dest });
    logActivity(`Copied ${filesCtx.name}:${path} to ${saved}`);
    toast(`Saved ${saved}`);
  } catch {
    // call showed the error.
  }
}

$("#files-close").onclick = () => filesDialog.close();
filesDialog.addEventListener("close", () => (filesCtx = null));
$("#files-up").onclick = () => filesGo(parentPath(filesCtx.path));
$("#files-refresh").onclick = () => filesGo(filesCtx.path);
$("#files-path-form").onsubmit = (e) => {
  e.preventDefault();
  filesGo($("#files-path").value);
};
$("#files-download-here").onclick = () => filesDownload(filesCtx.path);
$("#files-upload").onclick = async () => {
  const picked = await dialog.open({ multiple: true, title: `Upload to ${filesCtx.path}` });
  const sources = picked == null ? [] : Array.isArray(picked) ? picked : [picked];
  if (!sources.length) return;
  const { id, name, path } = filesCtx;
  try {
    await call("container_upload", { id, sources, dir: path });
    sources.forEach((s) => logActivity(`Copied ${s} to ${name}:${path}`));
    toast(`Uploaded ${sources.length} item(s) to ${path}`);
  } finally {
    if (filesCtx?.id === id) filesGo(filesCtx.path);
  }
};
