//! What to do with containers and the VM when the Mac sleeps.
//!
//! Levels, chosen in the Runtime page ([`SleepAction`]):
//! - **Keep running**: nothing (the default).
//! - **Pause containers**: `docker pause` every running container when the
//!   displays sleep (or the system sleeps, if they were still on). The
//!   kernel freezes their processes, so the VM's CPUs idle. `docker unpause`
//!   on wake brings them back instantly, in the same state.
//! - **Stop the VM**: as above when the displays sleep, then stop the VM
//!   (`colima stop`) when the system sleeps. On wake the VM starts again and
//!   the containers that were running are started again. For providers that
//!   don't manage a VM this is the same as pausing.
//!
//! Optionally (the default) only on battery. Wake undoes only what this
//! module did: containers paused by hand stay paused.
//!
//! The system-sleep step blocks the notification (on the main thread) for a
//! bounded time, which macOS allows to delay sleep. Nothing on that path may
//! need the main thread, so it skips tray updates and logs on wake instead.

use std::sync::mpsc;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::commands::{self, VmAction};
use crate::runtime::VmState;
use crate::state::AppState;

const TASK: &str = "sleep";
/// How long system sleep may be held up for each level.
const PAUSE_DEADLINE: Duration = Duration::from_secs(10);
const STOP_DEADLINE: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SleepAction {
    #[default]
    None,
    Pause,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    ScreensSleep,
    SystemWillSleep,
    /// Neither the system nor the displays are asleep any more.
    Awake,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Nothing,
    Pause,
    StopVm,
    Resume,
}

/// The step for `event` under the user's policy.
fn plan(action: SleepAction, battery_only: bool, on_battery: bool, event: Event) -> Step {
    if event == Event::Awake {
        // Undo whatever was done, whatever the power source is now.
        return Step::Resume;
    }
    if action == SleepAction::None || (battery_only && !on_battery) {
        return Step::Nothing;
    }
    match (action, event) {
        (SleepAction::Stop, Event::SystemWillSleep) => Step::StopVm,
        _ => Step::Pause,
    }
}

/// What to undo on wake.
#[derive(Debug, Default)]
struct Undo {
    /// Containers this module paused.
    paused: Vec<String>,
    /// Set when this module stopped the VM: (provider id, profile).
    stopped_vm: Option<(String, String)>,
    /// Containers that were running (or paused by us) before the VM stopped.
    restart: Vec<String>,
    /// What happened while going to sleep, logged on wake.
    notes: Vec<String>,
}

/// Serialises sleep and wake work, and remembers what to undo.
#[derive(Default, Clone)]
pub struct SleepActions(Arc<tokio::sync::Mutex<Undo>>);

/// Handle a power event. Called on the main thread.
pub fn on_event(app: &AppHandle, event: Event) {
    let Some(this) = app.try_state::<SleepActions>() else {
        return;
    };
    let prefs = app.state::<AppState>().preferences();
    let step = plan(
        prefs.on_sleep,
        prefs.on_sleep_battery_only,
        crate::power::on_battery(),
        event,
    );
    let (this, app2) = (this.inner().clone(), app.clone());
    match step {
        Step::Nothing => {}
        Step::Resume => {
            tauri::async_runtime::spawn(async move { this.resume(&app2).await });
        }
        Step::Pause if event == Event::ScreensSleep => {
            tauri::async_runtime::spawn(async move { this.pause(&app2).await });
        }
        // System sleep: hold it up until done, or the deadline.
        Step::Pause | Step::StopVm => {
            let deadline = if step == Step::StopVm {
                STOP_DEADLINE
            } else {
                PAUSE_DEADLINE
            };
            let (tx, rx) = mpsc::channel();
            tauri::async_runtime::spawn(async move {
                if step == Step::StopVm {
                    this.stop_vm(&app2).await;
                } else {
                    this.pause(&app2).await;
                }
                let _ = tx.send(());
            });
            let _ = rx.recv_timeout(deadline);
        }
    }
}

impl SleepActions {
    async fn pause(&self, app: &AppHandle) {
        let mut undo = self.0.lock().await;
        let Some(docker) = engine(app).await else {
            return;
        };
        let Ok(list) = docker.containers().await else {
            return;
        };
        let ids: Vec<String> = list
            .into_iter()
            .filter(|c| c.state == "running")
            .map(|c| c.id)
            .collect();
        if ids.is_empty() {
            return;
        }
        match docker.pause(&ids).await {
            Ok(()) => {
                undo.notes
                    .push(format!("Paused {} container(s) for sleep.", ids.len()));
                undo.paused.extend(ids);
            }
            Err(e) => undo.notes.push(format!("Pausing containers failed: {e}")),
        }
    }

