//! Troubleshoot ▸ Reset Scuttle: put the app's own settings back to their
//! defaults. VMs, containers, images and Colima/Podman configuration are
//! never touched.

use serde::Deserialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::error::Result;
use crate::state::{AppState, Settings};

/// What to reset besides preferences, run presets and ECR profile choices,
/// which always go.
#[derive(Debug, Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ResetOptions {
    /// Forget registered compose stacks (their files stay where they are).
    pub compose_stacks: bool,
    /// Clear the command history.
    pub history: bool,
    /// Turn off Open at login.
    pub login_item: bool,
}

/// The settings after a reset. The selected provider/profile stays: it is
/// what the dashboard shows, not a preference.
fn reset_settings(old: &Settings, options: ResetOptions) -> Settings {
    Settings {
        selection: old.selection.clone(),
        compose_stacks: if options.compose_stacks {
            Vec::new()
        } else {
            old.compose_stacks.clone()
        },
        ..Default::default()
    }
}

#[tauri::command]
pub fn factory_reset(app: AppHandle, options: ResetOptions) -> Result<()> {
    let state = app.state::<AppState>();
    state.update_settings(|s| *s = reset_settings(s, options))?;
    if options.history {
        crate::history::history_clear(app.clone());
    }
    // Dev builds never own the login item (see login::refresh).
    if options.login_item && !cfg!(debug_assertions) {
        crate::login::set_enabled(&app, false)?;
    }
    let _ = app.emit("preferences", state.preferences());
    let _ = app.emit("compose", ());
    crate::tray::rebuild(&app);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Preferences, Selection};

    fn used() -> Settings {
        let mut s = Settings {
            selection: Some(Selection {
                provider: "colima".into(),
                profile: "work".into(),
            }),
            ..Default::default()
        };
        s.preferences.shell = "/bin/zsh".into();
        s.preferences.log_timestamps = true;
        s.ecr_profiles.insert("1.dkr.ecr".into(), "dev".into());
        s.compose_stacks =
            serde_json::from_str(r#"[{"id":"a","name":"app","directory":"/x"}]"#).expect("stack");
        s
    }

    #[test]
    fn reset_keeps_selection_and_maybe_stacks() {
        let old = used();
        let kept = reset_settings(&old, ResetOptions::default());
        assert_eq!(kept.preferences, Preferences::default());
        assert!(kept.ecr_profiles.is_empty());
        assert_eq!(kept.selection.as_ref().unwrap().profile, "work");
        assert_eq!(kept.compose_stacks.len(), 1);

        let all = reset_settings(
            &old,
            ResetOptions {
                compose_stacks: true,
                ..Default::default()
            },
        );
        assert!(all.compose_stacks.is_empty());
    }
}
