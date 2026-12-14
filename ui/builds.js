// Images ▸ Builds: buildx build history and builders.

let builds = [];
let builders = [];

const BUILDER_DRIVERS_REMOVABLE = new Set(["docker-container", "kubernetes", "remote", "cloud"]);

function duration(from, to) {
  const a = Date.parse(from), b = to ? Date.parse(to) : Date.now();
  if (isNaN(a) || isNaN(b)) return "—";
  const s = Math.max(0, (b - a) / 1000);
  if (s < 60) return `${s < 10 ? s.toFixed(1) : Math.round(s)}s`;
  const m = Math.floor(s / 60);
  return m < 60 ? `${m}m ${Math.round(s % 60)}s` : `${Math.floor(m / 60)}h ${m % 60}m`;
}

function started(at) {
  const d = new Date(at);
  if (!at || isNaN(d)) return "—";
  const today = new Date().toDateString() === d.toDateString();
  return today ? d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }) : d.toLocaleString([], { dateStyle: "medium", timeStyle: "short" });
}

async function loadBuilds() {
  loadBuilders();
  try {
    builds = await call("list_builds", {}, { quiet: true });
    renderBuilds();
  } catch (e) {
    builds = [];
    $("#builds-body").replaceChildren(el("tr", {}, el("td", { colSpan: 6, className: "empty" }, String(e))));
  }
}

function renderBuilds() {
  const q = $("#builds-filter").value.trim().toLowerCase();
  const rows = builds.filter((b) => !q || `${b.name} ${b.status} ${b.id}`.toLowerCase().includes(q));
  $("#builds-body").replaceChildren(
    ...(rows.length
      ? rows.map((b) => {
          const status = (b.status || "unknown").toLowerCase();
          const cached = b.totalSteps ? Math.round((100 * b.cachedSteps) / b.totalSteps) : 0;
          const logs = el("button", { className: "small ghost", title: "docker buildx history logs, in a window" }, "Logs");
          logs.onclick = () => call("open_build_record", { id: b.id, name: b.name, view: "logs" });
          const info = el("button", { className: "small ghost", title: "docker buildx history inspect: context, build args, materials" }, "Details");
          info.onclick = () => call("open_build_record", { id: b.id, name: b.name, view: "inspect" });
          const del = el("button", { className: "small danger", title: "docker buildx history rm" }, "Delete");
          del.onclick = async () => {
            del.disabled = true;
            try {
              await call("remove_builds", { ids: [b.id], all: false });
              builds = builds.filter((x) => x.id !== b.id);
              renderBuilds();
            } catch {
              del.disabled = false;
            }
          };
          return el("tr", {},
            el("td", {}, b.name || b.id, el("div", { className: "hint mono" }, b.id.slice(0, 12))),
            el("td", {}, el("span", { className: `badge ${status}` }, b.status || "unknown")),
            el("td", { title: `${b.cachedSteps} of ${b.totalSteps} steps from cache` },
              `${b.completedSteps}/${b.totalSteps}`, b.totalSteps ? el("span", { className: "hint" }, ` · ${cached}% cached`) : ""),
            el("td", {}, b.completedAt ? duration(b.createdAt, b.completedAt) : status === "running" ? duration(b.createdAt) : "—"),
            el("td", {}, started(b.createdAt)),
            el("td", { className: "actions" }, logs, info, del));
        })
      : [el("tr", {}, el("td", { colSpan: 6, className: "empty" }, builds.length ? "No matches" : "No builds recorded"))])
  );
  $("#builds-clear").disabled = !builds.length;
}

$("#builds-filter").oninput = renderBuilds;
$("#builds-refresh").onclick = loadBuilds;
$("#builds-clear").onclick = async () => {
  if (!(await confirmAction(`Delete all ${builds.length} build records? Logs and timings are lost; images and the build cache stay.`, "Clear build history", "Delete all"))) return;
  try {
    await call("remove_builds", { ids: [], all: true });
    toast("Build history cleared");
  } finally {
    loadBuilds();
  }
};

// ---------------------------------------------------------------- builders

async function loadBuilders() {
  try {
    builders = await call("list_builders", {}, { quiet: true });
  } catch (e) {
    builders = [];
    $("#builders-body").replaceChildren(el("tr", {}, el("td", { colSpan: 5, className: "empty" }, String(e))));
    return;
  }
  renderBuilders();
  fillBuilderChoices();
}

/** Builders a build can use: on this engine and reachable. */
const usableBuilders = () => builders.filter((b) => !b.error && b.name !== "default" && b.driver !== "docker");

function renderBuilders() {
  $("#builders-body").replaceChildren(
    ...builders.map((b) => {
      const node = b.nodes?.[0] ?? {};
      const status = b.error ? "error" : (node.status || "unknown");
      const name = b.name === "default" ? el("span", {}, "default ", el("span", { className: "hint" }, "(this engine)")) : b.name;
      const actions = [];
      if (BUILDER_DRIVERS_REMOVABLE.has(b.driver)) {
        const rm = el("button", { className: "small danger", title: `docker buildx rm ${b.name}` }, "Remove");
        rm.onclick = async () => {
          if (!(await confirmAction(`Remove builder ${b.name}? Its BuildKit container and cache are deleted.`, "Remove builder", "Remove"))) return;
          rm.disabled = true;
          try {
            await call("remove_builder", { name: b.name });
            toast(`Removed builder ${b.name}`);
          } finally {
            loadBuilders();
          }
        };
        actions.push(rm);
      }
      return el("tr", { className: b.error ? "muted" : "" },
        el("td", { className: "mono" }, name),
        el("td", {}, b.driver || "—"),
        el("td", { title: b.error || node.version || "" }, el("span", { className: `badge ${status}` }, status),
          b.error ? el("div", { className: "hint" }, b.error.length > 80 ? b.error.slice(0, 80) + "…" : b.error) : ""),
        el("td", { className: "mono" }, (node.platforms ?? []).join(", ") || "—"),
        el("td", { className: "actions" }, ...actions));
    })
  );
}

/** The Build form's builder menu. */
function fillBuilderChoices() {
  const sel = $("#build-builder");
  const keep = sel.value;
  sel.replaceChildren(el("option", { value: "" }, "This engine"),
    ...usableBuilders().map((b) => el("option", { value: b.name }, `${b.name} (${b.driver})`)));
  sel.value = [...sel.options].some((o) => o.value === keep) ? keep : "";
}

function refreshBuilderChoices() {
  if (engineUp()) loadBuilders();
}

$("#builders-refresh").onclick = loadBuilders;
$("#builder-form").onsubmit = async (e) => {
  e.preventDefault();
  const btn = $("#builder-create");
  const name = $("#builder-name").value.trim();
  btn.disabled = true;
  btn.textContent = "Creating…";
  toast(`Creating builder ${name}; the first start pulls BuildKit`);
  try {
    await call("create_builder", {
      name,
      driver: $("#builder-driver").value,
      platforms: $("#builder-platforms").value.trim(),
      taskId: newTask("builder"),
    });
    toast(`Builder ${name} is ready`);
    $("#builder-name").value = "";
    $("#builder-platforms").value = "";
  } finally {
    btn.disabled = false;
    btn.textContent = "Create";
    loadBuilders();
  }
};
