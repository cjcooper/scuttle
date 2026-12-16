# Docker Desktop feature gap

Features Docker Desktop has that Scuttle does not, as of Scuttle 0.1.13 (December 2026). Docker
Desktop changes often, so this list is a starting point, not a complete inventory.

Status: ☐ not started · ◐ in progress · ☑ done · ✗ out of scope

## Priority 1: daily development work

| Status | Feature | Docker Desktop | Scuttle today | Notes |
|---|---|---|---|---|
| ☑ | **Volumes view** | List, inspect, delete and prune volumes; see size and which containers use them | Only `-v` in the Run form; volumes are wiped only by `colima delete --data` | Listing from `docker system df -v` (sizes and link counts); users from `docker container ls --format {{.Mounts}}` |
| ☑ | Volume file browser, export/import/clone | Browse a volume's files; export it to a tarball, import or clone it | **Browse** (shell with the volume mounted), **Export…**, **Import…**, **Clone…** | Helper containers use `alpine`, pulled on first use |
| ☑ | **Container logs for every container** | Searchable, filterable log view with timestamps, from the container list | **Logs** on every container row, the Resources container page and compose stacks; windows stay open when the logs end | Search: **Pop out ↗** reopens the log in Terminal/iTerm2, where ⌘F searches (chosen over vendoring xterm's search addon). **Timestamps** in container and compose log windows restarts the log with `--timestamps`; new log windows remember it |
| ☑ | **Container file browser** | Browse files inside a container; copy in and out (`docker cp`) | **Files** on each container: browse, download, upload | Listing needs a running container with `ls`; no in-place editing or delete yet |
| ☑ | **Image push and tag** | Push to a registry, add tags | **Push…** on each image: tag and/or push, with ECR profile and SSO handling; recorded in History | |
| ☑ | **Registry sign-in** | `docker login` from the UI; Docker Hub sign-in | **Images ▸ Registries**: list, sign in (`--password-stdin`), sign out | Docker Hub *account* features (repos, Hub search) are separate, under Priority 2 |
| ☑ | **Networks** | Not in the GUI either, as far as I know; worth having in an engine UI | — | **Containers ▸ Networks**: list, create, remove, prune, connect and disconnect containers |

## Priority 2: images and builds

| Status | Feature | Docker Desktop | Scuttle today | Notes |
|---|---|---|---|---|
| ☑ | Image layers and history | Per-layer size and the Dockerfile command behind it | Click an image's name: details (platform, digest, entrypoint, env, labels) and its layers | Metadata-only (0 B) entries are hidden unless asked for |
| ☑ | Image save/load | Export an image to a tarball, load one | **Save…** in the image details, **Save selected…** and **Load…** on the image list | Saving by name keeps the tags |
| ☑ | Docker Hub search, remote repos and tags | Search Hub; browse remote tags | **Find images…** next to Pull: search Docker Hub (`docker search`), then a repository's tags with platforms, size and push date; Pull or Use. Other registries (GHCR, Quay, ECR, private): tags from the registry API with docker's credentials; ECR adds dates and sizes via `aws ecr describe-images` | No signed-in Docker Hub account views (your private Hub repos, orgs); ECR untested here |
| ☑ | Vulnerability scanning (Docker Scout) | CVEs, SBOM, base-image advice | **Scan** in the image details: `docker scout cves` when the plugin is installed, otherwise Trivy in a throwaway container (asks first). **Packages**: the SBOM as a filterable table, saved as CycloneDX JSON. **Base image advice** with Scout | Policy evaluation needs a Docker organization, so it's left out |
| ☑ | Builds history | Past builds with timings, cache use and logs | **Images ▸ Builds**: status, steps, cache use, duration; logs and details in a window; delete or clear | Needs buildx 0.23 or later (`docker buildx history`); shows the engine builder's records |
| ☑ | Builder management | `docker buildx` builders, multi-platform builders, Build Cloud | **Images ▸ Builds**: list; create a `docker-container`, `remote` or Build Cloud (`cloud`) builder; remove; **Use** as the default (`buildx use`); pick one in **Build** | Build Cloud is untested here (needs a paid Docker account) |
| ☑ | `docker commit` / container export | Turn a container into an image or tarball | **Commit…** and **Export…** on a container's detail page (Resources) | |

## Priority 3: platform and app behaviour

| Status | Feature | Docker Desktop | Scuttle today | Notes |
|---|---|---|---|---|
| ☑ | Kubernetes UI | One-click cluster, reset, context switcher | **Runtime ▸ Kubernetes**: Colima k3s start/stop/reset/delete; kubectl contexts with **Use** (confirms, warns on production-looking names) | Podman and Docker contexts: context switching only |
| ☑ | Proxy settings | HTTP/HTTPS proxy for the engine | Colima profile settings ▸ **Proxy**: daemon `proxies`, optionally mirrored into the VM environment | Colima only; Podman machines take proxies from their own config. No proxy injected into containers (`~/.docker/config.json` `proxies`) |
| ☑ | Resource Saver (idle shutdown) | Stops the VM after N idle minutes | **Runtime ▸ When idle**: stop the VM after 5–60 minutes with no running containers and no build in progress | Off by default; VM-managing providers only |
| ☑ | Notifications | Pull/build finished, container failed | Tasks finished in the background; containers that exit with an error or OOM | `tauri-plugin-notification`; a `docker events` watcher follows the selected engine |
| ☐ | Auto-update | Built in | Homebrew only | Tauri updater plugin; needs a signing key and a place to host the update manifest, so it waits on a decision |
| ☑ | Troubleshoot page | Diagnostics bundle, factory reset, clean/purge data | **Runtime ▸ Troubleshoot**: a diagnostics report to review, copy or save, and **Reset Scuttle…** (preferences, presets, and optionally history, compose registrations and the login item); resetting or purging a VM stays in the Colima **Data** tab | Scuttle's reset leaves VMs and their data alone by design |
| ☑ | Docker Debug | Shell into slim images without a shell | **Debug** on a running container's page, and offered when Shell finds no shell: an Alpine toolbox (`apk add` for more tools) sharing its processes and network, starting in its filesystem (`/proc/1/root`). Stopped containers: a throwaway snapshot (`container commit`) run with busybox tools mounted, removed when the window closes. Images: **Debug** in the image details, the same way without the snapshot | Snapshots and images get busybox only (Alpine's tools need musl), so no package installs there |
| ☑ | Docker Model Runner UI | Pull and run models | **Runtime ▸ AI models** (Colima): list, pull, chat in the terminal, serve an OpenAI-compatible API and open its web UI, set up or update the runner | Needs a krunkit VM; untested here (the dev VM is vz) |
| ✗ | Extensions marketplace | | | Large surface; no plan |
| ✗ | Dev Environments, Docker Init | | | |
| ✗ | Ask Gordon (AI assistant) | | | |
| ✗ | Enterprise admin (ECI, Settings Management, sign-in enforcement, Registry Access Management) | | | |

## Where Scuttle already goes further

- Several providers (Colima, Podman, Docker contexts) with per-profile VM configuration
- Run presets and paste-a-`docker run` form
- History with run again and edit
- Registered compose stacks with start-with-app and on-quit behaviour
- ECR and AWS SSO handling
- Sleep and battery policies
- Per-compose-project resource graphs
