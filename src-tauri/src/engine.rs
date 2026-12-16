//! Docker-compatible engine operations, driven through the `docker` CLI.
//!
//! Every runtime (Colima, Podman machine, Docker Desktop, OrbStack, Rancher
//! Desktop, ...) exposes a Docker-API socket, so a single client works for all
//! of them. A provider only needs to say *where* the engine is via
//! [`EngineTarget`].

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use crate::error::{AppError, Result};
use crate::process::{self, LineSink};

/// How to reach a Docker-API endpoint.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineTarget {
    /// Explicit `DOCKER_HOST`, e.g. `unix:///Users/me/.colima/default/docker.sock`.
    pub host: Option<String>,
    /// A named `docker context`.
    pub context: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "PascalCase"))]
pub struct ImageInfo {
    #[serde(rename(deserialize = "ID"))]
    pub id: String,
    pub repository: String,
    pub tag: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub created_since: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub containers: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "PascalCase"))]
pub struct ContainerInfo {
    #[serde(rename(deserialize = "ID"))]
    pub id: String,
    pub names: String,
    pub image: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub ports: String,
    #[serde(default)]
    pub running_for: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "PascalCase"))]
pub struct DiskUsage {
    #[serde(rename(deserialize = "Type"))]
    pub kind: String,
    #[serde(default)]
    pub total_count: String,
    #[serde(default)]
    pub active: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub reclaimable: String,
}

/// One row of `docker image history`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "PascalCase"))]
pub struct ImageLayer {
    #[serde(rename(deserialize = "ID"), default)]
    pub id: String,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub created_since: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub comment: String,
    /// `created_by` as a Dockerfile instruction (see [`layer_instruction`]).
    #[serde(skip_deserializing)]
    pub instruction: String,
}

/// Turn a history `CreatedBy` into the Dockerfile line behind it:
/// `/bin/sh -c #(nop)  CMD ["x"]` → `CMD ["x"]`, `/bin/sh -c apt-get …` →
/// `RUN apt-get …`, and BuildKit's `RUN |2 A=1 B=2 /bin/sh -c …  # buildkit`
/// → `RUN …`.
pub fn layer_instruction(created_by: &str) -> String {
    let mut s = created_by.trim();
    s = s.strip_suffix("# buildkit").map(str::trim_end).unwrap_or(s);
    const NOP: &str = "/bin/sh -c #(nop)";
    if let Some(i) = s.find(NOP) {
        return s[i + NOP.len()..].trim().to_string();
    }
    let run = s.strip_prefix("RUN ").map(str::trim_start);
    let body = run.unwrap_or(s);
    // Build args used by the step: `|N K=V … ` before the shell.
    let body = match body.strip_prefix('|') {
        Some(rest) => rest.find("/bin/sh -c ").map(|i| &rest[i..]).unwrap_or(body),
        None => body,
    };
    match body.strip_prefix("/bin/sh -c ") {
        Some(cmd) => format!("RUN {}", cmd.trim()),
        None if run.is_some() => format!("RUN {body}"),
        None => body.to_string(),
    }
}

/// A volume, from `docker system df -v` (with size and link count) or, when
/// that fails, `docker volume ls` (where both are `N/A`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "PascalCase"))]
pub struct VolumeInfo {
    pub name: String,
    #[serde(default)]
    pub driver: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub mountpoint: String,
    /// `k=v,k2=v2`, as the CLI formats them.
    #[serde(default)]
    pub labels: String,
    #[serde(default)]
    pub size: String,
    /// Number of containers using the volume (`N/A` from `volume ls`).
    #[serde(default)]
    pub links: String,
    /// Names of the containers (running or not) that mount it.
    #[serde(default, skip_deserializing)]
    pub containers: Vec<String>,
    /// The compose project that created it, from its labels.
    #[serde(default, skip_deserializing)]
    pub project: Option<String>,
}

impl VolumeInfo {
    /// The value of one label, e.g. `com.docker.compose.project`.
    pub fn label(&self, key: &str) -> Option<&str> {
        self.labels
            .split(',')
            .filter_map(|kv| kv.split_once('='))
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v)
    }
}

/// Image for the throwaway containers that export, import and clone
/// volumes: small, with `tar` and `cp -a`.
pub const VOLUME_HELPER_IMAGE: &str = "alpine";

/// Volume transfers can move a lot of data.
const VOLUME_TRANSFER_TIMEOUT: Duration = Duration::from_secs(3600);

/// Which containers mount each volume, from lines of
/// `{{.Names}}\t{{.Mounts}}` (mounts are volume names or host paths).
fn volume_users(lines: &str) -> std::collections::HashMap<String, Vec<String>> {
    let mut users: std::collections::HashMap<String, Vec<String>> = Default::default();
    for line in lines.lines() {
        let Some((name, mounts)) = line.split_once('\t') else {
            continue;
        };
        for m in mounts.split(',').map(str::trim).filter(|m| !m.is_empty()) {
            if !m.starts_with('/') {
                users
                    .entry(m.to_string())
                    .or_default()
                    .push(name.to_string());
            }
        }
    }
    users
}

/// A network, from `docker network inspect`.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkInfo {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub scope: String,
    pub internal: bool,
    /// `bridge`, `host` and `none`: the engine's own, which can't be removed.
    pub builtin: bool,
    /// `subnet` or `subnet via gateway`, one per IPAM config.
    pub subnets: Vec<String>,
    /// The compose project that created it, from its labels.
    pub project: Option<String>,
    /// Running containers attached to it (stopped ones aren't listed).
    pub containers: Vec<NetworkEndpoint>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkEndpoint {
    pub name: String,
    pub ipv4: String,
}

/// The engine's predefined networks.
const BUILTIN_NETWORKS: [&str; 3] = ["bridge", "host", "none"];

/// Networks from the JSON array `docker network inspect` prints.
fn parse_networks(json: &str) -> Result<Vec<NetworkInfo>> {
    let list: Vec<serde_json::Value> = serde_json::from_str(json.trim())?;
    let s = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
    let mut out: Vec<NetworkInfo> = list
        .iter()
        .map(|n| {
            let name = s(&n["Name"]);
            let subnets = n["IPAM"]["Config"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| {
                    let subnet = c["Subnet"].as_str().filter(|x| !x.is_empty())?;
                    Some(match c["Gateway"].as_str().filter(|g| !g.is_empty()) {
                        Some(g) => format!("{subnet} via {g}"),
                        None => subnet.to_string(),
                    })
                })
                .collect();
            let mut containers: Vec<NetworkEndpoint> = n["Containers"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(id, c)| NetworkEndpoint {
                    name: c["Name"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| id.chars().take(12).collect()),
                    ipv4: s(&c["IPv4Address"]),
                })
                .collect();
            containers.sort_by(|a, b| a.name.cmp(&b.name));
            NetworkInfo {
                id: s(&n["Id"]),
                builtin: BUILTIN_NETWORKS.contains(&name.as_str()),
                name,
                driver: s(&n["Driver"]),
                scope: s(&n["Scope"]),
                internal: n["Internal"].as_bool().unwrap_or(false),
                subnets,
                project: n["Labels"]["com.docker.compose.project"]
                    .as_str()
                    .map(str::to_string),
                containers,
            }
        })
        .collect();
    out.sort_by(|a, b| (!a.builtin, &a.name).cmp(&(!b.builtin, &b.name)));
    Ok(out)
}

