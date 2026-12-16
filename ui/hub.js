// Find images: search Docker Hub and browse a repository's tags, on Docker
// Hub or any other registry (GHCR, ECR, Quay, a private registry…).

const hubDialog = $("#hub-dialog");
// `registry` is set while showing another registry's tags (all fetched at
// once and filtered here); otherwise tags come from the Hub API in pages.
const hub = { repo: null, page: 1, tags: [], timer: null, registry: null };

/** Docker's rule: a first path part with "." or ":" (or localhost) is a registry. */
const isOtherRegistry = (name) => {
  const first = name.split("/")[0];
  return name.includes("/") && (/[.:]/.test(first) || first === "localhost");
};
/** Drop a tag or digest: ghcr.io/org/app:1.2 → ghcr.io/org/app. */
const repoOf = (name) => name.replace(/@.*$/, "").replace(/:[^/]*$/, "");

$("#hub-open").onclick = () => {
  const typed = $("#pull-image").value.trim();
  hubDialog.showModal();
  if (typed && isOtherRegistry(typed)) {
    $("#hub-term").value = repoOf(typed);
    return openRegistryRepo(repoOf(typed));
  }
  const term = typed.replace(/:.*$/, "");
  if (term && !$("#hub-term").value) $("#hub-term").value = term;
  showHubResults();
  $("#hub-term").focus();
  $("#hub-term").select();
};
$("#hub-close").onclick = () => hubDialog.close();
$("#hub-back").onclick = showHubResults;

function showHubResults() {
  $("#hub-tags-card").hidden = true;
  $("#hub-results-card").hidden = false;
  if (!$("#hub-results").children.length) {
    $("#hub-results").replaceChildren(el("tr", {}, el("td", { colSpan: 4, className: "empty" }, "Search for an image")));
  }
}

$("#hub-form").onsubmit = async (e) => {
  e.preventDefault();
  const term = $("#hub-term").value.trim();
  if (!term) return;
  if (isOtherRegistry(term)) return openRegistryRepo(repoOf(term));
  // A full repository name (namespace/repo) goes straight to its tags.
  if (/^[a-z0-9._-]+\/[a-z0-9._-]+$/.test(term)) return openHubRepo(term);
  const btn = $("#hub-search");
  btn.disabled = true;
  $("#hub-results").replaceChildren(el("tr", {}, el("td", { colSpan: 4, className: "empty" }, "Searching…")));
  try {
    const repos = await call("hub_search", { term }, { quiet: true });
    renderHubResults(repos);
  } catch (err) {
    $("#hub-results").replaceChildren(el("tr", {}, el("td", { colSpan: 4, className: "empty" }, String(err))));
  } finally {
    btn.disabled = false;
    showHubResults();
  }
};

function renderHubResults(repos) {
  $("#hub-results").replaceChildren(
    ...(repos.length
      ? repos.map((r) => {
          const tags = el("button", { className: "small secondary" }, "Tags");
          tags.onclick = () => openHubRepo(r.name);
          const pull = el("button", { className: "small", title: `docker pull ${r.name}:latest` }, "Pull latest");
          pull.onclick = async () => { pull.disabled = true; await pullImage(`${r.name}:latest`); pull.disabled = false; };
          const name = el("button", { className: "link mono" }, r.name);
          name.onclick = () => openHubRepo(r.name);
          return el("tr", {},
            el("td", {}, name, r.isOfficial ? el("span", { className: "badge official" }, "official") : ""),
            el("td", {}, r.starCount.toLocaleString()),
            el("td", {}, r.description),
            el("td", { className: "actions" }, tags, pull));
        })
      : [el("tr", {}, el("td", { colSpan: 4, className: "empty" }, "No repositories found"))])
  );
}

async function openHubRepo(name) {
  hub.registry = null;
  hub.repo = name;
  hub.page = 1;
  hub.tags = [];
  $("#hub-repo").textContent = name;
  $("#hub-tag-filter").value = "";
  $("#hub-results-card").hidden = true;
  $("#hub-tags-card").hidden = false;
  await loadHubTags();
}

