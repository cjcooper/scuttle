//! IPC commands for the dashboard, plus the shared actions the tray menu uses.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::aws::{self, EcrRegistry};
use crate::colima_config;
use crate::engine::{
    self, BuildRecord, BuildRequest, Builder, ContainerAction, ContainerInfo, DiskUsage, ImageInfo,
    ImageLayer, NetworkInfo, NetworkRequest, RunRequest, VolumeInfo,
};
use crate::error::Result;
use crate::history;
use crate::process::LineSink;
use crate::runtime::Profile;
use crate::runtime::Provider as _;
use crate::shell::{self, ShellOptions, ShellTarget};
use crate::state::{AppState, Preferences, RunPreset, Selection, Settings, Status};
use crate::terminal::{self, TerminalApp};
use crate::tray;

pub const EVENT_STATUS: &str = "status";
pub const EVENT_LOG: &str = "task-log";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LogLine<'a> {
    task_id: &'a str,
    line: &'a str,
}

/// A sink that forwards process output to the UI as `task-log` events.
pub fn log_sink(app: &AppHandle, task_id: &str) -> LineSink {
    let app = app.clone();
    let task_id = task_id.to_string();
    Arc::new(move |line: &str| {
        let _ = app.emit(
            EVENT_LOG,
            LogLine {
                task_id: &task_id,
                line,
            },
        );
    })
}

/// Recompute status, push it to the tray and the UI.
pub async fn refresh_status(app: &AppHandle) -> Result<Status> {
    let status = app.state::<AppState>().status().await?;
    tray::update(app, &status);
    let _ = app.emit(EVENT_STATUS, &status);
    Ok(status)
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VmAction {
    Start,
    Stop,
    Restart,
}

impl VmAction {
    fn label(self) -> &'static str {
        match self {
            VmAction::Start => "Starting",
            VmAction::Stop => "Stopping",
            VmAction::Restart => "Restarting",
        }
    }
}

pub async fn run_vm_action(app: &AppHandle, action: VmAction, task_id: &str) -> Result<()> {
    let state = app.state::<AppState>();
    let (provider, profile) = state.current()?;
    let guard = state.begin(action.label())?;
    let _ = refresh_status(app).await;

    let sink = log_sink(app, task_id);
    sink(&format!(
        "{} {} profile `{profile}`…",
        action.label(),
        provider.name()
    ));
    let result = match action {
        VmAction::Start => provider.start(&profile, sink.clone()).await,
        VmAction::Stop => provider.stop(&profile, sink.clone()).await,
        VmAction::Restart => provider.restart(&profile, sink.clone()).await,
    };
    match &result {
        Ok(()) => sink("Done."),
        Err(e) => sink(&format!("Failed: {e}")),
    }

    drop(guard);
    let _ = refresh_status(app).await;
    result
}

/// Run a prune from the tray, reporting into the activity log.
pub async fn run_prune(app: &AppHandle, what: Prune, task_id: &str) -> Result<String> {
    let sink = log_sink(app, task_id);
    let docker = app.state::<AppState>().docker().await?;
    sink(what.label());
    let result = match what {
        Prune::DanglingImages => docker.prune_images(false).await,
        Prune::UnusedImages => docker.prune_images(true).await,
        Prune::BuildCache => docker.prune_build_cache(false).await,
        Prune::AnonymousVolumes => docker.prune_volumes(false).await,
        Prune::UnusedVolumes => docker.prune_volumes(true).await,
    };
    match &result {
        Ok(out) => out.lines().for_each(|l| sink(l)),
        Err(e) => sink(&format!("Failed: {e}")),
    }
    result
}

#[derive(Debug, Clone, Copy)]
pub enum Prune {
    DanglingImages,
    UnusedImages,
    BuildCache,
    AnonymousVolumes,
    UnusedVolumes,
}

impl Prune {
    fn label(self) -> &'static str {
        match self {
            Prune::DanglingImages => "Removing dangling images…",
            Prune::UnusedImages => "Removing all unused images…",
            Prune::BuildCache => "Pruning build cache…",
            Prune::AnonymousVolumes => "Removing unused anonymous volumes…",
            Prune::UnusedVolumes => "Removing all unused volumes…",
        }
    }
}

/// A docker client for pulling/running `image`. When docker routes the
/// image's registry to `docker-credential-ecr-login`, docker runs with
/// `AWS_PROFILE` (the given profile, else the one last used for the
/// registry), and, if the image will be pulled, the helper is checked first
/// so an expired SSO session is reported instead of docker's "no basic auth
/// credentials". The profile is remembered for the registry.
pub async fn docker_for_image(
    app: &AppHandle,
    image: &str,
    aws_profile: Option<&str>,
    pull: bool,
    sink: &LineSink,
) -> Result<engine::Docker> {
    let state = app.state::<AppState>();
    let docker = state.docker().await?;
    let Some(registry) = aws::ecr_registry(image) else {
        return Ok(docker);
    };
    let profile = aws_profile
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .or_else(|| state.settings().ecr_profiles.get(&registry.host).cloned());
    let Some(profile) = profile else {
        // No profile chosen: docker runs with the default AWS credentials.
        return Ok(docker);
    };
    let docker = docker.with_aws_profile(Some(&profile));
    if pull || !docker.image_exists(image).await {
        aws::check_credentials(&registry, &profile, sink).await?;
    }
    let _ = state.update_settings(|s| {
        s.ecr_profiles
            .insert(registry.host.clone(), profile.clone());
    });
    Ok(docker)
}

/// Open an integrated shell window: `docker exec -it` into a running
/// container, as the saved "Shell as" user/shell.
pub fn open_container_shell(app: &AppHandle, container: &str) -> Result<()> {
    let prefs = app.state::<AppState>().preferences();
    if let Ok(args) = engine::exec_args(container, &prefs.user_spec(), &prefs.shell) {
        let mut entry = history::Entry::new(history::Kind::Exec, command_line(None, &args));
        entry.container = Some(container.to_string());
        history::record(app, entry);
    }
    shell::open(
        app,
        ShellTarget::Exec {
            container: container.to_string(),
        },
        None,
    )
}

