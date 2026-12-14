//! Kubernetes: Colima's built-in k3s cluster (start, stop, reset, delete)
//! and kubectl context switching.
//!
//! Contexts come from `kubectl config get-contexts`, which prints names,
//! clusters and namespaces but never credentials.

use serde::Serialize;
use tauri::AppHandle;

use crate::commands::log_sink;
use crate::error::{AppError, Result};
use crate::process;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct KubeContext {
    pub name: String,
    pub cluster: String,
    pub namespace: String,
    pub current: bool,
}

/// The jsonpath that lists contexts: only the `contexts` part of the
/// kubeconfig, never users or their credentials.
const CONTEXTS_JSONPATH: &str =
    r#"{range .contexts[*]}{.name}{"\t"}{.context.cluster}{"\t"}{.context.namespace}{"\n"}{end}"#;

/// Parse the tab-separated `name cluster namespace` lines.
pub fn parse_contexts(out: &str, current: &str) -> Vec<KubeContext> {
    out.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let mut f = line.split('\t');
            let name = f.next().unwrap_or("").trim().to_string();
            KubeContext {
                current: name == current.trim(),
                cluster: f.next().unwrap_or("").trim().to_string(),
                namespace: f.next().unwrap_or("").trim().to_string(),
                name,
            }
        })
        .collect()
}

#[tauri::command]
pub async fn kube_contexts() -> Result<Vec<KubeContext>> {
    let mut cmd = process::command("kubectl")?;
    cmd.args([
        "config",
        "view",
        "-o",
        &format!("jsonpath={CONTEXTS_JSONPATH}"),
    ]);
    let out = process::output(cmd, process::QUICK).await?;
    let mut cmd = process::command("kubectl")?;
    cmd.args(["config", "current-context"]);
    // No current context is an error for kubectl; treat it as none.
    let current = process::output(cmd, process::QUICK)
        .await
        .unwrap_or_default();
    Ok(parse_contexts(&out, &current))
}

/// `kubectl config use-context NAME`: changes the current context for every
/// kubectl user on this Mac, so the UI confirms first.
#[tauri::command]
pub async fn kube_use_context(name: String) -> Result<()> {
    let known = kube_contexts().await?;
    if !known.iter().any(|c| c.name == name) {
        return Err(AppError::msg(format!("no kubectl context named {name}")));
    }
    let mut cmd = process::command("kubectl")?;
    cmd.args(["config", "use-context", &name]);
    process::output(cmd, process::QUICK).await.map(|_| ())
}

/// Whether Colima's k3s is running for `profile` (from `colima status`).
#[tauri::command]
pub async fn colima_kubernetes_status(profile: String) -> Result<bool> {
    let mut cmd = process::command("colima")?;
    cmd.args(["status", "--json", "-p", &profile]);
    let out = process::output(cmd, process::QUICK).await?;
    let v: serde_json::Value = serde_json::from_str(&out)?;
    Ok(v["kubernetes"].as_bool().unwrap_or(false))
}

/// `colima kubernetes start|stop|reset|delete -p PROFILE`.
#[tauri::command]
pub async fn colima_kubernetes(
    app: AppHandle,
    profile: String,
    action: String,
    task_id: String,
) -> Result<()> {
    if !matches!(action.as_str(), "start" | "stop" | "reset" | "delete") {
        return Err(AppError::msg("unknown Kubernetes action"));
    }
    let sink = log_sink(&app, &task_id);
    sink(&format!("$ colima kubernetes {action} -p {profile}"));
    let mut cmd = process::command("colima")?;
    cmd.args(["kubernetes", &action, "-p", &profile]);
    let result = process::stream(cmd, sink.clone()).await;
    match &result {
        Ok(()) => sink("Done."),
        Err(e) => sink(&format!("Failed: {e}")),
    }
    crate::background::task_finished(&app, &format!("Kubernetes {action}"), &result);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_contexts() {
        let out = "prd\tarn:aws:eks:x:cluster/prd\teg-env-a\ncolima\tcolima\t\na-very-long-context-name\tc\tns\n";
        let c = parse_contexts(out, "colima\n");
        assert_eq!(c.len(), 3);
        assert_eq!(c[0].name, "prd");
        assert_eq!(c[0].namespace, "eg-env-a");
        assert!(!c[0].current);
        assert!(c[1].current);
        assert_eq!(c[1].namespace, "");
        assert_eq!(c[2].name, "a-very-long-context-name");
        assert!(parse_contexts("", "").is_empty());
    }
}