/// Options for `docker network create`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NetworkRequest {
    pub name: String,
    pub driver: Option<String>,
    pub subnet: Option<String>,
    pub gateway: Option<String>,
    pub internal: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildRequest {
    /// Build context directory.
    pub context: String,
    /// Dockerfile path; relative paths are resolved by docker against the CWD,
    /// so the UI sends absolute paths.
    pub dockerfile: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub platform: Option<String>,
    pub target: Option<String>,
    #[serde(default)]
    pub build_args: Vec<String>,
    #[serde(default)]
    pub no_cache: bool,
    #[serde(default)]
    pub pull: bool,
    /// A `docker buildx` builder, such as the engine's own (`default`, or the
    /// context's name). None runs plain `docker build`, which uses buildx's
    /// current builder.
    #[serde(default)]
    pub builder: Option<String>,
    /// Push the result instead of loading it into the engine's image store.
    #[serde(default)]
    pub push: bool,
}

/// A record from `docker buildx history ls`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase"))]
pub struct BuildRecord {
    /// `builder/node/id`, as buildx reports it.
    #[serde(rename(deserialize = "ref"), default)]
    pub reference: String,
    /// The record ID (the last part of `reference`), which the history
    /// commands accept against the current builder.
    #[serde(skip_deserializing)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub total_steps: u32,
    #[serde(default)]
    pub completed_steps: u32,
    #[serde(default)]
    pub cached_steps: u32,
}

/// A builder from `docker buildx ls`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "PascalCase"))]
pub struct Builder {
    pub name: String,
    #[serde(default)]
    pub driver: String,
    #[serde(default)]
    pub current: bool,
    #[serde(rename(deserialize = "Err"), default)]
    pub error: Option<String>,
    #[serde(default)]
    pub nodes: Vec<BuilderNode>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "PascalCase"))]
pub struct BuilderNode {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub platforms: Vec<String>,
    #[serde(default)]
    pub version: String,
    #[serde(rename(deserialize = "Err"), default)]
    pub error: Option<String>,
}

/// Parse `buildx history ls --format json` (one record per line).
pub fn parse_build_records(out: &str) -> Result<Vec<BuildRecord>> {
    out.lines()
        .map(str::trim)
        .filter(|l| l.starts_with('{'))
        .map(|l| {
            let mut r: BuildRecord = serde_json::from_str(l)?;
            r.id = r
                .reference
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_string();
            Ok(r)
        })
        .collect()
}

/// Builder names buildx accepts for `create --name`.
/// `docker buildx create` arguments. `docker-container` (BuildKit in a
/// container here) and `remote` (an existing BuildKit at `endpoint`, e.g.
/// `tcp://host:1234`) take a name; `cloud` takes Docker Build Cloud's
/// `org/builder` as `endpoint` and buildx names it `cloud-org-builder`.
pub fn create_builder_args(
    name: &str,
    driver: &str,
    platforms: &str,
    endpoint: &str,
) -> Result<Vec<String>> {
    let (name, endpoint, platforms) = (name.trim(), endpoint.trim(), platforms.trim());
    let driver = match driver.trim() {
        "" => "docker-container",
        d @ ("docker-container" | "remote" | "cloud") => d,
        _ => return Err(AppError::msg("unknown builder driver")),
    };
    let mut args: Vec<String> = vec!["buildx".into(), "create".into()];
    if driver == "cloud" {
        let ok = endpoint
            .split_once('/')
            .is_some_and(|(org, b)| valid_builder_name(org) && valid_builder_name(b));
        if !ok {
            return Err(AppError::msg(
                "Enter the Build Cloud builder as org/builder (from Docker Build Cloud's settings)",
            ));
        }
        args.extend(["--driver".into(), "cloud".into(), endpoint.into()]);
    } else {
        if !valid_builder_name(name) {
            return Err(AppError::msg(
                "Builder names use letters, digits, '-', '_' and '.'",
            ));
        }
        args.extend([
            "--name".into(),
            name.into(),
            "--driver".into(),
            driver.into(),
        ]);
        if !platforms.is_empty() {
            args.extend(["--platform".into(), platforms.into()]);
        }
        if driver == "remote" {
            let scheme_ok = ["tcp://", "unix://", "docker-container://", "kube-pod://"]
                .iter()
                .any(|s| endpoint.starts_with(s));
            if !scheme_ok || endpoint.contains(char::is_whitespace) {
                return Err(AppError::msg(
                    "Enter the BuildKit address, e.g. tcp://buildkit.local:1234",
                ));
            }
            args.push(endpoint.into());
        }
    }
    // Start it now, so problems show here rather than on the first build.
    args.push("--bootstrap".into());
    Ok(args)
}

fn valid_builder_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
    Remove,
}

