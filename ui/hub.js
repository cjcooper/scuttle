// Docker Hub: search repositories and browse a repository's tags.

const hubDialog = $("#hub-dialog");
const hub = { repo: null, page: 1, tags: [], timer: null };

$("#hub-open").onclick = () => {
  const term = $("#pull-image").value.trim().replace(/:.*$/, "");
  hubDialog.showModal();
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
  hub.repo = name;
  hub.page = 1;
  hub.tags = [];
  $("#hub-repo").textContent = name;
  $("#hub-tag-filter").value = "";
  $("#hub-results-card").hidden = true;
  $("#hub-tags-card").hidden = false;
  await loadHubTags();
}

async function loadHubTags(more = false) {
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
  $("#hub-tags").replaceChildren(
    ...(hub.tags.length
      ? hub.tags.map((t) => {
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
  $("#hub-tags-foot").textContent = `Showing ${hub.tags.length} of ${hub.count ?? hub.tags.length} tags, most recently pushed first. Sizes are compressed, for one platform.`;
}

$("#hub-more").onclick = () => { hub.page += 1; loadHubTags(true); };
$("#hub-tag-filter").oninput = () => {
  clearTimeout(hub.timer);
  hub.timer = setTimeout(() => loadHubTags(), 350);
};
