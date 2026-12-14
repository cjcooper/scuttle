//! Background behaviour: stopping an idle VM (like Docker Desktop's Resource
//! Saver) and desktop notifications for finished tasks and failed
//! containers.
//!
//! - **Idle stop**: the status poller reports each round; once the VM has run
//!   with no running containers (and no build in progress) for the chosen
//!   number of minutes, it is stopped. Off by default.
//! - **Task notifications**: pulls, pushes, builds, image loads and VM
//!   actions that finish while the dashboard isn't the focused window.
//! - **Container notifications**: a `docker events` watcher reports
//!   containers that exit with an error or run out of memory. Interactive
//!   (TTY) and `--rm` containers are left out, so leaving a shell window or a
//!   throwaway run never notifies.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_notification::NotificationExt;
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::commands::{self, VmAction};
use crate::error::Result;
use crate::runtime::VmState;
use crate::state::{AppState, Status};

const TASK: &str = "idle";
/// How often the events watcher checks whether the engine changed.
const WATCH_CHECK: Duration = Duration::from_secs(15);

/// The user's choices, stored in preferences.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct BackgroundPrefs {
    /// Stop the VM after this many idle minutes; 0 = never.
    pub idle_stop_minutes: u32,
    pub notify_tasks: bool,
    pub notify_container_failures: bool,
}

impl Default for BackgroundPrefs {
    fn default() -> Self {
        Self {
            idle_stop_minutes: 0,
            notify_tasks: true,
            notify_container_failures: true,
        }
    }
}

#[derive(Default)]
pub struct Background {
    idle_since: Mutex<Option<Instant>>,
}

fn prefs(app: &AppHandle) -> BackgroundPrefs {
    app.state::<AppState>().preferences().background
}

fn notify(app: &AppHandle, title: &str, body: &str) {
    let _ = app.notification().builder().title(title).body(body).show();
}

fn dashboard_focused(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false)
}

/// Notify that a task finished, unless the user is looking at the dashboard.
pub fn task_finished<T>(app: &AppHandle, what: &str, result: &Result<T>) {
    if !prefs(app).notify_tasks || dashboard_focused(app) {
        return;
    }
    match result {
        Ok(_) => notify(app, &format!("{what} finished"), "Done."),
        Err(e) => notify(app, &format!("{what} failed"), &first_line(&e.to_string())),
    }
}

fn first_line(s: &str) -> String {
    let line = s
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    if line.chars().count() > 160 {
        format!("{}…", line.chars().take(160).collect::<String>())
    } else {
        line.to_string()
    }
}

// ------------------------------------------------------------------ idle stop

/// What the idle check decides for one poll.
#[derive(Debug, PartialEq, Eq)]
enum Idle {
    /// Not idle (or the feature is off): forget any idle start.
    Reset,
    /// Idle, but not for long enough yet.
    Waiting,
    Stop,
}

fn idle_step(minutes: u32, vm_idle: bool, idle_for: Option<Duration>) -> Idle {
    if minutes == 0 || !vm_idle {
        return Idle::Reset;
    }
    match idle_for {
        Some(d) if d >= Duration::from_secs(u64::from(minutes) * 60) => Idle::Stop,
        _ => Idle::Waiting,
    }
}