fn non_empty(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

pub struct Docker {
    target: EngineTarget,
    /// Extra environment for docker processes (e.g. `AWS_PROFILE` for ECR
    /// credential helpers).
    extra_env: Vec<(String, String)>,
}

impl Docker {
    pub fn new(target: EngineTarget) -> Self {
        Self {
            target,
            extra_env: Vec::new(),
        }
    }

    /// Run docker with `AWS_PROFILE` set (for ECR credential helpers).
    pub fn with_aws_profile(mut self, profile: Option<&str>) -> Self {
        if let Some(p) = profile.map(str::trim).filter(|p| !p.is_empty()) {
            self.extra_env.push(("AWS_PROFILE".into(), p.into()));
        }
        self
    }

    /// Global CLI args that select the target (`--context NAME`).
    pub fn global_args(&self) -> Vec<String> {
        match (&self.target.host, &self.target.context) {
            (None, Some(ctx)) => vec!["--context".into(), ctx.clone()],
            _ => Vec::new(),
        }
    }

    /// Environment for docker processes: the target (`DOCKER_HOST`) plus
    /// any extras such as `AWS_PROFILE`.
    pub fn env(&self) -> Vec<(String, String)> {
        self.target
            .host
            .iter()
            .map(|h| ("DOCKER_HOST".to_string(), h.clone()))
            .chain(self.extra_env.iter().cloned())
            .collect()
    }

    /// A docker command against this engine, for callers that need their
    /// own working directory, environment or stdio.
    pub fn cli(&self, args: &[&str]) -> Result<tokio::process::Command> {
        self.command(args)
    }

    /// Whether `image` is present locally (so running it won't pull).
    pub async fn image_exists(&self, image: &str) -> bool {
        self.run(
            &["image", "inspect", "--format", "{{.Id}}", image],
            Duration::from_secs(10),
        )
        .await
        .is_ok()
    }

    fn command(&self, args: &[&str]) -> Result<tokio::process::Command> {
        let mut cmd = process::command("docker")?;
        // Never let an inherited environment override the selected target.
        cmd.env_remove("DOCKER_HOST").env_remove("DOCKER_CONTEXT");
        cmd.envs(self.env());
        cmd.args(self.global_args());
        cmd.args(args);
        Ok(cmd)
    }

    pub async fn force_remove(&self, container: &str) -> Result<()> {
        self.run(
            &["container", "rm", "--force", container],
            Duration::from_secs(30),
        )
        .await
        .map(|_| ())
    }

    /// Whether `container` is running.
    pub async fn is_running(&self, container: &str) -> Result<bool> {
        let out = self
            .run(
                &[
                    "container",
                    "inspect",
                    "--format",
                    "{{.State.Running}}",
                    container,
                ],
                process::QUICK,
            )
            .await?;
        Ok(out.trim() == "true")
    }

    /// Fill the debug tools volume from busybox (pulling it if needed), once.
    pub async fn prepare_debug_tools(&self) -> Result<()> {
        let mount = format!("{DEBUG_TOOLS_VOLUME}:/t");
        self.run(
            &[
                "container",
                "run",
                "--rm",
                "--volume",
                &mount,
                DEBUG_TOOLS_IMAGE,
                "sh",
                "-c",
                DEBUG_TOOLS_SCRIPT,
            ],
            Duration::from_secs(300),
        )
        .await
        .map(|_| ())
    }

    async fn run(&self, args: &[&str], timeout: Duration) -> Result<String> {
        process::output(self.command(args)?, timeout).await
    }

    async fn json_lines<T: DeserializeOwned>(&self, args: &[&str]) -> Result<Vec<T>> {
        let out = self.run(args, process::QUICK).await?;
        out.lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| serde_json::from_str(l).map_err(AppError::from))
            .collect()
    }

    pub async fn server_version(&self) -> Result<String> {
        let v = self
            .run(
                &["version", "--format", "{{.Server.Version}}"],
                Duration::from_secs(5),
            )
            .await?;
        Ok(v.trim().to_string())
    }

    pub async fn images(&self) -> Result<Vec<ImageInfo>> {
        self.json_lines(&["image", "ls", "--format", "{{json .}}"])
            .await
    }

    pub async fn containers(&self) -> Result<Vec<ContainerInfo>> {
        self.json_lines(&["container", "ls", "--all", "--format", "{{json .}}"])
            .await
    }

    pub async fn disk_usage(&self) -> Result<Vec<DiskUsage>> {
        self.json_lines(&["system", "df", "--format", "{{json .}}"])
            .await
    }

    pub async fn remove_images(&self, ids: &[String], force: bool) -> Result<String> {
        if ids.is_empty() {
            return Ok(String::new());
        }
        let mut args = vec!["image", "rm"];
        if force {
            args.push("--force");
        }
        args.extend(ids.iter().map(String::as_str));
        self.run(&args, Duration::from_secs(120)).await
    }

    /// `all = false` removes dangling images only; `true` removes every image
    /// not used by a container.
    pub async fn prune_images(&self, all: bool) -> Result<String> {
        let mut args = vec!["image", "prune", "--force"];
        if all {
            args.push("--all");
        }
        self.run(&args, Duration::from_secs(300)).await
    }

    /// Every volume, with its size where the engine reports one and the
    /// containers that mount it.
    pub async fn volumes(&self) -> Result<Vec<VolumeInfo>> {
        // `system df -v` measures each volume, so allow it longer.
        let mut vols: Vec<VolumeInfo> = match self
            .run(
                &["system", "df", "--verbose", "--format", "{{json .Volumes}}"],
                Duration::from_secs(60),
            )
            .await
            .ok()
            .and_then(|out| serde_json::from_str::<Option<Vec<VolumeInfo>>>(out.trim()).ok())
        {
            Some(v) => v.unwrap_or_default(),
            None => {
                self.json_lines(&["volume", "ls", "--format", "{{json .}}"])
                    .await?
            }
        };
        let mounts = self
            .run(
                &[
                    "container",
                    "ls",
                    "--all",
                    "--no-trunc",
                    "--format",
                    "{{.Names}}\t{{.Mounts}}",
                ],
                process::QUICK,
            )
            .await
            .unwrap_or_default();
        let mut users = volume_users(&mounts);
        for v in &mut vols {
            v.containers = users.remove(&v.name).unwrap_or_default();
            v.project = v.label("com.docker.compose.project").map(str::to_string);
        }
        vols.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(vols)
    }

    pub async fn create_volume(&self, name: &str, driver: Option<&str>) -> Result<String> {
        let mut args = vec!["volume", "create"];
        if let Some(d) = driver.map(str::trim).filter(|d| !d.is_empty()) {
            args.extend(["--driver", d]);
        }
        let name = name.trim();
        if !name.is_empty() {
            args.push(name);
        }
        Ok(self
            .run(&args, Duration::from_secs(30))
            .await?
            .trim()
            .to_string())
    }

    pub async fn volume_exists(&self, name: &str) -> bool {
        self.run(
            &["volume", "inspect", "--format", "{{.Name}}", name],
            Duration::from_secs(10),
        )
        .await
        .is_ok()
    }

    /// Run a throwaway helper container with no network; its stdout/stdin
    /// are the given files. Returns stderr's text on failure.
    async fn volume_helper(
        &self,
        args: &[&str],
        stdin: Option<std::fs::File>,
        stdout: Option<std::fs::File>,
    ) -> Result<()> {
        let mut argv = vec!["container", "run", "--rm", "--network", "none"];
        if stdin.is_some() {
            argv.push("--interactive");
        }
        argv.extend(args);
        let mut cmd = self.command(&argv)?;
        cmd.stdin(stdin.map_or_else(Stdio::null, Stdio::from))
            .stdout(stdout.map_or_else(Stdio::null, Stdio::from))
            .stderr(Stdio::piped());
        let child = cmd.spawn()?;
        let out = tokio::time::timeout(VOLUME_TRANSFER_TIMEOUT, child.wait_with_output())
            .await
            .map_err(|_| AppError::msg("timed out after an hour"))??;
        if out.status.success() {
            Ok(())
        } else {
            Err(AppError::msg(
                String::from_utf8_lossy(&out.stderr).trim().to_string(),
            ))
        }
    }

    /// Write volume `name`'s contents to `file` as a gzipped tar.
    pub async fn export_volume(&self, name: &str, file: &Path) -> Result<()> {
        let mount = format!("{name}:/v:ro");
        let out = std::fs::File::create(file)?;
        let result = self
            .volume_helper(
                &[
                    "-v",
                    &mount,
                    VOLUME_HELPER_IMAGE,
                    "tar",
                    "-czf",
                    "-",
                    "-C",
                    "/v",
                    ".",
                ],
                None,
                Some(out),
            )
            .await;
        if result.is_err() {
            let _ = std::fs::remove_file(file);
        }
        result
    }

    /// Unpack a gzipped tar into volume `name`, creating it if needed.
    /// `replace` empties the volume first; otherwise files are merged.
    pub async fn import_volume(&self, name: &str, file: &Path, replace: bool) -> Result<()> {
        let mount = format!("{name}:/v");
        let input = std::fs::File::open(file)?;
        let script = if replace {
            "find /v -mindepth 1 -delete && tar -xzf - -C /v"
        } else {
            "tar -xzf - -C /v"
        };
        self.volume_helper(
            &["-v", &mount, VOLUME_HELPER_IMAGE, "sh", "-c", script],
            Some(input),
            None,
        )
        .await
    }

    /// Copy volume `source` into a new volume `target`, keeping owners and
    /// modes.
    pub async fn clone_volume(&self, source: &str, target: &str) -> Result<()> {
        let target = target.trim();
        if target.is_empty() {
            return Err(AppError::msg("Enter a name for the copy"));
        }
        if self.volume_exists(target).await {
            return Err(AppError::msg(format!(
                "a volume named {target} already exists"
            )));
        }
        let from = format!("{source}:/from:ro");
        let to = format!("{target}:/to");
        self.volume_helper(
            &[
                "-v",
                &from,
                "-v",
                &to,
                VOLUME_HELPER_IMAGE,
                "cp",
                "-a",
                "/from/.",
                "/to/",
            ],
            None,
            None,
        )
        .await
    }

    pub async fn remove_volumes(&self, names: &[String], force: bool) -> Result<String> {
        if names.is_empty() {
            return Ok(String::new());
        }
        let mut args = vec!["volume", "rm"];
        if force {
            args.push("--force");
        }
        args.extend(names.iter().map(String::as_str));
        self.run(&args, Duration::from_secs(120)).await
    }

    /// `all = false` removes unused anonymous volumes; `true` removes every
    /// unused volume, named ones too.
    pub async fn prune_volumes(&self, all: bool) -> Result<String> {
        let timeout = Duration::from_secs(300);
        if !all {
            return self.run(&["volume", "prune", "--force"], timeout).await;
        }
        match self
            .run(&["volume", "prune", "--force", "--all"], timeout)
            .await
        {
            // Podman has no `--all`: its prune already removes every unused volume.
            Err(e) if e.to_string().contains("unknown flag") => {
                self.run(&["volume", "prune", "--force"], timeout).await
            }
            r => r,
        }
    }

    pub async fn networks(&self) -> Result<Vec<NetworkInfo>> {
        let ids = self
            .run(&["network", "ls", "--quiet", "--no-trunc"], process::QUICK)
            .await?;
        let mut args = vec!["network", "inspect"];
        args.extend(ids.lines().map(str::trim).filter(|l| !l.is_empty()));
        if args.len() == 2 {
            return Ok(Vec::new());
        }
        parse_networks(&self.run(&args, process::QUICK).await?)
    }

    pub async fn create_network(&self, req: &NetworkRequest) -> Result<String> {
        let name = req.name.trim();
        if name.is_empty() {
            return Err(AppError::msg("Enter a network name"));
        }
        let mut args = vec!["network", "create"];
        if let Some(d) = non_empty(&req.driver) {
            args.extend(["--driver", d]);
        }
        if let Some(s) = non_empty(&req.subnet) {
            args.extend(["--subnet", s]);
        }
        if let Some(g) = non_empty(&req.gateway) {
            args.extend(["--gateway", g]);
        }
        if req.internal {
            args.push("--internal");
        }
        args.push(name);
        Ok(self
            .run(&args, Duration::from_secs(30))
            .await?
            .trim()
            .to_string())
    }

    pub async fn remove_networks(&self, names: &[String]) -> Result<String> {
        if names.is_empty() {
            return Ok(String::new());
        }
        let mut args = vec!["network", "rm"];
        args.extend(names.iter().map(String::as_str));
        self.run(&args, Duration::from_secs(60)).await
    }

    /// Remove every custom network no container uses.
    pub async fn prune_networks(&self) -> Result<String> {
        self.run(&["network", "prune", "--force"], Duration::from_secs(120))
            .await
    }

    /// Connect a container to a network, or disconnect it.
    pub async fn network_connect(
        &self,
        network: &str,
        container: &str,
        connect: bool,
    ) -> Result<()> {
        let verb = if connect { "connect" } else { "disconnect" };
        self.run(
            &["network", verb, network, container],
            Duration::from_secs(30),
        )
        .await
        .map(|_| ())
    }

    pub async fn prune_build_cache(&self, all: bool) -> Result<String> {
        let mut args = vec!["builder", "prune", "--force"];
        if all {
            args.push("--all");
        }
        self.run(&args, Duration::from_secs(300)).await
    }

    pub async fn container_action(&self, id: &str, action: ContainerAction) -> Result<()> {
        let args: &[&str] = match action {
            ContainerAction::Start => &["container", "start", id],
            ContainerAction::Stop => &["container", "stop", id],
            ContainerAction::Restart => &["container", "restart", id],
            ContainerAction::Remove => &["container", "rm", "--force", id],
        };
        self.run(args, Duration::from_secs(60)).await.map(|_| ())
    }

    /// `docker container <verb> ID...` for several containers at once.
    async fn container_batch(&self, verb: &str, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut args = vec!["container", verb];
        args.extend(ids.iter().map(String::as_str));
        self.run(&args, Duration::from_secs(60)).await.map(|_| ())
    }

    /// Freeze containers' processes (cgroup freezer); `unpause` thaws them.
    pub async fn pause(&self, ids: &[String]) -> Result<()> {
        self.container_batch("pause", ids).await
    }

    pub async fn unpause(&self, ids: &[String]) -> Result<()> {
        self.container_batch("unpause", ids).await
    }

    pub async fn start(&self, ids: &[String]) -> Result<()> {
        self.container_batch("start", ids).await
    }

    pub async fn build(&self, req: &BuildRequest, sink: LineSink) -> Result<()> {
        let builder = non_empty(&req.builder);
        let mut args: Vec<String> = if builder.is_some() || req.push {
            vec!["buildx".into(), "build".into(), "--progress=plain".into()]
        } else {
            vec!["build".into(), "--progress=plain".into()]
        };
        if let Some(b) = builder {
            args.extend(["--builder".into(), b.into()]);
        }
        if req.push {
            args.push("--push".into());
        } else if builder.is_some() {
            // Other drivers keep the result in the builder's cache unless asked.
            args.push("--load".into());
        }
        if let Some(f) = non_empty(&req.dockerfile) {
            args.extend(["--file".into(), f.into()]);
        }
        for t in req.tags.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
            args.extend(["--tag".into(), t.into()]);
        }
        if let Some(p) = non_empty(&req.platform) {
            args.extend(["--platform".into(), p.into()]);
        }
        if let Some(t) = non_empty(&req.target) {
            args.extend(["--target".into(), t.into()]);
        }
        for a in req
            .build_args
            .iter()
            .map(|a| a.trim())
            .filter(|a| !a.is_empty())
        {
            args.extend(["--build-arg".into(), a.into()]);
        }
        if req.no_cache {
            args.push("--no-cache".into());
        }
        if req.pull {
            args.push("--pull".into());
        }
        args.push(req.context.clone());

        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        sink(&format!("$ docker {}", argv.join(" ")));
        let mut cmd = self.command(&argv)?;
        cmd.current_dir(&req.context);
        process::stream(cmd, sink).await
    }

    pub async fn pull(&self, image: &str, sink: LineSink) -> Result<()> {
        sink(&format!("$ docker pull {image}"));
        process::stream(self.command(&["pull", image])?, sink).await
    }

    pub async fn push(&self, image: &str, sink: LineSink) -> Result<()> {
        sink(&format!("$ docker push {image}"));
        process::stream(self.command(&["push", image])?, sink).await
    }

    /// `docker image tag SOURCE TARGET`: another name for the same image.
    pub async fn tag(&self, source: &str, target: &str) -> Result<()> {
        self.run(&["image", "tag", source, target], Duration::from_secs(30))
            .await
            .map(|_| ())
    }

    /// Recent builds on the engine's builder, newest first.
    pub async fn build_history(&self) -> Result<Vec<BuildRecord>> {
        let out = self
            .run(
                &["buildx", "history", "ls", "--no-trunc", "--format", "json"],
                process::QUICK,
            )
            .await?;
        parse_build_records(&out)
    }

    /// `docker buildx history rm ID...`, or every record with `all`.
    pub async fn remove_build_records(&self, ids: &[String], all: bool) -> Result<()> {
        let mut args = vec!["buildx", "history", "rm"];
        if all {
            args.push("--all");
        } else if ids.is_empty() {
            return Ok(());
        } else {
            args.extend(ids.iter().map(String::as_str));
        }
        self.run(&args, process::QUICK).await.map(|_| ())
    }

    /// Every builder buildx knows. Builders for other contexts may report
    /// errors when their engine is stopped; that is shown, not raised.
    pub async fn builders(&self) -> Result<Vec<Builder>> {
        self.json_lines(&["buildx", "ls", "--timeout", "5s", "--format", "json"])
            .await
    }

    /// `docker buildx create`: a builder on this engine, e.g. a
    /// `docker-container` one for multi-platform builds and cache export.
    pub async fn create_builder(
        &self,
        name: &str,
        driver: &str,
        platforms: &str,
        endpoint: &str,
        sink: LineSink,
    ) -> Result<()> {
        let args = create_builder_args(name, driver, platforms, endpoint)?;
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        sink(&format!("$ docker {}", argv.join(" ")));
        process::stream(self.command(&argv)?, sink).await
    }

    /// `docker buildx use`: the builder `docker build` uses on this engine
    /// (keyed by `DOCKER_HOST`, or by the context with `--context`).
    pub async fn use_builder(&self, name: &str) -> Result<()> {
        if !valid_builder_name(name) {
            return Err(AppError::msg("not a builder name"));
        }
        self.run(&["buildx", "use", name], process::QUICK)
            .await
            .map(|_| ())
    }

    pub async fn remove_builder(&self, name: &str) -> Result<()> {
        self.run(&["buildx", "rm", name], Duration::from_secs(120))
            .await
            .map(|_| ())
    }

    /// An image's layers, newest first, with the instruction behind each.
    pub async fn image_history(&self, image: &str) -> Result<Vec<ImageLayer>> {
        let mut layers: Vec<ImageLayer> = self
            .json_lines(&[
                "image",
                "history",
                "--no-trunc",
                "--format",
                "{{json .}}",
                image,
            ])
            .await?;
        for l in &mut layers {
            l.instruction = layer_instruction(&l.created_by);
        }
        Ok(layers)
    }

    /// `docker image inspect`, the first (only) object.
    pub async fn image_inspect(&self, image: &str) -> Result<serde_json::Value> {
        let out = self
            .run(&["image", "inspect", image], process::QUICK)
            .await?;
        let v: serde_json::Value = serde_json::from_str(&out)?;
        v.as_array()
            .and_then(|a| a.first().cloned())
            .ok_or_else(|| AppError::msg(format!("no such image: {image}")))
    }

    /// `docker image save -o FILE REF...`: one tarball, loadable with
    /// `docker load`. A partial file is removed on failure.
    pub async fn save_images(&self, refs: &[String], file: &Path) -> Result<()> {
        if refs.is_empty() {
            return Err(AppError::msg("Choose at least one image to save"));
        }
        let path = file.to_string_lossy();
        let mut args = vec!["image", "save", "-o", path.as_ref()];
        args.extend(refs.iter().map(String::as_str));
        let result = self.run(&args, VOLUME_TRANSFER_TIMEOUT).await.map(|_| ());
        if result.is_err() {
            let _ = std::fs::remove_file(file);
        }
        result
    }

    /// `docker image load -i FILE`, streaming the "Loaded image" lines.
    pub async fn load_images(&self, file: &Path, sink: LineSink) -> Result<()> {
        let path = file.to_string_lossy();
        sink(&format!("$ docker image load -i {}", shell_quote(&path)));
        process::stream(self.command(&["image", "load", "-i", path.as_ref()])?, sink).await
    }

    /// `docker container commit`: a new image from a container's filesystem.
    /// Returns the new image ID.
    pub async fn commit(&self, container: &str, image: &str, message: &str) -> Result<String> {
        let image = image.trim();
        if image.is_empty() {
            return Err(AppError::msg("Enter a name for the new image"));
        }
        let mut args = vec!["container", "commit"];
        let message = message.trim();
        if !message.is_empty() {
            args.extend(["--message", message]);
        }
        args.extend([container, image]);
        let id = self.run(&args, Duration::from_secs(600)).await?;
        Ok(id.trim().to_string())
    }

    /// `docker container export -o FILE`: the container's filesystem as a
    /// plain tar (no layers or metadata). A partial file is removed on failure.
    pub async fn export_container(&self, container: &str, file: &Path) -> Result<()> {
        let path = file.to_string_lossy();
        let result = self
            .run(
                &["container", "export", "-o", path.as_ref(), container],
                VOLUME_TRANSFER_TIMEOUT,
            )
            .await
            .map(|_| ());
        if result.is_err() {
            let _ = std::fs::remove_file(file);
        }
        result
    }

    /// Start a detached container; returns the new container id.
    pub async fn run_detached(&self, req: &RunRequest) -> Result<String> {
        let args = run_args(req)?;
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(self
            .run(&argv, Duration::from_secs(600))
            .await?
            .trim()
            .to_string())
    }

    /// A full shell command line (binary, target and args, quoted) for
    /// running docker in an external terminal.
    pub fn command_line(&self, args: &[String]) -> Result<String> {
        let bin =
            process::resolve("docker").ok_or_else(|| AppError::msg("`docker` was not found"))?;
        let mut words: Vec<String> = self
            .env()
            .iter()
            .map(|(k, v)| format!("{k}={}", shell_quote(v)))
            .collect();
        words.push(shell_quote(&bin.to_string_lossy()));
        if self.target.host.is_none() {
            if let Some(ctx) = &self.target.context {
                words.push("--context".into());
                words.push(shell_quote(ctx));
            }
        }
        words.extend(args.iter().map(|a| shell_quote(a)));
        Ok(words.join(" "))
    }
}