/// `[AWS_PROFILE=…] docker <args>`, shell-quoted, for display and history.
fn command_line(aws_profile: Option<&str>, args: &[String]) -> String {
    aws_profile
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| format!("AWS_PROFILE={}", engine::shell_quote(p)))
        .into_iter()
        .chain(std::iter::once("docker".to_string()))
        .chain(args.iter().map(|a| engine::shell_quote(a)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The AWS profile shown in a command for `image`: only for registries that
/// use the ecr-login helper.
fn shown_profile<'a>(image: &str, profile: Option<&'a str>) -> Option<&'a str> {
    profile.filter(|p| !p.trim().is_empty() && aws::ecr_registry(image).is_some())
}

fn run_command_line(request: &RunRequest) -> Result<String> {
    let args = engine::run_args(request)?;
    Ok(command_line(
        shown_profile(&request.image, request.aws_profile.as_deref()),
        &args,
    ))
}

/// Run a container. Interactive requests open a shell window; detached ones
/// return the new container id.
pub async fn start_container(app: &AppHandle, request: &RunRequest) -> Result<Option<String>> {
    if request.interactive {
        let options = ShellOptions {
            user: request.user.clone(),
            shell: app.state::<AppState>().preferences().shell,
            timestamps: false,
        };
        let target = ShellTarget::Run {
            request: request.clone(),
            shell_entrypoint: false,
        };
        let opened = shell::open(app, target, Some(options));
        record_run::<()>(app, request, None);
        opened.map(|_| None)
    } else {
        let sink = log_sink(app, "run");
        let result = match docker_for_image(
            app,
            &request.image,
            request.aws_profile.as_deref(),
            false,
            &sink,
        )
        .await
        {
            Ok(docker) => docker.run_detached(request).await.map(Some),
            Err(e) => Err(e),
        };
        record_run(app, request, Some(&result));
        result
    }
}

fn record_run<T>(app: &AppHandle, request: &RunRequest, result: Option<&Result<T>>) {
    let Ok(command) = run_command_line(request) else {
        return;
    };
    let mut entry = history::Entry::new(history::Kind::Run, command);
    entry.image = Some(request.image.clone());
    entry.aws_profile = request.aws_profile.clone();
    entry.request = Some(request.clone());
    if let Some(r) = result {
        entry = entry.outcome(r);
    }
    history::record(app, entry);
}

pub async fn run_preset_by_index(app: &AppHandle, index: usize) -> Result<Option<String>> {
    let preset = app
        .state::<AppState>()
        .settings()
        .presets
        .get(index)
        .cloned()
        .ok_or_else(|| crate::error::AppError::msg("preset not found"))?;
    start_container(app, &preset.request).await
}

// ---------------------------------------------------------------- commands

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    id: &'static str,
    name: &'static str,
    manages_vm: bool,
    installed: bool,
}

#[tauri::command]
pub fn list_providers(state: State<'_, AppState>) -> Vec<ProviderInfo> {
    state
        .providers
        .iter()
        .map(|p| ProviderInfo {
            id: p.id(),
            name: p.name(),
            manages_vm: p.manages_vm(),
            installed: p.is_installed(),
        })
        .collect()
}

#[tauri::command]
pub async fn list_profiles(state: State<'_, AppState>, provider: String) -> Result<Vec<Profile>> {
    state.provider(&provider)?.profiles().await
}

#[tauri::command]
pub fn get_selection(state: State<'_, AppState>) -> Selection {
    state.selection()
}

#[tauri::command]
pub async fn set_selection(app: AppHandle, selection: Selection) -> Result<Status> {
    app.state::<AppState>().set_selection(selection)?;
    refresh_status(&app).await
}

#[tauri::command]
pub async fn get_status(app: AppHandle) -> Result<Status> {
    refresh_status(&app).await
}

#[tauri::command]
pub async fn vm_action(app: AppHandle, action: VmAction, task_id: String) -> Result<()> {
    let result = run_vm_action(&app, action, &task_id).await;
    crate::background::task_finished(&app, action.label(), &result);
    result
}

#[tauri::command]
pub async fn list_images(state: State<'_, AppState>) -> Result<Vec<ImageInfo>> {
    state.docker().await?.images().await
}

#[tauri::command]
pub async fn list_containers(state: State<'_, AppState>) -> Result<Vec<ContainerInfo>> {
    state.docker().await?.containers().await
}

#[tauri::command]
pub async fn disk_usage(state: State<'_, AppState>) -> Result<Vec<DiskUsage>> {
    state.docker().await?.disk_usage().await
}

#[tauri::command]
pub async fn remove_images(
    state: State<'_, AppState>,
    ids: Vec<String>,
    force: bool,
) -> Result<String> {
    state.docker().await?.remove_images(&ids, force).await
}

#[tauri::command]
pub async fn prune_images(app: AppHandle, all: bool, task_id: String) -> Result<String> {
    let what = if all {
        Prune::UnusedImages
    } else {
        Prune::DanglingImages
    };
    run_prune(&app, what, &task_id).await
}

#[tauri::command]
pub async fn prune_build_cache(app: AppHandle, task_id: String) -> Result<String> {
    run_prune(&app, Prune::BuildCache, &task_id).await
}

#[tauri::command]
pub async fn list_volumes(state: State<'_, AppState>) -> Result<Vec<VolumeInfo>> {
    state.docker().await?.volumes().await
}

#[tauri::command]
pub async fn create_volume(
    state: State<'_, AppState>,
    name: String,
    driver: Option<String>,
) -> Result<String> {
    state
        .docker()
        .await?
        .create_volume(&name, driver.as_deref())
        .await
}