/** Another registry's tags: fetched whole, newest first where it can tell. */
async function openRegistryRepo(name) {
  hub.repo = name;
  hub.registry = { tags: [], source: "", truncated: false };
  hub.tags = [];
  $("#hub-repo").textContent = name;
  $("#hub-tag-filter").value = "";
  $("#hub-results-card").hidden = true;
  $("#hub-tags-card").hidden = false;
  $("#hub-more").hidden = true;
  $("#hub-tags-foot").textContent = "";
  $("#hub-tags").replaceChildren(el("tr", {}, el("td", { colSpan: 5, className: "empty" }, "Loading tags…")));
  // The Pull box's AWS profile, when it shows the same ECR registry.
  const pullRepo = repoOf($("#pull-image").value.trim());
  const awsProfileArg = pullRepo.split("/")[0] === name.split("/")[0] ? awsProfile("pull") : null;
  try {
    const result = await withAwsSignIn(() => invoke("registry_tags", { reference: name, awsProfile: awsProfileArg }));
    if (hub.repo !== name) return;
    hub.registry = result;
    renderHubTags();
  } catch (err) {
    if (hub.repo !== name) return;
    $("#hub-tags").replaceChildren(el("tr", {}, el("td", { colSpan: 5, className: "empty" }, String(err))));
  }
}

async function loadHubTags(more = false) {
  if (hub.registry) return renderHubTags();
  const repo = hub.repo;
  if (!more) {
    hub.page = 1;
    hub.tags = [];
    $("#hub-tags").replaceChildren(el("tr", {}, el("td", { colSpan: 5, className: "empty" }, "Loading tags…")));
  }
  $("#hub-more").disabled = true;
  try {
    const page = await call("hub_tags", { repository: repo, filter: $("#hub-tag-filter").value.trim() || null, page: hub.page }, { quiet: true });
    if (hub.repo !== repo) return;
    hub.tags.push(...page.tags);
    hub.count = page.count;
    $("#hub-more").hidden = !page.more;
    renderHubTags();
  } catch (err) {
    $("#hub-tags").replaceChildren(el("tr", {}, el("td", { colSpan: 5, className: "empty" }, String(err))));
    $("#hub-more").hidden = true;
    $("#hub-tags-foot").textContent = "";
  } finally {
    $("#hub-more").disabled = false;
  }
}

function renderHubTags() {
  const shortPlatform = (p) => p.replace(/^linux\//, "");
  const ref = (t) => `${hub.repo.replace(/^library\//, "")}:${t.name}`;
  const reg = hub.registry;
  let shown = hub.tags;
  if (reg) {
    const q = $("#hub-tag-filter").value.trim().toLowerCase();
    // Seconds since 1970 (older AWS CLI) or an ISO date.
    shown = reg.tags
      .filter((t) => !q || t.name.toLowerCase().includes(q))
      .map((t) => ({ name: t.name, platforms: [], size: t.size, lastUpdated: typeof t.pushed === "number" ? t.pushed * 1000 : t.pushed }));
  }
  $("#hub-tags").replaceChildren(
    ...(shown.length
      ? shown.map((t) => {
          const pull = el("button", { className: "small", title: `docker pull ${ref(t)}` }, "Pull");
          pull.onclick = async () => { pull.disabled = true; await pullImage(ref(t)); pull.disabled = false; };
          const use = el("button", { className: "small secondary", title: "Put this name in the Pull box" }, "Use");
          use.onclick = () => { $("#pull-image").value = ref(t); hubDialog.close(); $("#pull-image").focus(); };
          const pushed = t.lastUpdated ? new Date(t.lastUpdated) : null;
          return el("tr", {},
            el("td", { className: "mono" }, t.name),
            el("td", { className: "mono", title: t.platforms.join("\n") }, t.platforms.map(shortPlatform).join(", ") || "—"),
            el("td", {}, t.size != null ? bytes(t.size) : "—"),
            el("td", {}, pushed && !isNaN(pushed) ? pushed.toLocaleDateString() : "—"),
            el("td", { className: "actions" }, use, pull));
        })
      : [el("tr", {}, el("td", { colSpan: 5, className: "empty" }, "No tags"))])
  );
  if (reg) {
    const order = reg.source === "ecr" ? "most recently pushed first; sizes are compressed" : "newest-looking versions first (registries don't report dates)";
    $("#hub-tags-foot").textContent = `${shown.length} of ${reg.tags.length} tags${reg.truncated ? " (the registry has more)" : ""}, ${order}.`;
    return;
  }
  $("#hub-tags-foot").textContent = `Showing ${hub.tags.length} of ${hub.count ?? hub.tags.length} tags, most recently pushed first. Sizes are compressed, for one platform.`;
}

$("#hub-more").onclick = () => { hub.page += 1; loadHubTags(true); };
$("#hub-tag-filter").oninput = () => {
  if (hub.registry) return renderHubTags();
  clearTimeout(hub.timer);
  hub.timer = setTimeout(() => loadHubTags(), 350);
};
