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

/** The builder that is the engine itself: buildx names it after the
 *  context, or `default` when Scuttle reaches the engine via DOCKER_HOST. */
const engineBuilder = () => (status?.providerId === "docker-context" ? status.profile : "default");

/** Builders a build can use: reachable, and either the engine's own or one
 *  that isn't another engine (docker-driver builders are other contexts). */
const usableBuilders = () => builders.filter((b) => !b.error && (b.name === engineBuilder() || b.driver !== "docker"));

async function useBuilder(b) {
  const where = status?.providerId === "docker-context"
    ? `every docker build on the ${status.profile} context, in your terminal too`
    : "builds Scuttle runs on this engine (terminal builds aren't affected unless they use the same DOCKER_HOST)";
  const what = b.name === engineBuilder() ? "the engine's own builder" : `builder ${b.name}`;
  if (!(await confirmAction(`Make ${what} the default for ${where}?`, "Default builder", "Use"))) return;
  try {
    await call("use_builder", { name: b.name });
    toast(`Builds now use ${b.name === engineBuilder() ? "this engine" : b.name} by default`);
    $("#build-builder").dataset.touched = "";
  } finally {
    loadBuilders();
  }
}

function renderBuilders() {
  $("#builders-body").replaceChildren(
    ...builders.map((b) => {
      const node = b.nodes?.[0] ?? {};
      const status = b.error ? "error" : (node.status || "unknown");
      const name = el("span", {}, b.name,
        b.name === engineBuilder() ? el("span", { className: "hint" }, " (this engine)") : "",
        b.current ? el("span", { className: "badge running builder-default", title: "docker build uses it when no builder is named" }, "default") : "");
      const actions = [];
      if (!b.current && usableBuilders().includes(b)) {
        const use = el("button", { className: "small secondary", title: `docker buildx use ${b.name}` }, "Use");
        use.onclick = () => useBuilder(b);
        actions.push(use);
      }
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

/** The Build form's builder menu: the engine's builder by name (so a
 *  different default never takes over), then the others. Starts on the
 *  default builder until the user picks one. */
function fillBuilderChoices() {
  const sel = $("#build-builder");
  const usable = usableBuilders();
  if (!usable.length) return; // keep the plain "This engine" (docker build)
  const keep = sel.dataset.touched ? sel.value : (usable.find((b) => b.current)?.name ?? engineBuilder());
  const engine = engineBuilder();
  sel.replaceChildren(
    el("option", { value: engine }, "This engine"),
    ...usable.filter((b) => b.name !== engine).map((b) => el("option", { value: b.name }, `${b.name} (${b.driver})`)));
  sel.value = [...sel.options].some((o) => o.value === keep) ? keep : engine;
}
$("#build-builder").addEventListener("change", (e) => (e.target.dataset.touched = "1"));

function refreshBuilderChoices() {
  if (engineUp()) loadBuilders();
}

const DRIVER_HINTS = {
  "docker-container": "Runs BuildKit in a container on this engine; it can build several platforms at once and export cache. Pick it under <b>Build ▸ Builder</b>.",
  remote: "Connects to a BuildKit daemon you already run, at a <code>tcp://</code> or <code>unix://</code> address.",
  cloud: "Builds on Docker Build Cloud (a paid Docker service). Sign in to Docker Hub under <b>Registries</b> first; buildx names the builder <code>cloud-org-builder</code>.",
};
function builderDriverChanged() {
  const d = $("#builder-driver").value;
  $("#builder-name").hidden = d === "cloud";
  $("#builder-platforms").hidden = d === "cloud";
  $("#builder-endpoint").hidden = d === "docker-container";
  $("#builder-endpoint").placeholder = d === "cloud" ? "org/builder (from Build Cloud)" : "tcp://buildkit.local:1234";
  $("#builder-hint").innerHTML = DRIVER_HINTS[d];
}
$("#builder-driver").addEventListener("change", builderDriverChanged);
builderDriverChanged();

$("#builders-refresh").onclick = loadBuilders;
$("#builder-form").onsubmit = async (e) => {
  e.preventDefault();
  const btn = $("#builder-create");
  const cloud = $("#builder-driver").value === "cloud";
  const name = cloud ? $("#builder-endpoint").value.trim() : $("#builder-name").value.trim();
  if (!name) return (cloud ? $("#builder-endpoint") : $("#builder-name")).focus();
  btn.disabled = true;
  btn.textContent = "Creating…";
  toast($("#builder-driver").value === "docker-container" ? `Creating builder ${name}; the first start pulls BuildKit` : `Connecting builder ${name}…`);
  try {
    await call("create_builder", {
      name,
      driver: $("#builder-driver").value,
      platforms: $("#builder-platforms").value.trim(),
      endpoint: $("#builder-endpoint").value.trim() || null,
      taskId: newTask("builder"),
    });
    toast(`Builder ${name} is ready`);
    $("#builder-name").value = "";
    $("#builder-platforms").value = "";
    $("#builder-endpoint").value = "";
  } finally {
    btn.disabled = false;
    btn.textContent = "Create";
    loadBuilders();
  }
};
