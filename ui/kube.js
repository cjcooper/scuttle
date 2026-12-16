// Runtime ▸ Kubernetes: Colima's k3s cluster and kubectl contexts.

/** Names that look like production get a stronger warning before switching. */
const LOOKS_PRODUCTION = /(^|[^a-z])(prd|prod|production|live)([^a-z]|$)/i;

async function loadKube() {
  loadKubeColima();
  loadModels();
  try {
    renderContexts(await call("kube_contexts", {}, { quiet: true }));
  } catch (e) {
    const msg = /not found/i.test(String(e)) ? "kubectl isn't installed" : String(e);
    $("#kube-contexts").replaceChildren(el("tr", {}, el("td", { colSpan: 4, className: "empty" }, msg)));
  }
}

async function loadKubeColima() {
  const colima = status?.providerId === "colima" && status?.vmState === "running";
  $("#kube-colima").hidden = !colima;
  if (!colima) return;
  $("#kube-colima-state").textContent = "…";
  try {
    const on = await call("colima_kubernetes_status", { profile: status.profile }, { quiet: true });
    $("#kube-colima-state").textContent = on ? "running" : "stopped";
    $("#kube-start").disabled = on;
    $("#kube-stop").disabled = !on;
  } catch (e) {
    $("#kube-colima-state").textContent = String(e);
  }
}

function renderContexts(contexts) {
  $("#kube-contexts").replaceChildren(
    ...(contexts.length
      ? contexts.map((c) => {
          const actions = [];
          if (c.current) {
            actions.push(el("span", { className: "badge running" }, "current"));
          } else {
            const use = el("button", { className: "small secondary", title: `kubectl config use-context ${c.name}` }, "Use");
            use.onclick = () => useContext(c, contexts.find((x) => x.current));
            actions.push(use);
          }
          return el("tr", {},
            el("td", { className: "mono" }, c.name, LOOKS_PRODUCTION.test(c.name) ? el("span", { className: "badge error", title: "The name suggests a production cluster" }, "prod?") : ""),
            el("td", { className: "mono", title: c.cluster }, c.cluster.replace(/^arn:aws:eks:[^:]+:\d+:cluster\//, "")),
            el("td", { className: "mono" }, c.namespace || "default"),
            el("td", { className: "actions" }, ...actions));
        })
      : [el("tr", {}, el("td", { colSpan: 4, className: "empty" }, "No kubectl contexts"))])
  );
}

async function useContext(c, current) {
  const prod = LOOKS_PRODUCTION.test(c.name);
  const msg = `Switch kubectl to ${c.name}${current ? ` (from ${current.name})` : ""}?\n\n` +
    "This changes the current context for every terminal, script and tool on this Mac, not just Scuttle." +
    (prod ? `\n\n${c.name} looks like a production cluster: kubectl commands run anywhere will now act on it.` : "");
  if (!(await confirmAction(msg, prod ? "Switch to a production cluster?" : "Switch kubectl context", prod ? "Switch to production" : "Switch"))) return;
  try {
    await call("kube_use_context", { name: c.name });
    logActivity(`kubectl context: ${c.name}`);
    toast(`kubectl now uses ${c.name}`);
  } finally {
    loadKube();
  }
}

async function kubeAction(action) {
  const profile = status?.profile;
  if (!profile) return;
  const confirms = {
    reset: `Reset Colima's Kubernetes cluster for ${profile}? Every workload, service and setting in it is deleted and an empty cluster starts.`,
    delete: `Delete Colima's Kubernetes cluster for ${profile}? Every workload in it is lost.`,
  };
  if (confirms[action] && !(await confirmAction(confirms[action], `Kubernetes ${action}`, action === "reset" ? "Reset" : "Delete"))) return;
  const buttons = ["#kube-start", "#kube-stop", "#kube-reset", "#kube-delete"].map((id) => $(id));
  buttons.forEach((b) => (b.disabled = true));
  $("#activity").open = true;
  toast(`Kubernetes ${action}…`);
  try {
    await call("colima_kubernetes", { profile, action, taskId: newTask("kube") });
    toast(`Kubernetes ${action} done`);
  } finally {
    buttons.forEach((b) => (b.disabled = false));
    loadKube();
  }
}

for (const action of ["start", "stop", "reset", "delete"]) $(`#kube-${action}`).onclick = () => kubeAction(action);
$("#kube-refresh").onclick = loadKube;

// ------------------------------------------------------------------ models

async function loadModels() {
  const colima = status?.providerId === "colima" && status?.vmState === "running";
  $("#models-card").hidden = !colima;
  if (!colima) return;
  try {
    const list = await call("colima_models", { profile: status.profile }, { quiet: true });
    $("#models-unavailable").hidden = !list.unavailable;
    $("#models-unavailable").textContent = list.unavailable ?? "";
    $("#models-list").hidden = !!list.unavailable;
    $("#models-list").textContent = list.output.trim() || "No models pulled yet.";
    for (const id of ["#model-pull", "#model-run", "#model-serve", "#model-open"]) $(id).disabled = !!list.unavailable;
  } catch (e) {
    $("#models-unavailable").hidden = false;
    $("#models-unavailable").textContent = String(e);
  }
}

$("#models-refresh").onclick = loadModels;
$("#model-form").onsubmit = async (e) => {
  e.preventDefault();
  const model = $("#model-name").value.trim();
  if (!model) return $("#model-name").focus();
  const btn = $("#model-pull");
  btn.disabled = true;
  $("#activity").open = true;
  toast(`Pulling ${model}…`);
  try {
    await call("colima_model_pull", { profile: status.profile, model, taskId: newTask("model") });
    toast(`Pulled ${model}`);
  } finally {
    btn.disabled = false;
    loadModels();
  }
};
$("#model-run").onclick = () => {
  const model = $("#model-name").value.trim();
  if (!model) return $("#model-name").focus();
  call("colima_model_run", { profile: status.profile, model });
};

const modelPort = () => {
  const p = Number($("#model-port").value);
  return Number.isInteger(p) && p >= 1024 && p <= 65535 ? p : null;
};
function showEndpoint() {
  const p = modelPort();
  $("#model-endpoint").textContent = p ? `API: http://localhost:${p}/v1` : "Pick a port from 1024 to 65535";
}
$("#model-port").oninput = showEndpoint;
showEndpoint();
$("#model-serve").onclick = async () => {
  const port = modelPort();
  if (!port) return $("#model-port").focus();
  try {
    await call("colima_model_run", { profile: status.profile, model: $("#model-name").value.trim(), servePort: port });
    toast(`Serving on port ${port} in your terminal app; press Ctrl-C there to stop`);
  } catch { /* call showed the error */ }
};
$("#model-open").onclick = () => {
  const port = modelPort();
  if (port) window.__TAURI__.opener.openUrl(`http://localhost:${port}`);
};
$("#model-setup").onclick = async () => {
  const btn = $("#model-setup");
  btn.disabled = true;
  $("#activity").open = true;
  try {
    await call("colima_model_setup", { profile: status.profile, taskId: newTask("model") });
    toast("Model runner is set up");
  } finally {
    btn.disabled = false;
    loadModels();
  }
};