#[tauri::command]
pub async fn remove_volumes(
    state: State<'_, AppState>,
    names: Vec<String>,
    force: bool,
) -> Result<String> {
    state.docker().await?.remove_volumes(&names, force).await
}

#[tauri::command]
pub async fn export_volume(state: State<'_, AppState>, name: String, file: String) -> Result<()> {
    state
        .docker()
        .await?
        .export_volume(&name, std::path::Path::new(&file))
        .await
}

#[tauri::command]
pub async fn import_volume(
    state: State<'_, AppState>,
    name: String,
    file: String,
    replace: bool,
) -> Result<()> {
    state
        .docker()
        .await?
        .import_volume(name.trim(), std::path::Path::new(&file), replace)
        .await
}

#[tauri::command]
pub async fn clone_volume(
    state: State<'_, AppState>,
    source: String,
    target: String,
) -> Result<()> {
    state.docker().await?.clone_volume(&source, &target).await
}

/// `all = false` removes unused anonymous volumes; `true` every unused one.
#[tauri::command]
pub async fn prune_volumes(app: AppHandle, all: bool, task_id: String) -> Result<String> {
    let what = if all {
        Prune::UnusedVolumes
    } else {
        Prune::AnonymousVolumes
    };
    run_prune(&app, what, &task_id).await
}

#[tauri::command]
pub async fn list_networks(state: State<'_, AppState>) -> Result<Vec<NetworkInfo>> {
    state.docker().await?.networks().await
}

#[tauri::command]
pub async fn create_network(state: State<'_, AppState>, request: NetworkRequest) -> Result<String> {
    state.docker().await?.create_network(&request).await
}

#[tauri::command]
pub async fn remove_networks(state: State<'_, AppState>, names: Vec<String>) -> Result<String> {
    state.docker().await?.remove_networks(&names).await
}

#[tauri::command]
pub async fn prune_networks(state: State<'_, AppState>) -> Result<String> {
    state.docker().await?.prune_networks().await
}

#[tauri::command]
pub async fn network_connect(
    state: State<'_, AppState>,
    network: String,
    container: String,
    connect: bool,
) -> Result<()> {
    state
        .docker()
        .await?
        .network_connect(&network, &container, connect)
        .await
}

#[tauri::command]
pub async fn container_action(
    state: State<'_, AppState>,
    id: String,
    action: ContainerAction,
) -> Result<()> {
    state.docker().await?.container_action(&id, action).await
}

#[tauri::command]
pub async fn build_image(app: AppHandle, request: BuildRequest, task_id: String) -> Result<()> {
    let docker = app.state::<AppState>().docker().await?;
    let sink = log_sink(&app, &task_id);
    let result = docker.build(&request, sink.clone()).await;
    match &result {
        Ok(()) => sink("Build finished."),
        Err(e) => sink(&format!("Build failed: {e}")),
    }
    crate::background::task_finished(&app, "Build", &result);
    result
}

#[tauri::command]
pub async fn pull_image(
    app: AppHandle,
    image: String,
    aws_profile: Option<String>,
    task_id: String,
) -> Result<()> {
    let sink = log_sink(&app, &task_id);
    let result = match docker_for_image(&app, &image, aws_profile.as_deref(), true, &sink).await {
        Ok(docker) => docker.pull(image.trim(), sink.clone()).await,
        Err(e) => Err(e),
    };
    if let Err(e) = &result {
        sink(&format!("Pull failed: {e}"));
    }
    crate::background::task_finished(&app, &format!("Pull of {}", image.trim()), &result);
    let image = image.trim().to_string();
    let profile = shown_profile(&image, aws_profile.as_deref()).map(str::to_string);
    let mut entry = history::Entry::new(
        history::Kind::Pull,
        command_line(profile.as_deref(), &["pull".to_string(), image.clone()]),
    )
    .outcome(&result);
    entry.image = Some(image);
    entry.aws_profile = profile;
    history::record(&app, entry);
    result
}

/// `docker image tag SOURCE TARGET`.
#[tauri::command]
pub async fn tag_image(state: State<'_, AppState>, source: String, target: String) -> Result<()> {
    let (source, target) = (source.trim(), target.trim());
    if target.is_empty() {
        return Err(crate::error::AppError::msg("Enter a name for the new tag"));
    }
    state.docker().await?.tag(source, target).await
}

/// Push `image`, with the same ECR profile and sign-in handling as a pull.
#[tauri::command]
pub async fn push_image(
    app: AppHandle,
    image: String,
    aws_profile: Option<String>,
    task_id: String,
) -> Result<()> {
    let sink = log_sink(&app, &task_id);
    let image = image.trim().to_string();
    // `pull = true` makes the credential check run even though the image is local.
    let result = match docker_for_image(&app, &image, aws_profile.as_deref(), true, &sink).await {
        Ok(docker) => docker.push(&image, sink.clone()).await,
        Err(e) => Err(e),
    };
    match &result {
        Ok(()) => sink(&format!("Pushed {image}.")),
        Err(e) => sink(&format!("Push failed: {e}")),
    }
    crate::background::task_finished(&app, &format!("Push of {image}"), &result);
    let profile = shown_profile(&image, aws_profile.as_deref()).map(str::to_string);
    let mut entry = history::Entry::new(
        history::Kind::Push,
        command_line(profile.as_deref(), &["push".to_string(), image.clone()]),
    )
    .outcome(&result);
    entry.image = Some(image);
    entry.aws_profile = profile;
    history::record(&app, entry);
    result
}

#[tauri::command]
pub async fn list_builds(state: State<'_, AppState>) -> Result<Vec<BuildRecord>> {
    state.docker().await?.build_history().await
}

#[tauri::command]
pub async fn remove_builds(state: State<'_, AppState>, ids: Vec<String>, all: bool) -> Result<()> {
    state.docker().await?.remove_build_records(&ids, all).await
}