// ------------------------------------------------------------ run / exec

/// Options for `docker container run`, shared by the Run form, presets and
/// the quick "shell into image" action.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunRequest {
    pub image: String,
    pub name: Option<String>,
    /// `""` = image default, `"host"` = the host user's uid:gid, anything
    /// else is passed to `--user` verbatim (e.g. `root`, `1000:1000`).
    pub user: String,
    pub entrypoint: Option<String>,
    pub command: Vec<String>,
    pub ports: Vec<String>,
    pub env: Vec<String>,
    pub volumes: Vec<String>,
    pub workdir: Option<String>,
    pub platform: Option<String>,
    pub network: Option<String>,
    /// `-it` in a terminal window when true, otherwise `--detach`.
    pub interactive: bool,
    /// `--rm`
    pub remove: bool,
    /// Extra raw arguments inserted before the image.
    pub extra_args: Vec<String>,
    /// AWS profile for pulling from ECR (sets `AWS_PROFILE`, logs in if needed).
    pub aws_profile: Option<String>,
}

/// The toolbox image for debug shells.
/// The toolbox that joins a running container: Alpine, so `apk add` can
/// bring in anything busybox lacks (strace, curl, tcpdump…).
pub const DEBUG_IMAGE: &str = "alpine:latest";
/// Source of the static busybox mounted into snapshots and images (Alpine's
/// busybox needs musl, so it wouldn't run in most other images).
pub const DEBUG_TOOLS_IMAGE: &str = "busybox:latest";

