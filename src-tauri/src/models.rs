//! AI models with Colima's model runner (`colima model …`, Docker Model
//! Runner or Ramalama inside the VM). Colima requires a `krunkit` VM for
//! this; on other VM types the list reports why.

use serde::Serialize;
use tauri::{AppHandle, Manager};

use crate::commands::log_sink;
use crate::engine::shell_quote;
use crate::error::{AppError, Result};
use crate::process;
use crate::state::AppState;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelList {
    /// `colima model list` output, as printed.
    pub output: String,
    /// Set when the profile can't run models (e.g. not a krunkit VM).
    pub unavailable: Option<String>,
}

/// Model references: registry/namespace/name[:tag], nothing a shell or
/// option parser could misread.
fn valid_model(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | ':' | '.' | '_' | '-' | '@'))
}

/// Colima's log lines look like `time=… level=fatal msg="…"`: keep the message.
fn colima_message(err: &str) -> String {
    match err.split_once("msg=\"") {
        Some((_, rest)) => rest
            .trim_end()
            .trim_end_matches('"')
            .replace("\\n", "\n")
            .replace("\\\"", "\""),
        None => err.trim().to_string(),
    }
}

#[tauri::command]
pub async fn colima_models(profile: String) -> Result<ModelList> {
    let mut cmd = process::command("colima")?;
    cmd.args(["model", "list", "-p", &profile]);
    match process::output(cmd, process::QUICK).await {
        Ok(output) => Ok(ModelList {
            output,
            unavailable: None,
        }),
        Err(e) => Ok(ModelList {
            output: String::new(),
            unavailable: Some(colima_message(&e.to_string())),
        }),
    }
}

/// `colima model pull NAME`, streamed to the activity log.
#[tauri::command]
pub async fn colima_model_pull(
    app: AppHandle,
    profile: String,
    model: String,
    task_id: String,
) -> Result<()> {
    let model = model.trim().to_string();
    if !valid_model(&model) {
        return Err(AppError::msg("Enter a model name such as ai/smollm2"));
    }
    let sink = log_sink(&app, &task_id);
    sink(&format!("$ colima model pull {model} -p {profile}"));
    let mut cmd = process::command("colima")?;
    cmd.args(["model", "-p", &profile, "pull", &model]);
    let result = process::stream(cmd, sink.clone()).await;
    if let Err(e) = &result {
        sink(&format!("Pull failed: {}", colima_message(&e.to_string())));
    }
    crate::background::task_finished(&app, &format!("Model pull of {model}"), &result);
    result
}

/// `colima model run NAME` (an interactive chat) in the user's terminal app.
#[tauri::command]
pub fn colima_model_run(app: AppHandle, profile: String, model: String) -> Result<()> {
    let model = model.trim();
    if !valid_model(model) {
        return Err(AppError::msg("Enter a model name such as ai/smollm2"));
    }
    let colima =
        process::resolve("colima").ok_or_else(|| AppError::msg("`colima` was not found"))?;
    let line = [
        colima.to_string_lossy().as_ref(),
        "model",
        "-p",
        &profile,
        "run",
        model,
    ]
    .iter()
    .map(|a| shell_quote(a))
    .collect::<Vec<_>>()
    .join(" ");
    let terminal = app.state::<AppState>().preferences().terminal;
    crate::terminal::launch(&line, &format!("{model} (model)"), &terminal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_names() {
        assert!(valid_model("ai/smollm2"));
        assert!(valid_model("hf.co/org/model:Q4_K_M"));
        assert!(!valid_model("--help"));
        assert!(!valid_model("a b"));
        assert!(!valid_model("x;rm"));
        assert!(!valid_model(""));
    }

    #[test]
    fn colima_messages() {
        let e = r#"time="2026-12-14T16:54:31-05:00" level=fatal msg="'colima model' requires krunkit VM type\nStart colima with: colima start --vm-type krunkit""#;
        assert_eq!(
            colima_message(e),
            "'colima model' requires krunkit VM type\nStart colima with: colima start --vm-type krunkit"
        );
        assert_eq!(colima_message("plain"), "plain");
    }
}