/// A build record's logs (`logs`) or summary (`inspect`), in a window.
#[tauri::command]
pub fn open_build_record(app: AppHandle, id: String, name: String, view: String) -> Result<()> {
    let view = match view.as_str() {
        "logs" | "inspect" => view,
        _ => return Err(crate::error::AppError::msg("unknown build record view")),
    };
    let label = if name.trim().is_empty() { &id } else { &name };
    let target = ShellTarget::Command {
        title: format!("{label} ({view})"),
        args: ["buildx", "history", &view, &id].map(String::from).to_vec(),
        cwd: None,
        env: Vec::new(),
        logs: false,
    };
    shell::open(&app, target, None)
}

#[tauri::command]
pub async fn list_builders(state: State<'_, AppState>) -> Result<Vec<Builder>> {
    state.docker().await?.builders().await
}

#[tauri::command]
pub async fn create_builder(
    app: AppHandle,
    name: String,
    driver: String,
    platforms: String,
    endpoint: Option<String>,
    task_id: String,
) -> Result<()> {
    let docker = app.state::<AppState>().docker().await?;
    let sink = log_sink(&app, &task_id);
    let result = docker
        .create_builder(
            &name,
            &driver,
            &platforms,
            endpoint.as_deref().unwrap_or(""),
            sink.clone(),
        )
        .await;
    if let Err(e) = &result {
        sink(&format!("Creating the builder failed: {e}"));
    }
    result
}

#[tauri::command]
pub async fn use_builder(state: State<'_, AppState>, name: String) -> Result<()> {
    state.docker().await?.use_builder(name.trim()).await
}

#[tauri::command]
pub async fn remove_builder(state: State<'_, AppState>, name: String) -> Result<()> {
    state.docker().await?.remove_builder(&name).await
}

/// A debug shell for a container whose image may have no shell. A running
/// one is joined by a busybox container ([`engine::debug_run_request`]); a
/// stopped one is snapshotted with `docker container commit` and the
/// snapshot run with busybox tools mounted
/// ([`engine::debug_snapshot_request`]). The window removes its container,
/// and the snapshot, when it closes.
#[tauri::command]
pub async fn debug_shell(app: AppHandle, container: String, name: Option<String>) -> Result<()> {
    let container = container.trim().to_string();
    let label = name
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| container.clone());
    let docker = app.state::<AppState>().docker().await?;
    let (request, snapshot) = if docker.is_running(&container).await? {
        (engine::debug_run_request(&container), None)
    } else {
        docker.prepare_debug_tools().await?;
        let image = engine::debug_snapshot_image(&container);
        docker
            .commit(&container, &image, "Scuttle debug snapshot")
            .await?;
        (
            engine::debug_snapshot_request(&image, &label, false),
            Some(image),
        )
    };
    open_debug(&app, request, &label, snapshot)
}

/// Debug an image as it is: a throwaway container of it, as root, with
/// busybox tools mounted ([`engine::debug_snapshot_request`]). For images
/// without a shell, or to look around before running it for real.
#[tauri::command]
pub async fn debug_image(app: AppHandle, image: String) -> Result<()> {
    let image = image.trim().to_string();
    if image.is_empty() || image.starts_with('-') {
        return Err(crate::error::AppError::msg("choose an image"));
    }
    let docker = app.state::<AppState>().docker().await?;
    docker.prepare_debug_tools().await?;
    let request = engine::debug_snapshot_request(&image, &image, true);
    open_debug(&app, request, &image, None)
}