/// A throwaway toolbox container that shares `container`'s processes and
/// network, with a shell in its filesystem (`/proc/1/root`). Works when the
/// image has no shell of its own; the container must be running.
pub fn debug_run_request(container: &str) -> RunRequest {
    let target = format!("container:{container}");
    // Docker names and IDs only use these; anything else is dropped so the
    // name is safe inside the script's single quotes.
    let name: String = container
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        .collect();
    let script = [
        format!("echo 'Debug shell for {name}: an Alpine toolbox sharing its processes and network.'"),
        "echo 'Its filesystem is at /proc/1/root, where you start; / is the toolbox (apk add installs more tools).'".into(),
        "cd /proc/1/root 2>/dev/null || echo 'Cannot open /proc/1/root; try ps, then ls /proc/PID/root.'".into(),
        format!(r"export PS1='debug:{name} \w # '"),
        "exec sh".into(),
    ]
    .join("; ");
    RunRequest {
        image: DEBUG_IMAGE.into(),
        command: vec!["sh".into(), "-c".into(), script],
        extra_args: vec![
            "--pid".into(),
            target.clone(),
            "--network".into(),
            target,
            // Lets root here read the target's /proc/1/root even when the
            // target runs as another user.
            "--cap-add".into(),
            "SYS_PTRACE".into(),
        ],
        interactive: true,
        remove: true,
        ..Default::default()
    }
}

