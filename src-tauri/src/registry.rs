//! Registry sign-in: the registries docker has credentials for, and
//! `docker login` / `docker logout`.
//!
//! The list comes from `~/.docker/config.json`: `auths` (registries signed in
//! with `docker login`) and `credHelpers` (registries a credential helper
//! handles, such as ECR's `ecr-login`). Usernames come from the credential
//! store's `list`, which returns no secrets, or from the user part of an
//! inline `auth` entry. Passwords are only ever written to `docker login`'s
//! stdin.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::Duration;

use base64::Engine as _;
use serde::Serialize;
use tokio::io::AsyncWriteExt;

use crate::aws;
use crate::error::{AppError, Result};
use crate::process;

/// `docker ARGS`. Sign-in only touches the client's config and credential
/// store, so it needs no engine and works while the VM is stopped.
fn docker(args: &[&str]) -> Result<tokio::process::Command> {
    let mut cmd = process::command("docker")?;
    cmd.args(args);
    Ok(cmd)
}

/// Docker Hub's key in `auths`.
pub const DOCKER_HUB: &str = "https://index.docker.io/v1/";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Registry {
    /// The key docker uses, e.g. `ghcr.io` or [`DOCKER_HUB`].
    pub server: String,
    /// What to show: the host, or "Docker Hub".
    pub label: String,
    pub username: Option<String>,
    /// The credential helper or store that holds the secret (`osxkeychain`,
    /// `ecr-login`, ...), or `None` when it is in config.json itself.
    pub helper: Option<String>,
    /// True for a `credHelpers` entry: the helper gets credentials on its own,
    /// so there is nothing to sign in to or out of here.
    pub managed: bool,
}

fn label(server: &str) -> String {
    if server == DOCKER_HUB || server == "docker.io" || server == "index.docker.io" {
        return "Docker Hub".into();
    }
    server
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .to_string()
}

/// The user part of an inline `auth` (base64 of `user:secret`); the secret
/// is dropped straight away.
fn inline_user(auth: &str) -> Option<String> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(auth.trim())
        .ok()?;
    let colon = raw.iter().position(|&b| b == b':')?;
    String::from_utf8(raw[..colon].to_vec())
        .ok()
        .filter(|u| !u.is_empty())
}

/// Registries from a parsed config.json. `usernames` maps server → user, as
/// a credential store's `list` gives them.
fn from_config(config: &serde_json::Value, usernames: &BTreeMap<String, String>) -> Vec<Registry> {
    let store = config["credsStore"].as_str().map(str::to_string);
    let helpers = config["credHelpers"].as_object();
    let mut out: BTreeMap<String, Registry> = BTreeMap::new();

    if let Some(auths) = config["auths"].as_object() {
        for (server, entry) in auths {
            let inline = entry["auth"].as_str().and_then(inline_user);
            let helper = helpers
                .and_then(|h| h.get(server))
                .and_then(|v| v.as_str())
                .map(str::to_string);
            out.insert(
                server.clone(),
                Registry {
                    server: server.clone(),
                    label: label(server),
                    username: inline.clone().or_else(|| usernames.get(server).cloned()),
                    helper: if inline.is_some() {
                        None
                    } else {
                        helper.clone().or_else(|| store.clone())
                    },
                    managed: helper.is_some(),
                },
            );
        }
    }
    for (server, helper) in helpers.into_iter().flatten() {
        out.entry(server.clone()).or_insert_with(|| Registry {
            server: server.clone(),
            label: label(server),
            username: None,
            helper: helper.as_str().map(str::to_string),
            managed: true,
        });
    }
    out.into_values().collect()
}

/// `docker-credential-<store> list`: server → username (no secrets).
async fn store_usernames(store: &str) -> BTreeMap<String, String> {
    let Ok(cmd) = process::command(&format!("docker-credential-{store}")) else {
        return BTreeMap::new();
    };
    let mut cmd = cmd;
    cmd.arg("list");
    process::output(cmd, Duration::from_secs(10))
        .await
        .ok()
        .and_then(|out| serde_json::from_str(out.trim()).ok())
        .unwrap_or_default()
}

#[tauri::command]
pub async fn registry_list() -> Result<Vec<Registry>> {
    let Some(config) = aws::docker_config() else {
        return Ok(Vec::new());
    };
    let usernames = match config["credsStore"].as_str() {
        Some(store) => store_usernames(store).await,
        None => BTreeMap::new(),
    };
    Ok(from_config(&config, &usernames))
}

/// `docker login SERVER --username USER --password-stdin`. An empty server
/// means Docker Hub.
#[tauri::command]
pub async fn registry_login(server: String, username: String, password: String) -> Result<String> {
    let (server, username) = (server.trim(), username.trim());
    if username.is_empty() || password.is_empty() {
        return Err(AppError::msg("Enter a username and a password or token"));
    }
    let mut args = vec!["login", "--username", username, "--password-stdin"];
    if !server.is_empty() {
        args.push(server);
    }
    let mut cmd = docker(&args)?;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(password.as_bytes()).await?;
        // Dropping stdin closes it, so docker reads to the end.
    }
    let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
        .await
        .map_err(|_| AppError::msg("docker login timed out"))??;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_string();
    if out.status.success() {
        Ok(text(&out.stdout))
    } else {
        let err = text(&out.stderr);
        Err(AppError::msg(if err.is_empty() {
            text(&out.stdout)
        } else {
            err
        }))
    }
}

/// `docker logout SERVER`.
#[tauri::command]
pub async fn registry_logout(server: String) -> Result<String> {
    let server = server.trim();
    let mut args = vec!["logout"];
    if !server.is_empty() {
        args.push(server);
    }
    process::output(docker(&args)?, Duration::from_secs(30))
        .await
        .map(|s| s.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_registries_from_config() {
        let config = serde_json::json!({
            "auths": {
                "https://index.docker.io/v1/": {},
                // base64("bob:s3cret")
                "registry.example.com": { "auth": "Ym9iOnMzY3JldA==" },
            },
            "credsStore": "osxkeychain",
            "credHelpers": { "123456789012.dkr.ecr.us-east-1.amazonaws.com": "ecr-login" },
        });
        let users = BTreeMap::from([(DOCKER_HUB.to_string(), "alice".to_string())]);
        let r = from_config(&config, &users);
        assert_eq!(r.len(), 3);

        let ecr = &r[0];
        assert!(ecr.managed);
        assert_eq!(ecr.helper.as_deref(), Some("ecr-login"));

        let hub = r.iter().find(|x| x.server == DOCKER_HUB).unwrap();
        assert_eq!(hub.label, "Docker Hub");
        assert_eq!(hub.username.as_deref(), Some("alice"));
        assert_eq!(hub.helper.as_deref(), Some("osxkeychain"));
        assert!(!hub.managed);

        let inline = r
            .iter()
            .find(|x| x.server == "registry.example.com")
            .unwrap();
        assert_eq!(inline.username.as_deref(), Some("bob"));
        assert_eq!(inline.helper, None);
    }

    #[test]
    fn inline_user_drops_secret() {
        assert_eq!(inline_user("Ym9iOnMzY3JldA==").as_deref(), Some("bob"));
        assert_eq!(inline_user("not base64!"), None);
        assert_eq!(label("https://ghcr.io/"), "ghcr.io");
    }
}