    async fn stop_vm(&self, app: &AppHandle) {
        let state = app.state::<AppState>();
        let Ok((provider, profile)) = state.current() else {
            return;
        };
        if !provider.manages_vm() {
            return self.pause(app).await;
        }
        let mut undo = self.0.lock().await;
        if undo.stopped_vm.is_some() {
            return;
        }
        let running =
            matches!(provider.profile(&profile).await, Ok(Some(p)) if p.state == VmState::Running);
        if !running {
            return;
        }
        // Leave the VM alone if a start/stop is already under way.
        let Ok(_busy) = state.begin("Stopping") else {
            return;
        };
        // Remember what was running, so it comes back on wake.
        if let Some(docker) = engine(app).await {
            if let Ok(list) = docker.containers().await {
                let mut ids: Vec<String> = list
                    .into_iter()
                    .filter(|c| {
                        c.state == "running" || (c.state == "paused" && undo.paused.contains(&c.id))
                    })
                    .map(|c| c.id)
                    .collect();
                ids.sort();
                ids.dedup();
                undo.restart = ids;
            }
        }
        // The VM's stop takes paused containers down with it.
        undo.paused.clear();
        let quiet: crate::process::LineSink = Arc::new(|_| {});
        match provider.stop(&profile, quiet).await {
            Ok(()) => {
                undo.notes.push(format!(
                    "Stopped {} ({profile}) for sleep.",
                    provider.name()
                ));
                undo.stopped_vm = Some((provider.id().into(), profile));
            }
            Err(e) => {
                undo.notes.push(format!("Stopping the VM failed: {e}"));
                undo.restart.clear();
            }
        }
    }

    async fn resume(&self, app: &AppHandle) {
        let mut undo = self.0.lock().await;
        let sink = commands::log_sink(app, TASK);
        for note in undo.notes.drain(..) {
            sink(&note);
        }
        if let Some((provider, profile)) = undo.stopped_vm.take() {
            let state = app.state::<AppState>();
            // Only if the same VM is still selected.
            let same = state
                .current()
                .map(|(p, pr)| p.id() == provider && pr == profile)
                .unwrap_or(false);
            let restart = std::mem::take(&mut undo.restart);
            if same {
                sink("Starting the VM again after sleep…");
                if commands::run_vm_action(app, VmAction::Start, TASK)
                    .await
                    .is_ok()
                    && !restart.is_empty()
                {
                    if let Some(docker) = engine(app).await {
                        let stopped = not_in_state(&docker, &restart, "running").await;
                        if !stopped.is_empty() {
                            match docker.start(&stopped).await {
                                Ok(()) => {
                                    sink(&format!("Started {} container(s) again.", stopped.len()))
                                }
                                Err(e) => sink(&format!("Starting containers failed: {e}")),
                            }
                        }
                    }
                }
            }
        }
        let paused = std::mem::take(&mut undo.paused);
        if !paused.is_empty() {
            if let Some(docker) = engine(app).await {
                // Only those still paused (and still there).
                let ids = in_state(&docker, &paused, "paused").await;
                if !ids.is_empty() {
                    match docker.unpause(&ids).await {
                        Ok(()) => sink(&format!("Resumed {} container(s).", ids.len())),
                        Err(e) => sink(&format!("Resuming containers failed: {e}")),
                    }
                }
            }
        }
    }
}

/// A docker client when the engine is reachable.
async fn engine(app: &AppHandle) -> Option<crate::engine::Docker> {
    let docker = app.state::<AppState>().docker().await.ok()?;
    docker.server_version().await.ok()?;
    Some(docker)
}

async fn in_state(docker: &crate::engine::Docker, ids: &[String], state: &str) -> Vec<String> {
    docker
        .containers()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.state == state && ids.contains(&c.id))
        .map(|c| c.id)
        .collect()
}

async fn not_in_state(docker: &crate::engine::Docker, ids: &[String], state: &str) -> Vec<String> {
    docker
        .containers()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c.state != state && ids.contains(&c.id))
        .map(|c| c.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Event::*;
    use SleepAction as A;

    #[test]
    fn keep_running_does_nothing() {
        assert_eq!(plan(A::None, false, true, ScreensSleep), Step::Nothing);
        assert_eq!(plan(A::None, false, true, SystemWillSleep), Step::Nothing);
    }

    #[test]
    fn battery_only_skips_on_ac() {
        assert_eq!(plan(A::Stop, true, false, SystemWillSleep), Step::Nothing);
        assert_eq!(plan(A::Stop, true, true, SystemWillSleep), Step::StopVm);
        assert_eq!(plan(A::Stop, false, false, SystemWillSleep), Step::StopVm);
    }

    #[test]
    fn levels() {
        assert_eq!(plan(A::Pause, false, true, ScreensSleep), Step::Pause);
        assert_eq!(plan(A::Pause, false, true, SystemWillSleep), Step::Pause);
        assert_eq!(plan(A::Stop, false, true, ScreensSleep), Step::Pause);
        assert_eq!(plan(A::Stop, false, true, SystemWillSleep), Step::StopVm);
    }

    #[test]
    fn wake_always_resumes() {
        // Undo even if the policy changed or the charger went in meanwhile.
        assert_eq!(plan(A::None, true, false, Awake), Step::Resume);
    }

    #[test]
    fn action_serialises_lowercase() {
        assert_eq!(serde_json::to_string(&A::Stop).unwrap(), "\"stop\"");
        let a: A = serde_json::from_str("\"pause\"").unwrap();
        assert_eq!(a, A::Pause);
    }
}