/// Volume holding a static busybox and its applets (`bin/`), mounted into
/// snapshots of stopped containers that have no shell of their own.
pub const DEBUG_TOOLS_VOLUME: &str = "scuttle-debug-tools";
/// Where the tools volume is mounted in a debug snapshot.
const DEBUG_TOOLS_DIR: &str = "/.scuttle-debug";

/// Fills [`DEBUG_TOOLS_VOLUME`] (mounted at `/t`) from the busybox image,
/// once. The applet links are relative so they work wherever it's mounted.
const DEBUG_TOOLS_SCRIPT: &str = "test -x /t/bin/sh && exit 0; \
cp /bin/busybox /t/busybox && mkdir -p /t/bin && \
for a in $(/t/busybox --list); do ln -sf ../busybox \"/t/bin/$a\"; done";

/// The image name for a stopped container's debug snapshot.
pub fn debug_snapshot_image(container: &str) -> String {
    let id: String = container
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .take(32)
        .collect();
    format!("scuttle-debug:{id}")
}

/// A throwaway run of `snapshot` (a commit of a stopped container, or with
/// `from_image` an image as it is) with the busybox tools mounted read-only
/// and on `PATH` after the image's own, as root, starting in the image's
/// working directory.
pub fn debug_snapshot_request(snapshot: &str, name: &str, from_image: bool) -> RunRequest {
    let name: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        .collect();
    let script = [
        if from_image {
            format!("echo 'Debug shell for image {name}: a throwaway container with busybox tools.'")
        } else {
            format!("echo 'Debug shell for {name} (stopped): a snapshot of its filesystem, with busybox tools.'")
        },
        if from_image {
            "echo 'Changes here are thrown away when the window closes; the image is not changed.'".into()
        } else {
            "echo 'Changes here are thrown away when the window closes; the container is not changed.'".into()
        },
        format!("export PATH=\"${{PATH:-/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin}}:{DEBUG_TOOLS_DIR}/bin\""),
        format!(r"export PS1='debug:{name} \w # '"),
        format!("exec {DEBUG_TOOLS_DIR}/busybox sh"),
    ]
    .join("; ");
    RunRequest {
        image: snapshot.into(),
        command: vec!["sh".into(), "-c".into(), script],
        extra_args: vec![
            "--entrypoint".into(),
            format!("{DEBUG_TOOLS_DIR}/busybox"),
            "--user".into(),
            "0:0".into(),
            "--volume".into(),
            format!("{DEBUG_TOOLS_VOLUME}:{DEBUG_TOOLS_DIR}:ro"),
        ],
        interactive: true,
        remove: true,
        ..Default::default()
    }
}

/// Run `sh -c` with this to get bash when the image has it, else sh.
pub const AUTO_SHELL: &str =
    "if command -v bash >/dev/null 2>&1; then exec bash -l; else exec sh -l; fi";

/// Resolve a user spec into a `--user` value.
pub fn resolve_user(spec: &str) -> Result<Option<String>> {
    match spec.trim() {
        "" | "default" => Ok(None),
        "host" => host_user().map(Some),
        other => Ok(Some(other.to_string())),
    }
}

