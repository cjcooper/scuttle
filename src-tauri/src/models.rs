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

/// The `colima model` arguments for a chat (`run MODEL`) or an API server
/// (`serve [MODEL] --port N`); the server's model is optional.
fn terminal_args(profile: &str, model: &str, serve: Option<u16>) -> Result<Vec<String>> {
    let model = model.trim();
    if !(model.is_empty() && serve.is_some()) && !valid_model(model) {
        return Err(AppError::msg("Enter a model name such as ai/smollm2"));
    }
    let mut args: Vec<String> = ["model", "-p", profile].map(String::from).to_vec();
    match serve {
        None => args.extend(["run".into(), model.into()]),
        Some(port) => {
            args.push("serve".into());
            if !model.is_empty() {
                args.push(model.into());
            }
            args.extend(["--port".into(), port.to_string()]);
        }
    }
    Ok(args)
}

/// `colima model run NAME` (an interactive chat), or with `serve_port`
/// `colima model serve [NAME] --port N` (an OpenAI-compatible API and chat
/// web UI until Ctrl-C), in the user's terminal app.
#[tauri::command]
pub fn colima_model_run(
    app: AppHandle,
    profile: String,
    model: String,
    serve_port: Option<u16>,
) -> Result<()> {
    let args = terminal_args(&profile, &model, serve_port)?;
    let colima =
        process::resolve("colima").ok_or_else(|| AppError::msg("`colima` was not found"))?;
    let line = std::iter::once(colima.to_string_lossy().into_owned())
        .chain(args)
        .map(|a| shell_quote(&a))
        .collect::<Vec<_>>()
        .join(" ");
    let model = model.trim();
    let title = match serve_port {
        Some(port) => format!(
            "{} API on :{port}",
            if model.is_empty() { "Model" } else { model }
        ),
        None => format!("{model} (model)"),
    };
    let terminal = app.state::<AppState>().preferences().terminal;
    crate::terminal::launch(&line, &title, &terminal)
}

/// `colima model setup`: install or update the model runner in the VM.
#[tauri::command]
pub async fn colima_model_setup(app: AppHandle, profile: String, task_id: String) -> Result<()> {
    let sink = log_sink(&app, &task_id);
    sink(&format!("$ colima model setup -p {profile}"));
    let mut cmd = process::command("colima")?;
    cmd.args(["model", "-p", &profile, "setup"]);
    let result = process::stream(cmd, sink.clone()).await;
    if let Err(e) = &result {
        sink(&format!("Setup failed: {}", colima_message(&e.to_string())));
    }
    crate::background::task_finished(&app, "Model runner setup", &result);
    result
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
    fn chat_and_serve_args() {
        assert_eq!(
            terminal_args("default", "ai/smollm2", None)
                .unwrap()
                .join(" "),
            "model -p default run ai/smollm2"
        );
        assert_eq!(
            terminal_args("gpu", "", Some(8080)).unwrap().join(" "),
            "model -p gpu serve --port 8080"
        );
        assert_eq!(
            terminal_args("gpu", "ai/smollm2", Some(9000))
                .unwrap()
                .join(" "),
            "model -p gpu serve ai/smollm2 --port 9000"
        );
        assert!(terminal_args("gpu", "", None).is_err());
        assert!(terminal_args("gpu", "--x", Some(1)).is_err());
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
