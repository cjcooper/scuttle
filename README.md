# Scuttle

A menu bar app for controlling local container runtimes: start/stop the VM, clean up images, and build images. Built with Rust + [Tauri 2](https://tauri.app).

macOS + Colima is the first target. The design also supports other Docker Desktop replacements on other operating systems.

Scuttle was previously called **Container Desktop**. On first start it copies settings and history from the old app's config folder (`com.it-problems.container-desktop`). A release build also replaces the old "Container Desktop" login item with a "Scuttle" one.

## Features

- **Menu bar icon** (macOS) or system tray icon (Windows/Linux). A status badge shows the runtime state: ● running, ○ stopped, half-filled while starting or stopping, ⊖ when the engine is unreachable. The menu has:
  - Start / Stop / Restart
  - **Open Shell ▸** any running container
  - **Shell User ▸** Image Default / root / My User (uid:gid) / your custom user
  - **Run Preset ▸** your saved `docker run` presets
  - **Compose ▸** each registered stack with its status (● running, ◐ partly running, ○ stopped), and **Up / Stop / Restart / Down… / Logs**
  - Remove Dangling Images, Prune Build Cache, and Open Dashboard
- **Runtime**: pick a provider and profile, start, stop and restart it, and inspect every profile's CPU, memory and disk
- **Sleep** (Runtime page): what happens when the Mac sleeps, by default only on battery:
  - **Keep containers running** (default).
  - **Pause containers**: `docker pause` every running container when the display sleeps or the lid closes, so the VM idles; `docker unpause` on wake.
  - **Stop the VM**: pause when the display sleeps, stop the VM when the Mac sleeps, then on wake start it again along with the containers that were running. Providers without a VM pause instead.

  Wake only undoes what the app did; containers you paused yourself stay paused. Independently of this setting, the app stops polling while the Mac or its display sleeps, and polls every 60 s instead of 10 s on battery while the dashboard is hidden.
- **When idle, and notifications** (Runtime page): optionally stop the VM after 5–60 minutes with no running containers and no build in progress (off by default; like Docker Desktop's Resource Saver). Desktop notifications, on by default, when a pull, push, build, image load or VM action finishes while the dashboard isn't focused, and when a container exits with an error or runs out of memory (from `docker events`; shell windows and `--rm` containers are left out).
- **Kubernetes** (Runtime page): with Colima running, start, stop, reset or delete its k3s cluster (`colima kubernetes …`; reset and delete ask first). Below, every kubectl context with its cluster and namespace; **Use** runs `kubectl config use-context` after confirming, with a stronger warning for names that look like production. The list is read with a jsonpath over the kubeconfig's contexts only, so no credentials pass through the app.
- **AI models** (Runtime page, Colima): the models pulled with Colima's model runner (`colima model list`), **Pull** a model, **Chat in terminal** (`colima model run` in your terminal app), and **Serve** an OpenAI-compatible API (`colima model serve --port N`, in your terminal app until Ctrl-C) with **Open web UI** for its chat page. **Set up runner** installs or updates the runner (`colima model setup`). Colima needs a `krunkit` VM for this; on other VM types the card says so.
- **Troubleshoot** (Runtime page): **Collect diagnostics…** builds one plain-text report (macOS and provider versions, `colima status`, the profile's colima.yaml, the VM's recent log, `docker version`/`info`/`context ls`/`system df`/`buildx ls`, and the activity log) to read through, then copy or save. Home paths are shown as `~` and `env:` values in colima.yaml are hidden. **Reset Scuttle…** puts the app's own preferences back to their defaults and forgets run presets and ECR profile choices. You can also clear the command history, forget registered compose stacks (their files are kept) and turn off Open at login. VMs, containers, images and provider settings are never touched.
- **Images ▸ Local**: pull; list, filter and multi-select remove; remove dangling or all unused images; prune the build cache; view disk usage. Each image has **Delete** (removes that tag, or an untagged image by ID, after confirming; if a stopped container uses it, offers to force), **Shell**, which runs `docker run -it --rm --user <shell user> --entrypoint <shell> IMAGE` in your terminal, **Run…**, which prefills the Run form, and **Push…**, which tags the image with another name and/or pushes it, with streamed output. Push uses the same AWS profile and SSO sign-in handling as Pull for ECR, asks before pushing a bare name to Docker Hub, and is recorded in History with **Push again**. Click an image's name for its details (platform, digest, entrypoint and command, environment, labels) and its layers, each with its size and the Dockerfile instruction behind it; **Save…** there, or **Save selected…** on the list, runs `docker image save` to a `.tar`, and **Load…** loads one. **Scan** there lists known vulnerabilities with `docker scout cves` when Docker Scout is installed; otherwise it offers to run Trivy in a throwaway container (it pulls `aquasec/trivy`, mounts the engine's socket, and keeps its database in the `scuttle-trivy-cache` volume). **Packages** lists every package in the image (a CycloneDX SBOM from Trivy, which needs no vulnerability database) with type and license, filterable, and **Save SBOM…** writes the JSON. **Base image advice** (`docker scout recommendations`) appears when Scout is installed. **Debug** opens a throwaway container of the image as root with busybox tools mounted, for images without a shell. **Find images…** next to Pull searches Docker Hub and lists a repository's tags (platforms, size, when pushed), newest first, to pull or copy into the Pull box. Enter a repository on another registry (`ghcr.io/org/app`, `quay.io/…`, an ECR address, `localhost:5000/app`), or open it with one in the Pull box, for its tags. They come from the registry API, signed in with docker's saved credentials (a credential helper such as `ecr-login`, or config.json) or anonymously for public images, and sorted newest version first. For private ECR repositories `aws ecr describe-images` adds push dates and sizes, using the Pull box's or the last-used AWS profile.
- **Images ▸ Registries**: the registries docker has credentials for (from `~/.docker/config.json`), with the user and where the secret is kept (credential store, a helper such as `ecr-login`, or plain text in config.json). **Sign in** runs `docker login --password-stdin`, so the password or token goes to docker's credential store and is never saved by the app; **Sign out** runs `docker logout`. Neither needs the engine to be running.
- **Images ▸ Build**: build context and Dockerfile pickers, tags, platform, target stage, build args, no-cache and pull options, with streamed BuildKit output. Pick a **Builder** to build with `docker buildx build --builder …` (loaded into the engine afterwards), or **Push instead of load** to send the result straight to its registry. The menu starts on the default builder.
- **Images ▸ Builds**: the engine builder's build history (`docker buildx history`): status, steps and how many came from cache, duration, and when it ran, with **Logs** and **Details** (context, build args, materials) in a window, **Delete** and **Clear history**. Below it, the builders buildx knows, with their driver, status and platforms; create a builder or remove one. A builder can be BuildKit in a container on this engine (`docker-container`, for multi-platform builds and cache export), a BuildKit server you already run (`remote`, at a `tcp://` or `unix://` address), or Docker Build Cloud (`cloud`, given as `org/builder`; sign in to Docker Hub first). **Use** makes a builder the default (`docker buildx use`). With Colima or Podman, Scuttle reaches the engine through `DOCKER_HOST`, so the default applies to Scuttle's builds and not to your terminal's docker context. With a docker context it applies to that context everywhere.
- **Volumes**: every volume with its size, compose project and the containers that use it (from `docker system df -v`; engines that can't measure volumes show no size). Filter, or show unused ones only.
  - **Create** a volume, optionally named or with a driver.
  - **Delete** one or a multi-selection, after confirming; **Force** passes `--force`.
  - **Remove unused anonymous volumes** (`docker volume prune`) or **all unused volumes**, named ones too (`--all`), after confirming.
  - **Browse** opens a throwaway `alpine` shell with the volume mounted at `/volume`, with no network.
  - **Export…** saves the volume's files as a `.tar.gz`; **Import…** unpacks one into the volume, replacing or merging with its files; **Import file…** (next to Create) unpacks one into a new volume; **Clone…** copies the volume into a new one, keeping owners and modes. These run in throwaway `alpine` containers with no network, streaming through docker, so they work whichever host folders the VM mounts.
- **Compose**: register Docker Compose stacks with these settings:
  - a directory, `-f` files in order, project name, profiles, env files and extra environment;
  - **Set UID and GID to my user**, for compose files using `user: "$UID:$GID"`;
  - extra `up` arguments.

  Paste a command such as `dcc -f docker-compose.yml -f docker-compose/colima.yml up` and it fills the form. Your shell aliases are expanded, so `dcc` → `UID=$UID GID=$GID COMPOSE_DOCKER_CLI_BUILD=1 DOCKER_BUILDKIT=1 docker-compose`.

  Each stack offers **Up** (`up -d`), **Stop**, **Restart**, **Down**, a services list, and **Logs** (`compose logs -f` in a built-in terminal window).
  - **Start with app** brings a stack up once the engine is reachable, waiting for the provider if it is still starting, e.g. after a login launch.
  - **On quit** controls what happens to a running stack when the app quits: `stop` (default, like Ctrl-C on `up`), `down`, or leave running. This applies however the app quits: its Quit item, the Dock, or logging out. It is limited to 2 minutes.
- **Resources**: live CPU, memory, network and disk I/O graphs for running containers, sampled with `docker stats` about every 3 seconds while the page is open. The last 15 minutes are kept; you can view the last 1, 5 or 15. There are three levels:
  - **All containers**: totals against the VM's CPUs and memory, stacked by compose project (any project, registered or not) and standalone container, plus a table with sparklines.
  - **A compose project**: stacked per-service CPU and memory, network and disk totals, every service container (stopped ones too), and Up / Stop / Restart / Logs when the stack is registered.
  - **A container**: its own graphs including processes, a memory-limit line when one is set, and details from `docker inspect` (image, command, limits, restart policy, ports, networks, mounts, environment), with Shell, **Debug** (for images with no shell: a throwaway Alpine container, where `apk add` installs more tools, that shares the container's processes and network and starts in its filesystem at `/proc/1/root`; also offered when Shell finds no shell. For a stopped container, Debug commits a throwaway snapshot and runs it as root with busybox tools mounted read-only from the `scuttle-debug-tools` volume; the container itself is not changed, and the snapshot is removed when the window closes), Restart / Stop / Start, **Logs**, **Commit…** (`docker container commit` to a new image) and **Export…** (its filesystem as a `.tar`).

  Reach it from the sidebar, from **Stats** on a running container (Containers), or from **Stats** on a stack (Compose).
- **History**: every run, pull and shell the app starts, from the dashboard or the menu bar, with the exact docker command (including `AWS_PROFILE` for ECR).
  - Filter by text or kind; failed commands are marked.
  - **Run again**, **Edit** (opens it in the Run form), **Open shell**, **Pull**, **Copy** and remove.
  - Up to 500 entries, saved in `history.json` next to `settings.json`.
- **Pull without running**: **Pull image** in the Run form, **Pull** on each tagged image (to refresh it), and **Pull** on history entries. These pulls use the same AWS profile and sign-in handling as the Images ▸ Local Pull box.
- **Containers ▸ Containers**: list and filter; **Shell** (`docker exec -it`), **Logs** (`docker logs --follow` in a terminal window, for stopped containers too), start, stop, restart and remove. Log windows stay open when the logs end. **Timestamps** restarts the log with `--timestamps`, and new log windows keep your choice. To search a log, **Pop out ↗** reopens it in your terminal app, where ⌘F works.
  - **Files** opens a file browser starting in the container's working directory: click folders and symlinks to open them, or type a path. **Download…** copies a file or folder (or the current folder) to a folder you pick, and **Upload…** copies files into the current folder, both with `docker cp`. Listing runs `ls` in the container, so it needs a running container whose image has `ls`; copying works on stopped containers and distroless images too.
- **Containers ▸ Networks**: every network with its driver, subnets and gateway, compose project, and the running containers on it with their addresses. **Create** (driver, subnet, gateway, internal), **Delete** a network with no running containers, **Remove unused** (`docker network prune`), **Connect…** a container, and **×** on a container to disconnect it. The built-in `bridge`, `host` and `none` networks are listed but can't be changed.
- **Containers ▸ Run**: choose an image, then **Open a shell** (a terminal window) or **Run in background**. **Remove when stopped** follows the mode (on for shells, off for background) until you change it.
  - **+ Port**, **+ Variable** and **+ Folder** add one row each; folders have a Browse… button.
  - When the image is local, the ports it declares (`EXPOSE`) are offered as one-click **Publish on localhost:…** buttons. Ports below 1024 move up, e.g. 80 → 8080.
  - Name, user, entrypoint, command, working folder, platform, network and extra arguments are under **More options**, which shows how many are set.
  - Pasting a `docker run …` command into the Image field fills the whole form.
  - The command being built shows on one line with **Copy**. The **⋯** menu pulls the image, saves a preset (presets also appear in the menu bar), pastes a command, deletes the chosen preset or clears the form. **Start from** fills the form from a preset.
- **Colima settings** (Runtime ▸ **Configure…**, or **Configure** on a profile row, when the provider is Colima): a dialog to edit any profile's `colima.yaml`. You can edit it with a form, or directly in the **YAML** tab. **Save & Restart** applies the changes.
  - **Resources**: CPU and memory sliders capped at your Mac's limits; disk, which can only grow; root disk.
  - **Virtual machine**: arch, VM type, runtime and mount type (these four can only be set when a profile is created), CPU type, hostname, model runner, Rosetta, binfmt, nested virtualization, inotify.
  - **Kubernetes**: enable, version, k3s args, API port.
  - **Network**: shared or bridged mode, reachable IP, gateway, DNS resolvers and DNS hosts.
  - **Mounts**, VM **environment**, **Docker daemon.json**, **provision scripts**, and SSH and port-forwarder options.
  - **Proxy**: HTTP, HTTPS and no-proxy settings for the Docker daemon (`proxies` in daemon.json, used for pulls and pushes), optionally also set as `HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY` in the VM environment.
  - Settings the form doesn't know about are kept when saving.
  - **New profile…** creates and starts a VM with the chosen settings. **Delete profile…** can optionally delete its container data too.
  - **Data** tab:
    - disk used by each profile's VM and container data, with **Delete with data** (`colima delete --data`);
    - **Clear download cache** (`colima prune --all`);
    - **Delete everything**: every profile and its data, behind a typed `DELETE ALL` confirmation.
- **ECR images**: when `~/.docker/config.json` routes an image's registry to `docker-credential-ecr-login` (`credHelpers` or `credsStore`), Pull and Run show an **AWS profile** picker and docker runs with `AWS_PROFILE` set.
  - Before pulling, the app asks the helper for credentials. An expired SSO session then shows "AWS sign-in required for profile …" with **Sign in (SSO)** (`aws sso login`) and a retry, instead of docker's "no basic auth credentials". This works in shell windows too.
  - The last profile used is remembered per registry, and presets keep their profile.
  - Pasting `AWS_PROFILE=x docker run …` fills the picker.
- **About** window (app menu, or the tray): version, maker, the MIT license, and every third-party license.

Interactive sessions (Shell, interactive Run, presets) open in **built-in shell windows**. Each is an [xterm.js](https://xtermjs.org) terminal (vendored in `ui/vendor/xterm`) backed by a real PTY that runs `docker exec -it` / `docker run -it`. The pattern is the same as k8s-subduer's exec windows:
- One window per session.
- The header has quick **Default / root / Me / Custom** user and shell switches. Changing either reconnects as that user.
- **Reconnect**.
- **Pop out ↗** reopens the same command in Terminal/iTerm2.
- Typing `exit` closes the window. Failures stay on screen so you can read them.
- Closing the window of a throwaway (`--rm`) run force-removes its container.

At startup the app copies your login shell's environment, so `AWS_PROFILE` and credential helpers such as `docker-credential-ecr-login` work the same way they do from your own prompt.

**Open at login** (Runtime ▸ Startup, or **Open at Login** in the menu bar) registers the app with the OS: a LaunchAgent on macOS (tied to the app's bundle identifier, so System Settings › General › Login Items lists it as "Scuttle", not by the signing certificate's name), the Run registry key on Windows, an autostart `.desktop` file on Linux. When opened at login, the app stays in the menu bar and starts the selected Colima or Podman profile if it isn't running. Starting the profile can be switched off separately. Only one copy of the app runs at a time; opening it again shows the dashboard.

While any window is open (dashboard, a shell, About), the app has a Dock icon and a full menu bar menu. Closing the last window returns it to a menu-bar-only app. **⌘Q** (the app menu's **Close Scuttle**) closes the windows the same way and keeps the app running in the menu bar. To really quit, use **Quit Scuttle** in the menu bar menu.

A shell window's user and shell choices become the defaults for the next shell, and for the tray's **Shell User ▸** menu.

## Requirements

- Rust (stable) and the Tauri CLI: `cargo install tauri-cli --version "^2"`
- The `docker` CLI, used as the client for every engine
- A runtime, such as Colima (`brew install colima docker`)

## Run

```sh
cd src-tauri
cargo tauri dev         # run in development
cargo tauri build       # produce a .app / .dmg bundle
cargo test              # unit tests
cargo test -- --ignored --nocapture   # live smoke test against local Colima
../tools/check-ui.sh    # syntax-check each page's scripts together (shared globals)
```

The UI is plain HTML, CSS and JS in `ui/`. It uses Tauri's global API, so there is no Node build step.

Each system builds only its own bundles (`src-tauri/tauri.<os>.conf.json`): `.app` and `.dmg` on macOS, `.deb`, `.rpm` and `.AppImage` on Linux, and an NSIS `.exe` and `.msi` on Windows. `.github/workflows/build.yml` lints, tests and builds all three on GitHub's macOS, Ubuntu and Windows runners, and keeps the bundles as workflow artifacts. Those bundles, and a plain `cargo tauri build`, are unsigned; for a signed macOS release, see below.

### Code signing (macOS)

`cargo tauri build` makes an unsigned app, which Gatekeeper blocks on other Macs, and leaves the version alone. For a release to hand out, run:

```sh
tools/build-signed.sh                    # bump patch, sign, notarize, commit + tag
tools/build-signed.sh --minor            # or --major, or --version 1.2.3
tools/build-signed.sh --no-bump          # rebuild the current version, no commit
tools/build-signed.sh --no-notarize      # sign only, no bump (quick local check)
tools/build-signed.sh --no-clean         # skip `cargo clean --release` (faster rebuild)
```

The script:
- runs `cargo clean --release` first, so the release is built from scratch (debug builds are kept);
- signs with the hardened runtime using your Developer ID Application certificate;
- has Apple notarize the app and the dmg, and staples the tickets;
- checks the result with `codesign`, `stapler` and `spctl`.

Notarizing takes a few minutes per submission, and there are two (the app, then the dmg).

The version lives only in `[package]` in `src-tauri/Cargo.toml`. `tauri.conf.json` has none, so Tauri reads it from there. A bump needs a clean working tree. Once everything passes, the script commits `chore(release): v<version>` and tags `v<version>` (not pushed). If anything fails, the bump is reverted.

Never export `APPLE_SIGNING_IDENTITY` in your shell profile: `cargo tauri build` signs whenever it is set.

The release dmg is `src-tauri/target/release/bundle/dmg/Scuttle_<version>_aarch64.dmg` (Apple Silicon only; the script refuses to run on an Intel Mac), with `Scuttle_<version>_aarch64.dmg.sha256` next to it, hashed after stapling.

### Publishing (GitHub release + Homebrew)

This repo is its own Homebrew tap: the cask is [`Casks/scuttle.rb`](Casks/scuttle.rb), and it installs `https://github.com/cjcooper/scuttle/releases/download/v<version>/Scuttle_<version>_aarch64.dmg`. To install:

```sh
brew tap cjcooper/scuttle https://github.com/cjcooper/scuttle
brew install --cask cjcooper/scuttle/scuttle
```

(The URL is needed because the repo isn't named `homebrew-…`.)

To publish, on `main`:

```sh
tools/build-signed.sh                    # bump, sign, notarize, commit + tag
tools/publish-release.sh --dry-run       # optional: every check, nothing pushed
tools/publish-release.sh                 # push the tag, create the release, update the cask, push main
```

`publish-release.sh` needs `gh` logged in. It checks that a clean `main` has the tag `v<version>` in its history, with nothing built into the app changed since (only `tools/`, `Casks/`, `README.md` and `.github/` may change); that the dmg has the right name, matches its `.sha256`, and is notarized and stapled; and that it holds an arm64 `Scuttle.app` at that version. Then it pushes the tag, creates the release marked latest (the cask's livecheck follows the latest release) and downloads the asset again to verify its SHA-256. Only after that does it set `version` and `sha256` in the cask, commit it as `chore(cask): scuttle <version>` and push `main`, so the cask on `main` never names a release that isn't up yet. `--clobber` replaces the assets of a release that already exists; the cask gets the new dmg's `sha256` the same way.

Check a cask change with `brew audit --cask --strict cjcooper/scuttle/scuttle` (after `brew update`, or edit the tapped copy with `brew edit --cask`).

One-time setup:

1. **Certificate.** In Xcode → Settings → Accounts → (team) → Manage Certificates, add a **Developer ID Application** certificate, or create it at developer.apple.com → Certificates and import it. Only the Account Holder can create one. Check it's in the keychain: `security find-identity -v -p codesigning`. With more than one, set `APPLE_SIGNING_IDENTITY` to the full name.
2. **Notarization credentials**, either:
   - **API key** (recommended): App Store Connect → Users and Access → Integrations → App Store Connect API → Team Keys, create a key with the Developer role. Save `AuthKey_<KEY_ID>.p8` to `~/.appstoreconnect/private_keys/` and set:
     ```sh
     export APPLE_API_KEY=<KEY_ID> APPLE_API_ISSUER=<ISSUER_ID>
     ```
   - **Apple ID**: create an app-specific password at account.apple.com → Sign-In and Security, store it in the login keychain, and set:
     ```sh
     security add-generic-password -s scuttle-notarization -a <apple-id> -w
     export APPLE_ID=<apple-id> APPLE_TEAM_ID=<TEAM_ID>
     ```

   The same API key or app-specific password works for Subduer and Deployer. Only the keychain item name differs.

Making the dmg drives Finder with AppleScript, so the first run asks to let your terminal control Finder. If it fails with "Not authorized to send Apple events to Finder", allow it in System Settings → Privacy & Security → Automation.

If `cargo tauri build` fails with "Failed to create app Assets.car … Bad file descriptor": Tauri runs `actool` with stdin closed, which makes it fail and leaves Xcode's `ibtoold` daemon broken, so later `actool` runs fail too. `tools/build-signed.sh` works around it with an `actool` wrapper that supplies `/dev/null` as stdin. For a plain build, use the wrapper the script leaves in `src-tauri/target/actool-shim` and restart the daemon:

```sh
killall ibtoold; PATH="$PWD/src-tauri/target/actool-shim:$PATH" cargo tauri build
```

Never commit the `.p8` key or the password (`*.p8` and `private_keys/` are git-ignored).

## Architecture

```
src-tauri/src/
  process.rs        spawn CLIs with an augmented PATH (GUI apps don't get Homebrew's PATH)
  engine.rs         Docker-API operations via the docker CLI, targeted by DOCKER_HOST or --context
  runtime/
    mod.rs          Provider trait: profiles, start/stop/restart, engine_target
    colima.rs       Colima profiles (colima list/status/start/stop)
    podman.rs       podman machine (macOS/Windows/Linux)
    docker_context.rs  any docker context: Docker Desktop, OrbStack, Rancher Desktop, remote hosts
  compose.rs        registered compose stacks: autostart, actions, shutdown on quit, alias expansion
  login.rs          open at login (auto-launch LaunchAgent / Run key / .desktop) and starting the provider then
  history.rs        command history (history.json)
  colima_config.rs  read/validate/merge colima.yaml, create-profile flags
  aws.rs            ECR detection, AWS profiles, ECR login / SSO sign-in
  menu.rs           app menu (with About) and Dock-icon switching
  about.rs          About window (license + third-party notices)
  state.rs          selected provider/profile (persisted), busy tracking, status
  commands.rs       Tauri IPC commands + actions shared with the tray
  shell.rs          integrated shell windows: PTY (portable-pty) running docker exec/run -it, streamed to xterm.js
  terminal.rs       "Pop out" to Terminal / iTerm2 / platform terminal
  tray.rs           menu bar icon, dynamic menu (shells, presets, user switch), 10s poller
ui/                 dashboard (index.html, app.js, style.css), shell window (shell.html, shell.js)
```

Each runtime exposes a Docker-compatible API socket, so a provider only has to say where the engine is (`EngineTarget`) and, optionally, how to start and stop it. To add a runtime such as Rancher Desktop's `rdctl` or WSL, implement `runtime::Provider` and register it in `runtime::all()`.

The selection is saved to the app config directory as `settings.json`. On macOS that is `~/Library/Application Support/com.it-problems.scuttle/`.

## Next steps

- Colima start options (CPU, memory, disk, arch, VM type) and creating or deleting profiles
- Cancelling builds, plus a build history
- Volume and network cleanup (`system prune`)
- Rancher Desktop (`rdctl`) and Docker Desktop (`docker desktop start/stop`) lifecycle providers
- containerd/nerdctl support for Colima profiles that use the containerd runtime

## App icon

The icon comes in light and dark versions in the same family and palette as Subduer: a container in a control dial.
- **Light** is the default everywhere: Windows, Linux, and macOS before 26.
- **macOS 26+** uses `src-tauri/icons/AppIcon.icon` (Icon Composer), which switches between light, dark, clear and tinted itself.
- **Windows:** the window icon follows each window's light or dark appearance.
- **About window:** follows the system appearance.

All the icon files are generated by `src-tauri/icons/make_icon.py`; its docstring lists the commands to regenerate them.

## Third-party notices

`THIRD-PARTY-NOTICES.txt` is compiled into the About window. Regenerate it after changing dependencies:

```sh
cargo install cargo-about --features cli   # once
tools/third-party-notices.sh
```

## License

MIT, see [LICENSE](LICENSE). Copyright (c) 2026 it-problems.

Bundled third-party code: [xterm.js](https://github.com/xtermjs/xterm.js) and `@xterm/addon-fit` (MIT), in `ui/vendor/xterm` with their license.