#[cfg(unix)]
fn host_user() -> Result<String> {
    let id = |flag: &str| -> Result<String> {
        let out = std::process::Command::new("id").arg(flag).output()?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    Ok(format!("{}:{}", id("-u")?, id("-g")?))
}

#[cfg(not(unix))]
fn host_user() -> Result<String> {
    Err(AppError::msg(
        "the host user option is only available on macOS and Linux",
    ))
}

/// `[entrypoint override, argv]` for an interactive shell. `"auto"`/empty
/// picks bash when present.
pub fn shell_argv(shell: &str) -> Vec<String> {
    match shell.trim() {
        "" | "auto" => vec!["sh".into(), "-c".into(), AUTO_SHELL.into()],
        s => vec![s.into()],
    }
}

/// A throwaway interactive container whose entrypoint is a shell, like
/// `docker run -it --rm --user root --entrypoint /bin/bash IMAGE`.
pub fn shell_run_request(image: &str, user: &str, shell: &str) -> RunRequest {
    let mut argv = shell_argv(shell).into_iter();
    RunRequest {
        image: image.into(),
        user: user.into(),
        entrypoint: argv.next(),
        command: argv.collect(),
        interactive: true,
        remove: true,
        ..Default::default()
    }
}

pub fn run_args(req: &RunRequest) -> Result<Vec<String>> {
    let image = req.image.trim();
    if image.is_empty() {
        return Err(AppError::msg("an image is required"));
    }
    let mut a: Vec<String> = vec!["container".into(), "run".into()];
    a.push(if req.interactive { "-it" } else { "--detach" }.into());
    if req.remove {
        a.push("--rm".into());
    }
    let mut opt = |flag: &str, v: &str| {
        let v = v.trim();
        if !v.is_empty() {
            a.push(flag.into());
            a.push(v.into());
        }
    };
    if let Some(n) = &req.name {
        opt("--name", n);
    }
    if let Some(u) = resolve_user(&req.user)? {
        opt("--user", &u);
    }
    if let Some(e) = &req.entrypoint {
        opt("--entrypoint", e);
    }
    if let Some(w) = &req.workdir {
        opt("--workdir", w);
    }
    if let Some(p) = &req.platform {
        opt("--platform", p);
    }
    if let Some(n) = &req.network {
        opt("--network", n);
    }
    for p in &req.ports {
        opt("--publish", p);
    }
    for e in &req.env {
        opt("--env", e);
    }
    for v in &req.volumes {
        opt("--volume", v);
    }
    a.extend(
        req.extra_args
            .iter()
            .filter(|s| !s.trim().is_empty())
            .cloned(),
    );
    a.push(image.into());
    a.extend(req.command.iter().cloned());
    Ok(a)
}

pub fn exec_args(container: &str, user: &str, shell: &str) -> Result<Vec<String>> {
    let mut a: Vec<String> = vec!["container".into(), "exec".into(), "-it".into()];
    if let Some(u) = resolve_user(user)? {
        a.push("--user".into());
        a.push(u);
    }
    a.push(container.into());
    a.extend(shell_argv(shell));
    Ok(a)
}

/// Quote a word for POSIX sh (or cmd.exe on Windows).
pub fn shell_quote(s: &str) -> String {
    if cfg!(windows) {
        if s.is_empty() || s.contains([' ', '\t', '"', '&', '|', '<', '>', '^']) {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    } else if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@%+,".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_docker_cli_json() {
        let img: ImageInfo = serde_json::from_str(r#"{"Containers":"1","CreatedAt":"2026-11-07 14:59:20 -0500 EST","CreatedSince":"2 hours ago","Digest":"<none>","ID":"d0788a934446","Repository":"remoter-rdptest","SharedSize":"N/A","Size":"836MB","Tag":"latest","UniqueSize":"N/A"}"#).unwrap();
        assert_eq!(
            (img.id.as_str(), img.size.as_str()),
            ("d0788a934446", "836MB")
        );

        let c: ContainerInfo = serde_json::from_str(r#"{"Command":"\"/start.sh\"","ID":"38809c71a3fd","Image":"e9506996b935","Names":"remoter-rdptest","Platform":{"architecture":"arm64","os":"linux"},"Ports":"0.0.0.0:13389->3389/tcp","RunningFor":"2 hours ago","State":"running","Status":"Up 2 hours"}"#).unwrap();
        assert_eq!(c.state, "running");

        let d: DiskUsage = serde_json::from_str(r#"{"Active":"4","Reclaimable":"2.474GB (44%)","Size":"5.587GB","TotalCount":"9","Type":"Images"}"#).unwrap();
        assert_eq!(d.kind, "Images");

        // Serialized for the UI in camelCase.
        let v = serde_json::to_value(&img).unwrap();
        assert_eq!(v["createdSince"], "2 hours ago");
    }

    #[test]
    fn parses_volumes_and_users() {
        let out = r#"[{"Availability":"N/A","Driver":"local","Group":"N/A","Labels":"com.docker.compose.project=dev,com.docker.compose.volume=db","Links":"1","Mountpoint":"/var/lib/docker/volumes/dev_db/_data","Name":"dev_db","Scope":"local","Size":"199.5MB","Status":"N/A"}]"#;
        let vols: Option<Vec<VolumeInfo>> = serde_json::from_str(out).unwrap();
        let v = &vols.unwrap()[0];
        assert_eq!(v.name, "dev_db");
        assert_eq!(v.size, "199.5MB");
        assert_eq!(v.links, "1");
        assert_eq!(v.label("com.docker.compose.project"), Some("dev"));
        assert_eq!(v.label("missing"), None);
        // An engine with no volumes prints `null`.
        let none: Option<Vec<VolumeInfo>> = serde_json::from_str("null").unwrap();
        assert!(none.is_none());

        let users =
            volume_users("dev-mysql-1\t/Users/me/seed.sql,dev_db\nweb\t\nworker\tdev_db,cache\n");
        assert_eq!(users["dev_db"], ["dev-mysql-1", "worker"]);
        assert_eq!(users["cache"], ["worker"]);
        assert!(!users.contains_key("/Users/me/seed.sql"));
    }

    #[test]
    fn layer_instructions() {
        assert_eq!(
            layer_instruction(r#"/bin/sh -c #(nop)  CMD ["bash"]"#),
            r#"CMD ["bash"]"#
        );
        assert_eq!(
            layer_instruction("/bin/sh -c apt-get update"),
            "RUN apt-get update"
        );
        assert_eq!(
            layer_instruction("RUN /bin/sh -c set -e;     echo hi # buildkit"),
            "RUN set -e;     echo hi"
        );
        assert_eq!(
            layer_instruction(
                "RUN |2 user=eg uid=1000 /bin/sh -c update-ca-trust extract # buildkit"
            ),
            "RUN update-ca-trust extract"
        );
        assert_eq!(
            layer_instruction("COPY app /opt/app # buildkit"),
            "COPY app /opt/app"
        );
        assert_eq!(layer_instruction("WORKDIR /opt"), "WORKDIR /opt");
        assert_eq!(
            layer_instruction("RUN echo exec-form"),
            "RUN echo exec-form"
        );
        assert_eq!(layer_instruction(""), "");
    }

    #[test]
    fn parses_build_records_and_builders() {
        let out = r#"{"cached_steps":2,"completed_at":"2026-12-12T09:57:40.66Z","completed_steps":9,"created_at":"2026-12-12T09:57:16.81Z","name":"node.dockerfile (ops_base)","ref":"default/default/hpgu3267dubmqxi3x4pmbpun4","status":"Completed","total_steps":9}
{"name":"running","ref":"default/default/abc","status":"Running"}
"#;
        let r = parse_build_records(out).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].id, "hpgu3267dubmqxi3x4pmbpun4");
        assert_eq!(r[0].cached_steps, 2);
        assert_eq!(r[1].completed_at, None);
        assert_eq!(r[1].total_steps, 0);

        let line = r#"{"Current":false,"Driver":"","Dynamic":false,"Err":"failed to connect","LastActivity":"0001-01-01T00:00:00Z","Name":"orbstack","Nodes":[{"Endpoint":"","Name":""}]}"#;
        let b: Builder = serde_json::from_str(line).unwrap();
        assert_eq!(b.error.as_deref(), Some("failed to connect"));
        let line = r#"{"Current":true,"Driver":"docker","Name":"colima","Nodes":[{"Endpoint":"colima","Name":"colima","Platforms":["linux/arm64","linux/amd64"],"Status":"running","Version":"v0.30.0"}]}"#;
        let b: Builder = serde_json::from_str(line).unwrap();
        assert!(b.current && b.error.is_none());
        assert_eq!(b.nodes[0].platforms.len(), 2);

        assert!(valid_builder_name("multi-arch_1.0"));
        assert!(!valid_builder_name("bad name"));
        assert!(!valid_builder_name(""));
        assert!(!valid_builder_name("-x"));
        let line = |n, d, p, e| create_builder_args(n, d, p, e).map(|a| a.join(" "));
        assert_eq!(
            line("multi", "", "linux/amd64,linux/arm64", "").unwrap(),
            "buildx create --name multi --driver docker-container --platform linux/amd64,linux/arm64 --bootstrap"
        );
        assert_eq!(
            line("bk", "remote", "", "tcp://10.0.0.5:1234").unwrap(),
            "buildx create --name bk --driver remote tcp://10.0.0.5:1234 --bootstrap"
        );
        assert!(line("bk", "remote", "", "http://x").is_err());
        assert_eq!(
            line("", "cloud", "ignored", "acme/fast").unwrap(),
            "buildx create --driver cloud acme/fast --bootstrap"
        );
        assert!(line("", "cloud", "", "acme").is_err());
        assert!(line("", "cloud", "", "-x/y").is_err());
        assert!(line("x", "kubernetes", "", "").is_err());
    }

    #[test]
    fn parses_image_history() {
        let line = r#"{"Comment":"buildkit.dockerfile.v0","CreatedAt":"2026-12-12T04:57:41-05:00","CreatedBy":"WORKDIR /app","CreatedSince":"2 days ago","ID":"<missing>","Size":"0B"}"#;
        let l: ImageLayer = serde_json::from_str(line).unwrap();
        assert_eq!(l.id, "<missing>");
        assert_eq!(l.size, "0B");
        assert_eq!(l.created_since, "2 days ago");
    }

    #[test]
    fn parses_networks() {
        let json = r#"[
          {"Name":"eg","Id":"abc","Driver":"bridge","Scope":"local","Internal":false,
           "IPAM":{"Config":[{"Subnet":"172.18.0.0/16","Gateway":"172.18.0.1"}]},
           "Containers":{"8045f6":{"Name":"db-1","IPv4Address":"172.18.0.2/16"}},
           "Labels":{"com.docker.compose.project":"eg_system"}},
          {"Name":"none","Id":"n","Driver":"null","Scope":"local","Internal":false,
           "IPAM":{"Config":[]},"Containers":{},"Labels":{}},
          {"Name":"iso","Id":"i","Driver":"bridge","Scope":"local","Internal":true,
           "IPAM":{"Config":[{"Subnet":"10.9.0.0/24"}]},"Containers":null,"Labels":null}
        ]"#;
        let n = parse_networks(json).unwrap();
        // Built-in networks first, then by name.
        assert_eq!(
            n.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(),
            ["none", "eg", "iso"]
        );
        assert!(n[0].builtin);
        assert_eq!(n[1].subnets, ["172.18.0.0/16 via 172.18.0.1"]);
        assert_eq!(n[1].project.as_deref(), Some("eg_system"));
        assert_eq!(n[1].containers[0].name, "db-1");
        assert_eq!(n[1].containers[0].ipv4, "172.18.0.2/16");
        assert!(n[2].internal);
        assert_eq!(n[2].subnets, ["10.9.0.0/24"]);
        assert!(n[2].containers.is_empty());
    }

    #[test]
    fn builds_image_shell_command() {
        let req = shell_run_request("example/php:APP-1", "root", "/bin/bash");
        assert_eq!(
            run_args(&req).unwrap().join(" "),
            "container run -it --rm --user root --entrypoint /bin/bash example/php:APP-1"
        );
        let auto = shell_run_request("alpine", "", "auto");
        let args = run_args(&auto).unwrap();
        assert_eq!(&args[2..6], ["-it", "--rm", "--entrypoint", "sh"]);
        assert_eq!(args[6], "alpine");
        assert_eq!(args[7], "-c");
    }

    #[test]
    fn exec_and_quoting() {
        assert_eq!(
            exec_args("web", "root", "/bin/bash").unwrap().join(" "),
            "container exec -it --user root web /bin/bash"
        );
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(
            shell_quote("unix:///x/docker.sock"),
            "unix:///x/docker.sock"
        );
    }

    /// Live smoke test against the local engine: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_engine() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            use crate::runtime::Provider;
            let p = crate::runtime::Colima;
            let profiles = p.profiles().await.unwrap();
            println!("profiles: {profiles:#?}");
            let d = Docker::new(p.engine_target("default").await.unwrap());
            println!("server {}", d.server_version().await.unwrap());
            let images = d.images().await.unwrap();
            println!("{} images", images.len());
            if let Some(i) = images.first() {
                for l in d.image_history(&i.id).await.unwrap() {
                    println!("  layer {:>8}  {:.100}", l.size, l.instruction);
                }
                let x = d.image_inspect(&i.id).await.unwrap();
                println!("  inspect: {} {}", x["Os"], x["Architecture"]);
            }
            for b in d.build_history().await.unwrap().iter().take(3) {
                println!(
                    "build {} {} {} {}/{}",
                    b.id, b.status, b.name, b.completed_steps, b.total_steps
                );
            }
            for b in d.builders().await.unwrap() {
                let p = b
                    .nodes
                    .first()
                    .map(|n| n.platforms.join(","))
                    .unwrap_or_default();
                println!(
                    "builder {} {} current={} err={:?} {p}",
                    b.name,
                    b.driver,
                    b.current,
                    b.error.as_deref().map(|e| &e[..e.len().min(40)])
                );
            }
            println!("{} containers", d.containers().await.unwrap().len());
            println!("{:?}", d.disk_usage().await.unwrap());
            for n in d.networks().await.unwrap() {
                println!(
                    "network {} {} builtin={} {:?} project={:?} {:?}",
                    n.name, n.driver, n.builtin, n.subnets, n.project, n.containers
                );
            }
            for v in d.volumes().await.unwrap() {
                println!(
                    "volume {} size={} links={} project={:?} used by {:?}",
                    v.name, v.size, v.links, v.project, v.containers
                );
            }
            let ctx = crate::runtime::DockerContext.profiles().await.unwrap();
            println!(
                "contexts: {:?}",
                ctx.iter().map(|c| &c.name).collect::<Vec<_>>()
            );
        });
    }
}