/// Called by the status poller each round with the running container count
/// (`None` when the engine couldn't be asked).
pub async fn check_idle(app: &AppHandle, status: &Status, running: Option<usize>) {
    let minutes = prefs(app).idle_stop_minutes;
    let vm_idle = status.manages_vm
        && status.vm_state == VmState::Running
        && status.busy.is_none()
        && running == Some(0);
    let bg = app.state::<Background>();
    let idle_for = {
        let mut since = bg.idle_since.lock().unwrap();
        if vm_idle {
            Some(since.get_or_insert_with(Instant::now).elapsed())
        } else {
            *since = None;
            None
        }
    };
    match idle_step(minutes, vm_idle, idle_for) {
        Idle::Reset => *bg.idle_since.lock().unwrap() = None,
        Idle::Waiting => {}
        Idle::Stop => {
            // A build runs in BuildKit, not a container: don't cut it off.
            if build_running(app).await {
                *bg.idle_since.lock().unwrap() = Some(Instant::now());
                return;
            }
            *bg.idle_since.lock().unwrap() = None;
            let sink = commands::log_sink(app, TASK);
            sink(&format!(
                "No containers have run for {minutes} minutes; stopping the VM to save resources."
            ));
            let result = commands::run_vm_action(app, VmAction::Stop, TASK).await;
            if prefs(app).notify_tasks {
                match &result {
                    Ok(()) => notify(
                        app,
                        "VM stopped while idle",
                        &format!(
                            "{} {} had no running containers for {minutes} minutes.",
                            status.provider_name, status.profile
                        ),
                    ),
                    Err(e) => notify(
                        app,
                        "Couldn't stop the idle VM",
                        &first_line(&e.to_string()),
                    ),
                }
            }
        }
    }
}

async fn build_running(app: &AppHandle) -> bool {
    let Ok(docker) = app.state::<AppState>().docker().await else {
        return false;
    };
    docker
        .build_history()
        .await
        .map(|records| {
            records
                .iter()
                .any(|r| r.status.eq_ignore_ascii_case("running"))
        })
        .unwrap_or(false)
}

// ------------------------------------------------------- container failures

/// The parts of a `docker events` line we use.
#[derive(Debug, Deserialize)]
struct Event {
    #[serde(rename = "Action", default)]
    action: String,
    #[serde(rename = "Actor", default)]
    actor: Actor,
}

#[derive(Debug, Default, Deserialize)]
struct Actor {
    #[serde(rename = "ID", default)]
    id: String,
    #[serde(rename = "Attributes", default)]
    attributes: std::collections::HashMap<String, String>,
}

/// A notification for an event, if it is worth one: an OOM kill, or an exit
/// with a code that isn't success or a normal stop (SIGINT/SIGKILL/SIGTERM).
fn failure_message(line: &str) -> Option<(String, String, String)> {
    let e: Event = serde_json::from_str(line).ok()?;
    let name = e
        .actor
        .attributes
        .get("name")
        .cloned()
        .unwrap_or_else(|| e.actor.id.chars().take(12).collect());
    match e.action.as_str() {
        "oom" => Some((
            e.actor.id,
            format!("{name} ran out of memory"),
            "The kernel killed a process in it.".into(),
        )),
        "die" => {
            let code: i64 = e.actor.attributes.get("exitCode")?.parse().ok()?;
            if matches!(code, 0 | 130 | 137 | 143) {
                return None;
            }
            let image = e.actor.attributes.get("image").cloned().unwrap_or_default();
            Some((e.actor.id, format!("{name} exited with code {code}"), image))
        }
        _ => None,
    }
}

/// Interactive or auto-removed containers aren't services: skip them. A
/// container already gone (removed by `--rm`) is skipped too.
async fn worth_reporting(app: &AppHandle, id: &str) -> bool {
    let Ok(docker) = app.state::<AppState>().docker().await else {
        return false;
    };
    let Ok(cmd) = docker.cli(&[
        "container",
        "inspect",
        "--format",
        "{{.Config.Tty}} {{.HostConfig.AutoRemove}}",
        id,
    ]) else {
        return false;
    };
    match crate::process::output(cmd, Duration::from_secs(10)).await {
        Ok(out) => out.trim() == "false false",
        Err(_) => false,
    }
}