/// Name a debug run, record it, and open its window, which removes the
/// container (and `snapshot`) when it closes.
fn open_debug(
    app: &AppHandle,
    mut request: RunRequest,
    label: &str,
    snapshot: Option<String>,
) -> Result<()> {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    let throwaway_name = format!("scuttle-debug-{ms}");
    request.name = Some(throwaway_name.clone());
    let args = engine::run_args(&request)?;
    let mut entry = history::Entry::new(
        history::Kind::Shell,
        format!(
            "docker {}",
            args.iter()
                .map(|a| engine::shell_quote(a))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    );
    // A snapshot is gone once the window closes: nothing to reopen.
    entry.image = snapshot.is_none().then(|| request.image.clone());
    history::record(app, entry);
    shell::open_with(
        app,
        ShellTarget::Command {
            title: format!("{label} (debug)"),
            args,
            cwd: None,
            env: Vec::new(),
            logs: false,
        },
        None,
        Some(shell::Throwaway {
            container: throwaway_name,
            image: snapshot,
        }),
    )
}

/// Trivy, run as a container when Docker Scout isn't installed.
const TRIVY_IMAGE: &str = "aquasec/trivy:latest";
/// Keeps Trivy's vulnerability database between scans.
const TRIVY_CACHE_VOLUME: &str = "scuttle-trivy-cache";

/// Whether the Docker Scout CLI plugin is installed.
#[tauri::command]
pub async fn scout_available(state: State<'_, AppState>) -> Result<bool> {
    let docker = state.docker().await?;
    let cmd = docker.cli(&["scout", "version"])?;
    Ok(
        crate::process::output(cmd, std::time::Duration::from_secs(10))
            .await
            .is_ok(),
    )
}

/// The docker arguments that scan `image` with `tool` (`scout` or `trivy`).
fn scan_args(image: &str, tool: &str) -> Result<Vec<String>> {
    match tool {
        "scout" => Ok(["scout", "cves", image].map(String::from).to_vec()),
        "trivy" => engine::run_args(&RunRequest {
            image: TRIVY_IMAGE.into(),
            // The engine's socket inside the VM, so Trivy can read local images.
            volumes: vec![
                "/var/run/docker.sock:/var/run/docker.sock".into(),
                format!("{TRIVY_CACHE_VOLUME}:/root/.cache"),
            ],
            command: ["image", "--scanners", "vuln", image]
                .map(String::from)
                .to_vec(),
            interactive: true,
            remove: true,
            ..Default::default()
        }),
        _ => Err(crate::error::AppError::msg("unknown scanner")),
    }
}

/// One package in an image's SBOM.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Package {
    pub name: String,
    pub version: String,
    /// Ecosystem from the package URL (`apk`, `deb`, `npm`, `pypi`…), or the
    /// component type.
    pub kind: String,
    pub licenses: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sbom {
    pub packages: Vec<Package>,
    /// The CycloneDX document, for saving.
    pub document: String,
}

/// Packages from a CycloneDX SBOM, sorted by kind then name.
fn parse_cyclonedx(doc: &serde_json::Value) -> Vec<Package> {
    let text = |v: &serde_json::Value, k: &str| {
        v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
    };
    let mut out: Vec<Package> = doc
        .get("components")
        .and_then(|c| c.as_array())
        .into_iter()
        .flatten()
        .filter(|c| text(c, "type") != "operating-system")
        .map(|c| {
            let purl = text(c, "purl");
            let kind = purl
                .strip_prefix("pkg:")
                .and_then(|p| p.split('/').next())
                .map(str::to_string)
                .unwrap_or_else(|| text(c, "type"));
            let licenses = c
                .get("licenses")
                .and_then(|l| l.as_array())
                .into_iter()
                .flatten()
                .filter_map(|l| match l.get("license") {
                    Some(lic) => {
                        let id = text(lic, "id");
                        Some(if id.is_empty() { text(lic, "name") } else { id })
                    }
                    None => l.get("expression")?.as_str().map(str::to_string),
                })
                .filter(|s| !s.is_empty())
                .collect();
            Package {
                name: text(c, "name"),
                version: text(c, "version"),
                kind,
                licenses,
            }
        })
        .filter(|p| !p.name.is_empty())
        .collect();
    out.sort_by(|a, b| (&a.kind, &a.name, &a.version).cmp(&(&b.kind, &b.name, &b.version)));
    out.dedup();
    out
}

/// The docker arguments for a Trivy CycloneDX SBOM of `image` on stdout.
/// No vulnerability scan, so no database download.
fn trivy_sbom_args(image: &str) -> Result<Vec<String>> {
    engine::run_args(&RunRequest {
        image: TRIVY_IMAGE.into(),
        volumes: vec![
            "/var/run/docker.sock:/var/run/docker.sock".into(),
            format!("{TRIVY_CACHE_VOLUME}:/root/.cache"),
        ],
        command: ["image", "--quiet", "--format", "cyclonedx", image]
            .map(String::from)
            .to_vec(),
        remove: true,
        ..Default::default()
    })
}

/// An image's packages (SBOM), from Trivy in a throwaway container.
#[tauri::command]
pub async fn image_packages(state: State<'_, AppState>, image: String) -> Result<Sbom> {
    let image = image.trim();
    if image.is_empty() || image.starts_with('-') {
        return Err(crate::error::AppError::msg("choose an image"));
    }
    let docker = state.docker().await?;
    let args = trivy_sbom_args(image)?;
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let cmd = docker.cli(&argv)?;
    let document = crate::process::output(cmd, std::time::Duration::from_secs(900)).await?;
    let doc: serde_json::Value = serde_json::from_str(document.trim())
        .map_err(|e| crate::error::AppError::msg(format!("Trivy's SBOM could not be read: {e}")))?;
    Ok(Sbom {
        packages: parse_cyclonedx(&doc),
        document,
    })
}

/// `docker scout recommendations IMAGE`: newer or smaller base images, in a
/// window. Needs the Scout plugin and a Docker sign-in.
#[tauri::command]
pub fn base_image_advice(app: AppHandle, image: String) -> Result<()> {
    let image = image.trim();
    if image.is_empty() || image.starts_with('-') {
        return Err(crate::error::AppError::msg("choose an image"));
    }
    let target = ShellTarget::Command {
        title: format!("{image} base image"),
        args: ["scout", "recommendations", image]
            .map(String::from)
            .to_vec(),
        cwd: None,
        env: Vec::new(),
        logs: false,
    };
    shell::open(&app, target, None)
}

/// Scan an image for known vulnerabilities, in a window that stays open.
#[tauri::command]
pub fn scan_image(app: AppHandle, image: String, tool: String) -> Result<()> {
    let image = image.trim();
    let target = ShellTarget::Command {
        title: format!("{image} vulnerabilities"),
        args: scan_args(image, &tool)?,
        cwd: None,
        env: Vec::new(),
        logs: false,
    };
    shell::open(&app, target, None)
}

/// The ports an image declares (`EXPOSE`), such as `80/tcp`, in order.
fn exposed_ports(inspect: &serde_json::Value) -> Vec<String> {
    let mut ports: Vec<(u16, String)> = inspect
        .pointer("/Config/ExposedPorts")
        .and_then(|p| p.as_object())
        .map(|m| {
            m.keys()
                .map(|k| {
                    (
                        k.split('/')
                            .next()
                            .and_then(|n| n.parse().ok())
                            .unwrap_or(0),
                        k.clone(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    ports.sort();
    ports.into_iter().map(|(_, k)| k).collect()
}

/// The Run form's port suggestions: what `image` exposes, or None when the
/// image isn't here yet (or can't be read).
#[tauri::command]
pub async fn image_ports(state: State<'_, AppState>, image: String) -> Result<Option<Vec<String>>> {
    let image = image.trim();
    if image.is_empty() {
        return Ok(None);
    }
    let docker = state.docker().await?;
    Ok(docker
        .image_inspect(image)
        .await
        .ok()
        .map(|v| exposed_ports(&v)))
}

/// What the image details dialog shows.
#[derive(Serialize)]
pub struct ImageDetails {
    inspect: serde_json::Value,
    layers: Vec<ImageLayer>,
}

#[tauri::command]
pub async fn image_details(state: State<'_, AppState>, image: String) -> Result<ImageDetails> {
    let docker = state.docker().await?;
    let (inspect, layers) =
        tokio::join!(docker.image_inspect(&image), docker.image_history(&image));
    Ok(ImageDetails {
        inspect: inspect?,
        layers: layers?,
    })
}

/// `docker image save` of one or more images into a single tarball.
#[tauri::command]
pub async fn save_images(
    state: State<'_, AppState>,
    refs: Vec<String>,
    file: String,
) -> Result<()> {
    state
        .docker()
        .await?
        .save_images(&refs, std::path::Path::new(&file))
        .await
}

/// `docker image load`, with its output in the activity log.
#[tauri::command]
pub async fn load_images(app: AppHandle, file: String, task_id: String) -> Result<()> {
    let docker = app.state::<AppState>().docker().await?;
    let sink = log_sink(&app, &task_id);
    let result = docker
        .load_images(std::path::Path::new(&file), sink.clone())
        .await;
    if let Err(e) = &result {
        sink(&format!("Load failed: {e}"));
    }
    crate::background::task_finished(&app, "Image load", &result);
    result
}

/// `docker container commit`; returns the new image ID.
#[tauri::command]
pub async fn commit_container(
    state: State<'_, AppState>,
    id: String,
    image: String,
    message: String,
) -> Result<String> {
    state.docker().await?.commit(&id, &image, &message).await
}

/// `docker container export` to a tar file.
#[tauri::command]
pub async fn export_container(state: State<'_, AppState>, id: String, file: String) -> Result<()> {
    state
        .docker()
        .await?
        .export_container(&id, std::path::Path::new(&file))
        .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    #[serde(flatten)]
    settings: Settings,
    terminals: Vec<TerminalApp>,
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> SettingsView {
    SettingsView {
        settings: state.settings(),
        terminals: terminal::available(),
    }
}

#[tauri::command]
pub fn set_preferences(app: AppHandle, preferences: Preferences) -> Result<()> {
    app.state::<AppState>()
        .update_settings(|s| s.preferences = preferences)?;
    tray::rebuild(&app);
    Ok(())
}

/// What happens to containers and the VM when the Mac sleeps.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SleepPolicy {
    pub action: crate::sleep::SleepAction,
    pub battery_only: bool,
}

#[tauri::command]
pub fn sleep_policy_get(state: State<'_, AppState>) -> SleepPolicy {
    let p = state.preferences();
    SleepPolicy {
        action: p.on_sleep,
        battery_only: p.on_sleep_battery_only,
    }
}

#[tauri::command]
pub fn sleep_policy_set(state: State<'_, AppState>, policy: SleepPolicy) -> Result<SleepPolicy> {
    state.update_settings(|s| {
        s.preferences.on_sleep = policy.action;
        s.preferences.on_sleep_battery_only = policy.battery_only;
    })?;
    Ok(sleep_policy_get(state))
}

/// Insert or replace (by name) a run preset.
#[tauri::command]
pub fn save_preset(app: AppHandle, preset: RunPreset) -> Result<Vec<RunPreset>> {
    let state = app.state::<AppState>();
    state.update_settings(
        |s| match s.presets.iter_mut().find(|p| p.name == preset.name) {
            Some(existing) => *existing = preset,
            None => s.presets.push(preset),
        },
    )?;
    tray::rebuild(&app);
    Ok(state.settings().presets)
}

#[tauri::command]
pub fn delete_preset(app: AppHandle, name: String) -> Result<Vec<RunPreset>> {
    let state = app.state::<AppState>();
    state.update_settings(|s| s.presets.retain(|p| p.name != name))?;
    tray::rebuild(&app);
    Ok(state.settings().presets)
}

/// The equivalent docker CLI command for a run request (for display / copy).
#[tauri::command]
pub fn preview_run(request: RunRequest) -> Result<String> {
    run_command_line(&request)
}

#[tauri::command]
pub async fn run_container(app: AppHandle, request: RunRequest) -> Result<Option<String>> {
    start_container(&app, &request).await
}

#[tauri::command]
pub fn open_shell(app: AppHandle, container: String) -> Result<()> {
    open_container_shell(&app, &container)
}

/// `docker run -it --rm --user <pref> --entrypoint <shell> IMAGE` in a shell window.
#[tauri::command]
pub fn image_shell(app: AppHandle, image: String) -> Result<()> {
    let prefs = app.state::<AppState>().preferences();
    let shown = engine::shell_run_request(&image, &prefs.user_spec(), &prefs.shell);
    if let Ok(command) = run_command_line(&shown) {
        let mut entry = history::Entry::new(history::Kind::Shell, command);
        entry.image = Some(image.clone());
        history::record(&app, entry);
    }
    let request = RunRequest {
        image,
        remove: true,
        interactive: true,
        ..Default::default()
    };
    shell::open(
        &app,
        ShellTarget::Run {
            request,
            shell_entrypoint: true,
        },
        None,
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EcrInfo {
    registry: EcrRegistry,
    /// The error prefix for expired/invalid credentials (see aws.rs).
    sign_in_required: &'static str,
    profiles: Vec<String>,
    /// Suggested profile: last used for this registry, else `AWS_PROFILE`,
    /// else `default`.
    profile: Option<String>,
}

/// AWS details for an image reference, or null when it isn't an ECR image.
#[tauri::command]
pub fn ecr_info(state: State<'_, AppState>, image: String) -> Option<EcrInfo> {
    let registry = aws::ecr_registry(&image)?;
    let profiles = aws::profiles();
    let remembered = state.settings().ecr_profiles.get(&registry.host).cloned();
    let profile = remembered
        .or_else(|| std::env::var("AWS_PROFILE").ok())
        .or_else(|| profiles.iter().find(|p| *p == "default").cloned())
        .or_else(|| profiles.first().cloned());
    Some(EcrInfo {
        registry,
        sign_in_required: aws::SIGN_IN_REQUIRED,
        profiles,
        profile,
    })
}

#[tauri::command]
pub async fn aws_sso_login(app: AppHandle, profile: String, task_id: String) -> Result<()> {
    aws::sso_login(&profile, log_sink(&app, &task_id)).await
}

// ------------------------------------------------------------ colima config

/// Run a colima command for `profile` as a lifecycle operation (busy state,
/// streamed log, status refresh).
async fn colima_lifecycle(
    app: &AppHandle,
    label: &str,
    args: Vec<String>,
    task_id: &str,
) -> Result<()> {
    let state = app.state::<AppState>();
    let guard = state.begin(label)?;
    let _ = refresh_status(app).await;
    let sink = log_sink(app, task_id);
    sink(&format!("$ colima {}", args.join(" ")));
    let result = async {
        let mut cmd = crate::process::command("colima")?;
        cmd.args(&args);
        crate::process::stream(cmd, sink.clone()).await
    }
    .await;
    match &result {
        Ok(()) => sink("Done."),
        Err(e) => sink(&format!("Failed: {e}")),
    }
    drop(guard);
    let _ = refresh_status(app).await;
    result
}

#[tauri::command]
pub fn colima_config_get(profile: String) -> Result<colima_config::ConfigFile> {
    colima_config::read(&profile)
}

#[tauri::command]
pub fn colima_config_defaults() -> colima_config::ColimaConfig {
    colima_config::ColimaConfig::default()
}

#[tauri::command]
pub fn colima_config_save(
    profile: String,
    config: colima_config::ColimaConfig,
) -> Result<colima_config::ConfigFile> {
    colima_config::write(&profile, &config)?;
    colima_config::read(&profile)
}

#[tauri::command]
pub fn colima_config_save_raw(profile: String, raw: String) -> Result<colima_config::ConfigFile> {
    colima_config::write_raw(&profile, &raw)?;
    colima_config::read(&profile)
}

/// Start (if stopped) or restart (if running) a profile so saved settings
/// take effect.
#[tauri::command]
pub async fn colima_apply(app: AppHandle, profile: String, task_id: String) -> Result<()> {
    let running = crate::runtime::Colima
        .profile(&profile)
        .await?
        .is_some_and(|p| p.state == crate::runtime::VmState::Running);
    let verb = if running { "restart" } else { "start" };
    let label = if running { "Restarting" } else { "Starting" };
    colima_lifecycle(
        &app,
        label,
        vec![verb.into(), "--profile".into(), profile],
        &task_id,
    )
    .await
}

#[tauri::command]
pub async fn colima_create(
    app: AppHandle,
    profile: String,
    config: colima_config::ColimaConfig,
    task_id: String,
) -> Result<()> {
    if crate::runtime::Colima.profile(&profile).await?.is_some() {
        return Err(crate::error::AppError::msg(format!(
            "profile `{profile}` already exists"
        )));
    }
    let args = colima_config::create_args(&profile, &config)?;
    colima_lifecycle(&app, "Creating", args, &task_id).await?;
    // Daemon config and provision scripts have no flags: save them to the
    // file Colima just wrote, then restart to apply.
    if colima_config::needs_file_settings(&config) {
        let mut saved = colima_config::read(&profile)?.config;
        saved.docker = config.docker.clone();
        saved.provision = config.provision.clone();
        colima_config::write(&profile, &saved)?;
        let args = vec!["restart".into(), "--profile".into(), profile];
        colima_lifecycle(&app, "Restarting", args, &task_id).await?;
    }
    Ok(())
}

#[tauri::command]
pub async fn colima_delete(
    app: AppHandle,
    profile: String,
    delete_data: bool,
    task_id: String,
) -> Result<()> {
    colima_config::config_path(&profile)?; // validates the name
    let mut args = vec![
        "delete".into(),
        "--profile".into(),
        profile,
        "--force".into(),
    ];
    if delete_data {
        args.push("--data".into());
    }
    colima_lifecycle(&app, "Deleting", args, &task_id).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostInfo {
    cpus: usize,
    /// Bytes, when known.
    memory: Option<u64>,
}

/// Host CPU count and memory, for sizing VMs.
#[tauri::command]
pub async fn host_info() -> HostInfo {
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let memory = if cfg!(target_os = "macos") {
        let mut c = tokio::process::Command::new("/usr/sbin/sysctl");
        c.args(["-n", "hw.memsize"]);
        crate::process::output(c, crate::process::QUICK)
            .await
            .ok()
            .and_then(|s| s.trim().parse().ok())
    } else {
        std::fs::read_to_string("/proc/meminfo").ok().and_then(|m| {
            let kb: u64 = m
                .lines()
                .find(|l| l.starts_with("MemTotal:"))?
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()?;
            Some(kb * 1024)
        })
    };
    HostInfo { cpus, memory }
}

// ------------------------------------------------------------- colima data

/// Disk space actually used under `path` (sparse VM disks count as used
/// blocks, not their nominal size).
async fn disk_used(path: &std::path::Path) -> Option<u64> {
    if !path.exists() {
        return Some(0);
    }
    let mut c = tokio::process::Command::new("du");
    c.arg("-sk").arg(path);
    let out = crate::process::output(c, std::time::Duration::from_secs(60))
        .await
        .ok()?;
    out.split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()
        .map(|kb| kb * 1024)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileUsage {
    name: String,
    state: crate::runtime::VmState,
    vm_bytes: Option<u64>,
    data_bytes: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColimaUsage {
    profiles: Vec<ProfileUsage>,
    cache_bytes: Option<u64>,
    cache_path: Option<String>,
}

#[tauri::command]
pub async fn colima_data_usage() -> Result<ColimaUsage> {
    let mut profiles = Vec::new();
    for p in crate::runtime::Colima.profiles().await? {
        let (vm, data) = colima_config::profile_paths(&p.name)?;
        profiles.push(ProfileUsage {
            vm_bytes: disk_used(&vm).await,
            data_bytes: disk_used(&data).await,
            state: p.state,
            name: p.name,
        });
    }
    let cache = colima_config::cache_dir();
    let cache_bytes = match &cache {
        Some(c) => disk_used(c).await,
        None => None,
    };
    Ok(ColimaUsage {
        profiles,
        cache_bytes,
        cache_path: cache.map(|c| c.display().to_string()),
    })
}

/// `colima delete --data` for every profile, then optionally `colima prune
/// --all` to clear downloaded images.
#[tauri::command]
pub async fn colima_delete_all(app: AppHandle, clear_cache: bool, task_id: String) -> Result<()> {
    let profiles = crate::runtime::Colima.profiles().await?;
    let sink = log_sink(&app, &task_id);
    sink(&format!(
        "Deleting {} Colima profile(s) and their data: {}",
        profiles.len(),
        profiles
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    ));
    let mut failed = Vec::new();
    for p in profiles {
        let args = vec![
            "delete".into(),
            "--profile".into(),
            p.name.clone(),
            "--force".into(),
            "--data".into(),
        ];
        if colima_lifecycle(&app, "Deleting", args, &task_id)
            .await
            .is_err()
        {
            failed.push(p.name);
        }
    }
    if clear_cache {
        let args = vec!["prune".into(), "--all".into(), "--force".into()];
        if colima_lifecycle(&app, "Clearing cache", args, &task_id)
            .await
            .is_err()
        {
            failed.push("download cache".into());
        }
    }
    if failed.is_empty() {
        Ok(())
    } else {
        Err(crate::error::AppError::msg(format!(
            "could not delete: {}",
            failed.join(", ")
        )))
    }
}

/// `colima prune --all`: clear cached downloads (VM images).
#[tauri::command]
pub async fn colima_prune(app: AppHandle, task_id: String) -> Result<()> {
    let args = vec!["prune".into(), "--all".into(), "--force".into()];
    colima_lifecycle(&app, "Clearing cache", args, &task_id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_shell_request() {
        let args = engine::run_args(&engine::debug_run_request("web-1")).unwrap();
        let line = args.join(" ");
        assert!(
            line.contains("--pid container:web-1 --network container:web-1"),
            "{line}"
        );
        assert!(line.contains("--rm") && line.contains("-it"));
        assert!(line.contains("alpine:latest sh -c"));
        let script = args.last().unwrap();
        assert!(script.contains("cd /proc/1/root"));
        // Odd characters never reach the script.
        let args = engine::run_args(&engine::debug_run_request("a'b;rm")).unwrap();
        assert!(args.last().unwrap().contains("debug:abrm "));
    }

    #[test]
    fn cyclonedx_packages() {
        let doc = serde_json::json!({
            "bomFormat": "CycloneDX",
            "components": [
                {"type": "operating-system", "name": "alpine", "version": "3.20.3"},
                {"type": "library", "name": "musl", "version": "1.2.5-r0", "purl": "pkg:apk/alpine/musl@1.2.5-r0?arch=aarch64",
                 "licenses": [{"license": {"id": "MIT"}}]},
                {"type": "library", "name": "express", "version": "4.21.0", "purl": "pkg:npm/express@4.21.0",
                 "licenses": [{"expression": "MIT OR Apache-2.0"}]},
                {"type": "library", "name": "busybox", "version": "1.36.1-r29", "purl": "pkg:apk/alpine/busybox@1.36.1-r29",
                 "licenses": [{"license": {"name": "GPL-2.0-only"}}]},
                {"type": "application", "name": "app.jar"}
            ]
        });
        let p = parse_cyclonedx(&doc);
        let names: Vec<_> = p.iter().map(|p| format!("{}:{}", p.kind, p.name)).collect();
        assert_eq!(
            names,
            [
                "apk:busybox",
                "apk:musl",
                "application:app.jar",
                "npm:express"
            ]
        );
        assert_eq!(p[0].licenses, ["GPL-2.0-only"]);
        assert_eq!(p[3].licenses, ["MIT OR Apache-2.0"]);
        let args = trivy_sbom_args("redis:7").unwrap().join(" ");
        assert!(args.contains("--rm") && !args.contains("-it"), "{args}");
        assert!(
            args.ends_with("aquasec/trivy:latest image --quiet --format cyclonedx redis:7"),
            "{args}"
        );
    }

    #[test]
    fn exposed_ports_sorted() {
        let v = serde_json::json!({"Config": {"ExposedPorts": {"8443/tcp": {}, "80/tcp": {}, "53/udp": {}}}});
        assert_eq!(exposed_ports(&v), ["53/udp", "80/tcp", "8443/tcp"]);
        assert!(exposed_ports(&serde_json::json!({"Config": {}})).is_empty());
    }

    #[test]
    fn debug_snapshot_request() {
        let image = engine::debug_snapshot_image("3F2a/b");
        assert_eq!(image, "scuttle-debug:3f2ab");
        let args =
            engine::run_args(&engine::debug_snapshot_request(&image, "web'1", false)).unwrap();
        let line = args.join(" ");
        assert!(line.contains("--rm") && line.contains("-it"), "{line}");
        assert!(
            line.contains("--entrypoint /.scuttle-debug/busybox --user 0:0 --volume scuttle-debug-tools:/.scuttle-debug:ro"),
            "{line}"
        );
        assert!(line.contains("scuttle-debug:3f2ab sh -c"), "{line}");
        let script = args.last().unwrap();
        assert!(script.contains(":/.scuttle-debug/bin\""), "{script}");
        assert!(script.contains("debug:web1 "), "{script}");
        assert!(script.ends_with("exec /.scuttle-debug/busybox sh"));
    }

    #[test]
    fn scan_commands() {
        assert_eq!(
            scan_args("redis:7", "scout").unwrap(),
            ["scout", "cves", "redis:7"]
        );
        let trivy = scan_args("redis:7", "trivy").unwrap().join(" ");
        assert!(trivy.contains("--rm"));
        assert!(
            trivy.contains("aquasec/trivy:latest image --scanners vuln redis:7"),
            "{trivy}"
        );
        assert!(trivy.contains("scuttle-trivy-cache:/root/.cache"));
        assert!(scan_args("x", "rm -rf").is_err());
    }
}
