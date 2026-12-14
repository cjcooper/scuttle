// Containers ▸ Networks: list with subnets and attached containers, create,
// remove, prune, and connect or disconnect containers. Shares helpers with
// app.js.

let networks = [];

async function loadNetworks() {
  const body = $("#networks-body");
  const empty = (msg) => body.replaceChildren(el("tr", {}, el("td", { colSpan: 6, className: "empty" }, msg)));
  if (!engineUp()) return empty("Engine not running");
  try {
    networks = await call("list_networks", undefined, { quiet: true });
  } catch (e) {
    networks = [];
    return empty(String(e));
  }
  renderNetworks();
}

function renderNetworks() {
  const body = $("#networks-body");
  const q = $("#networks-filter").value.trim().toLowerCase();
  const rows = networks.filter((n) =>
    !q || `${n.name} ${n.project ?? ""} ${n.driver} ${n.subnets.join(" ")} ${n.containers.map((c) => c.name).join(" ")}`.toLowerCase().includes(q));
  if (!rows.length) {
    return body.replaceChildren(el("tr", {}, el("td", { colSpan: 6, className: "empty" }, networks.length ? "No matches" : "No networks")));
  }
  body.replaceChildren(...rows.map((n) => {
    const name = el("td", { title: n.id }, n.name);
    if (n.builtin) name.append(" ", el("span", { className: "badge" }, "built-in"));
    if (n.internal) name.append(" ", el("span", { className: "badge" }, "internal"));
    return el("tr", {},
      name,
      el("td", {}, n.project ?? ""),
      el("td", {}, n.driver),
      el("td", { className: "mono" }, n.subnets.join(", ")),
      el("td", {}, ...(n.containers.length ? n.containers.map((c) => endpointChip(n, c)) : [el("span", { className: "hint" }, "none")])),
      el("td", { className: "actions" }, ...networkActions(n)));
  }));
}

function endpointChip(n, c) {
  const chip = el("span", { className: "chip" }, c.name, c.ipv4 ? el("span", { className: "ip" }, c.ipv4) : "");
  // host and none can't be left while the container runs.
  if (!["host", "none"].includes(n.name)) {
    const x = el("button", { className: "ghost", title: `docker network disconnect ${n.name} ${c.name}` }, "×");
    x.onclick = async () => {
      if (!(await confirmAction(`Disconnect ${c.name} from ${n.name}? It loses this network's address until it reconnects or is recreated.`, "Disconnect", "Disconnect"))) return;
      x.disabled = true;
      try {
        await call("network_connect", { network: n.name, container: c.name, connect: false });
        logActivity(`Disconnected ${c.name} from ${n.name}`);
      } finally {
        loadNetworks();
      }
    };
    chip.append(x);
  }
  return chip;
}

function networkActions(n) {
  if (n.builtin) return [];
  const connect = el("button", { className: "small secondary", title: "Attach a container to this network" }, "Connect…");
  connect.onclick = () => showConnect(n, connect);
  const del = el("button", { className: "small danger", title: `docker network rm ${n.name}` }, "Delete");
  del.disabled = n.containers.length > 0;
  if (del.disabled) del.title = "Disconnect or stop its containers first";
  del.onclick = async () => {
    if (!(await confirmAction(`Delete network ${n.name}?`, "Delete network", "Delete"))) return;
    del.disabled = true;
    try {
      await call("remove_networks", { names: [n.name] });
      logActivity(`Removed network ${n.name}`);
      toast(`Deleted ${n.name}`);
    } finally {
      loadNetworks();
    }
  };
  return [connect, del];
}

/** Swap the Connect… button for a container picker. */
async function showConnect(n, button) {
  let list = [];
  try {
    list = await call("list_containers");
  } catch {
    return;
  }
  const attached = new Set(n.containers.map((c) => c.name));
  const choices = list.map((c) => c.names).filter((name) => name && !attached.has(name)).sort();
  if (!choices.length) return toast("Every container is already on this network");
  const sel = el("select", {}, ...choices.map((c) => el("option", { value: c }, c)));
  const go = el("button", { className: "small" }, "Connect");
  const cancel = el("button", { className: "small ghost" }, "Cancel");
  const box = el("span", { className: "row" }, sel, go, cancel);
  button.replaceWith(box);
  cancel.onclick = renderNetworks;
  go.onclick = async () => {
    go.disabled = true;
    try {
      await call("network_connect", { network: n.name, container: sel.value, connect: true });
      logActivity(`Connected ${sel.value} to ${n.name}`);
      toast(`Connected ${sel.value} to ${n.name}`);
    } finally {
      loadNetworks();
    }
  };
}

$("#networks-filter").oninput = renderNetworks;
$("#networks-refresh").onclick = loadNetworks;
$("#networks-prune").onclick = async () => {
  const unused = networks.filter((n) => !n.builtin && !n.containers.length).map((n) => n.name);
  if (!unused.length) return toast("No unused networks");
  if (!(await confirmAction(
    `Remove every custom network no container uses?\n\nCandidates (no running containers):\n${unused.join("\n")}\n\nNetworks that stopped containers still use are kept.`,
    "Remove unused networks", "Remove"))) return;
  try {
    const out = await call("prune_networks");
    out.split("\n").filter(Boolean).forEach(logActivity);
    toast("Unused networks removed");
  } finally {
    loadNetworks();
  }
};

$("#network-form").onsubmit = async (e) => {
  e.preventDefault();
  const opt = (id) => $(id).value.trim() || null;
  const request = {
    name: $("#network-name").value.trim(),
    driver: opt("#network-driver"),
    subnet: opt("#network-subnet"),
    gateway: opt("#network-gateway"),
    internal: $("#network-internal").checked,
  };
  $("#network-create").disabled = true;
  try {
    await call("create_network", { request });
    logActivity(`Created network ${request.name}`);
    toast(`Created ${request.name}`);
    for (const id of ["#network-name", "#network-subnet", "#network-gateway"]) $(id).value = "";
  } finally {
    $("#network-create").disabled = false;
    loadNetworks();
  }
};