/// Watch the current engine's container events for failures, following the
/// selected engine as it changes. Runs for the life of the app.
pub fn spawn_event_watcher(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        loop {
            let docker = match app.state::<AppState>().docker().await {
                Ok(d) => d,
                Err(_) => {
                    tokio::time::sleep(WATCH_CHECK).await;
                    continue;
                }
            };
            let key = (docker.env(), docker.global_args());
            let cmd = docker.cli(&[
                "events",
                "--filter",
                "type=container",
                "--filter",
                "event=die",
                "--filter",
                "event=oom",
                "--format",
                "{{json .}}",
            ]);
            let mut child = match cmd.and_then(|mut c| {
                c.stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::null())
                    .kill_on_drop(true);
                c.spawn().map_err(Into::into)
            }) {
                Ok(c) => c,
                Err(_) => {
                    tokio::time::sleep(WATCH_CHECK).await;
                    continue;
                }
            };
            let mut lines = BufReader::new(child.stdout.take().expect("piped")).lines();
            let mut check = tokio::time::interval(WATCH_CHECK);
            check.tick().await;
            loop {
                tokio::select! {
                    line = lines.next_line() => match line {
                        Ok(Some(line)) => {
                            if !prefs(&app).notify_container_failures {
                                continue;
                            }
                            if let Some((id, title, body)) = failure_message(&line) {
                                if worth_reporting(&app, &id).await {
                                    notify(&app, &title, &body);
                                }
                            }
                        }
                        // The engine went away (or the stream ended): start over.
                        _ => break,
                    },
                    _ = check.tick() => {
                        let same = match app.state::<AppState>().docker().await {
                            Ok(d) => (d.env(), d.global_args()) == key,
                            Err(_) => false,
                        };
                        if !same {
                            break;
                        }
                    }
                }
            }
            let _ = child.kill().await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

// ------------------------------------------------------------------ commands

#[tauri::command]
pub fn background_get(state: State<'_, AppState>) -> BackgroundPrefs {
    state.preferences().background
}

#[tauri::command]
pub fn background_set(app: AppHandle, prefs: BackgroundPrefs) -> Result<BackgroundPrefs> {
    let state = app.state::<AppState>();
    state.update_settings(|s| s.preferences.background = prefs)?;
    *app.state::<Background>().idle_since.lock().unwrap() = None;
    Ok(state.preferences().background)
}

/// Send a sample notification (and so trigger macOS's permission prompt).
#[tauri::command]
pub fn background_test_notification(app: AppHandle) {
    notify(
        &app,
        "Scuttle notifications are on",
        "You'll see finished tasks and failed containers here.",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_steps() {
        let min = Duration::from_secs(60);
        assert_eq!(idle_step(0, true, Some(min * 99)), Idle::Reset);
        assert_eq!(idle_step(10, false, None), Idle::Reset);
        assert_eq!(idle_step(10, true, Some(min * 9)), Idle::Waiting);
        assert_eq!(idle_step(10, true, Some(min * 10)), Idle::Stop);
    }

    #[test]
    fn failure_messages() {
        let die = |code: &str| {
            format!(
                r#"{{"Type":"container","Action":"die","Actor":{{"ID":"abc123","Attributes":{{"exitCode":"{code}","name":"web-1","image":"nginx"}}}}}}"#
            )
        };
        let (id, title, body) = failure_message(&die("1")).unwrap();
        assert_eq!(
            (id.as_str(), title.as_str(), body.as_str()),
            ("abc123", "web-1 exited with code 1", "nginx")
        );
        for normal in ["0", "130", "137", "143"] {
            assert!(failure_message(&die(normal)).is_none(), "{normal}");
        }
        let oom = r#"{"Action":"oom","Actor":{"ID":"abc","Attributes":{"name":"db"}}}"#;
        assert_eq!(failure_message(oom).unwrap().1, "db ran out of memory");
        assert!(failure_message(r#"{"Action":"start","Actor":{"ID":"x"}}"#).is_none());
        assert!(failure_message("not json").is_none());
    }

    #[test]
    fn first_lines() {
        assert_eq!(first_line("\n  boom\nmore"), "boom");
        assert_eq!(first_line(&"x".repeat(200)).chars().count(), 161);
    }
}
