//! A plain-text diagnostics report for troubleshooting: versions, engine
//! and provider state, the profile's config and the VM's recent log, plus
//! the app's activity log. Home paths become `~` and `env:` values in
//! colima.yaml are redacted; the user reviews it before copying or saving.

use std::fmt::Write as _;
use std::path::Path;
use std::time::Duration;

use tauri::{AppHandle, Manager};

use crate::error::Result;
use crate::process;
use crate::state::AppState;

const STEP_TIMEOUT: Duration = Duration::from_secs(20);
const LOG_LINES: usize = 200;

/// Replace values under a top-level `env:` mapping with `<redacted>`.
pub fn redact_env(yaml: &str) -> String {
    let mut out = Vec::new();
    let mut in_env = false;
    for line in yaml.lines() {
        let indented = line.starts_with([' ', '\t']);
        if !indented && !line.trim().is_empty() {
            in_env = line.trim_end() == "env:" || line.starts_with("env:");
            // `env: {A: b}` inline: hide it whole.
            if in_env && line.trim_end() != "env:" && line.trim_end() != "env: {}" {
                out.push("env: <redacted>".to_string());
                in_env = false;
                continue;
            }
            out.push(line.to_string());
            continue;
        }
        if in_env && !line.trim().is_empty() && !line.trim_start().starts_with('#') {
            // `KEY: value`, or a continuation of a multi-line value.
            match line.split_once(':') {
                Some((key, _)) => out.push(format!("{key}: <redacted>")),
                None => {
                    let indent = line.len() - line.trim_start().len();
                    out.push(format!("{}<redacted>", &line[..indent]));
                }
            }
            continue;
        }
        out.push(line.to_string());
    }
    out.join("\n")
}

/// `$HOME` → `~`, so the report doesn't carry the user name in every path.
pub fn tidy_home(text: &str, home: Option<&str>) -> String {
    match home.filter(|h| h.len() > 1) {
        Some(h) => text.replace(h, "~"),
        None => text.to_string(),
    }
}

fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

fn section(out: &mut String, title: &str, body: &str) {
    let _ = writeln!(out, "\n===== {title} =====\n{}", body.trim_end());
}

async fn run(program: &str, args: &[&str]) -> String {
    let cmd = match process::command(program) {
        Ok(mut c) => {
            c.args(args);
            c
        }
        Err(e) => return format!("(not run: {e})"),
    };
    match process::output(cmd, STEP_TIMEOUT).await {
        Ok(s) => s,
        Err(e) => format!("(failed: {e})"),
    }
}

fn read_tail(path: &Path, n: usize) -> String {
    match std::fs::read(path) {
        Ok(bytes) => tail(&String::from_utf8_lossy(&bytes), n),
        Err(e) => format!("(could not read {}: {e})", path.display()),
    }
}

/// Build the report. `activity` is the dashboard's activity log.
#[tauri::command]
pub async fn diagnostics_report(app: AppHandle, activity: Option<String>) -> Result<String> {
    let state = app.state::<AppState>();
    let (provider, profile) = state.current()?;
    let mut out = String::new();
    let info = app.package_info();
    let _ = writeln!(
        out,
        "Scuttle {} diagnostics, {}\nProvider: {} ({}), profile `{profile}`",
        info.version,
        chrono_like_now(),
        provider.name(),
        provider.id()
    );

    section(
        &mut out,
        "macOS",
        &format!(
            "{}{}CPUs: {}Memory bytes: {}",
            run("sw_vers", &[]).await,
            run("uname", &["-m"]).await,
            run("sysctl", &["-n", "hw.ncpu"]).await,
            run("sysctl", &["-n", "hw.memsize"]).await
        ),
    );

    match provider.id() {
        "colima" => {
            section(
                &mut out,
                "colima version",
                &run("colima", &["version"]).await,
            );
            section(&mut out, "colima list", &run("colima", &["list"]).await);
            section(
                &mut out,
                &format!("colima status -p {profile}"),
                &run("colima", &["status", "--extended", "-p", &profile]).await,
            );
            if let Ok(path) = crate::colima_config::config_path(&profile) {
                let body = match std::fs::read_to_string(&path) {
                    Ok(y) => redact_env(&y),
                    Err(e) => format!("(could not read: {e})"),
                };
                section(&mut out, "colima.yaml (env values redacted)", &body);
            }
            if let Ok((vm_dir, _)) = crate::colima_config::profile_paths(&profile) {
                section(
                    &mut out,
                    &format!("VM log (last {LOG_LINES} lines of ha.stderr.log)"),
                    &read_tail(&vm_dir.join("ha.stderr.log"), LOG_LINES),
                );
            }
        }
        "podman" => {
            section(
                &mut out,
                "podman version",
                &run("podman", &["version"]).await,
            );
            section(
                &mut out,
                "podman machine list",
                &run("podman", &["machine", "list"]).await,
            );
            section(
                &mut out,
                &format!("podman machine inspect {profile}"),
                &run("podman", &["machine", "inspect", &profile]).await,
            );
        }
        _ => {}
    }

    match state.docker().await {
        Ok(docker) => {
            for (title, args) in [
                ("docker version", &["version"][..]),
                ("docker info", &["info"][..]),
                ("docker context ls", &["context", "ls"][..]),
                ("docker system df", &["system", "df"][..]),
                ("docker buildx ls", &["buildx", "ls"][..]),
            ] {
                let body = match docker.cli(args) {
                    Ok(cmd) => process::output(cmd, STEP_TIMEOUT)
                        .await
                        .unwrap_or_else(|e| format!("(failed: {e})")),
                    Err(e) => format!("(not run: {e})"),
                };
                section(&mut out, title, &body);
            }
        }
        Err(e) => section(&mut out, "docker", &format!("(no engine: {e})")),
    }

    if let Some(a) = activity.filter(|a| !a.trim().is_empty()) {
        section(
            &mut out,
            "Scuttle activity log (most recent)",
            &tail(&a, 300),
        );
    }

    let home = std::env::var("HOME").ok();
    Ok(tidy_home(&out, home.as_deref()))
}

/// Local time as `date` prints it (no date crate in this app).
fn chrono_like_now() -> String {
    std::process::Command::new("date")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Write the report to a file the user chose.
#[tauri::command]
pub fn diagnostics_save(file: String, report: String) -> Result<()> {
    std::fs::write(file, report)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_env() {
        let yaml = "cpu: 4\nenv:\n  TOKEN: abc123\n  # comment: keep\n  PROXY: \"http://u:p@h\"\nmemory: 8\n";
        let r = redact_env(yaml);
        assert!(r.contains("TOKEN: <redacted>"));
        assert!(r.contains("PROXY: <redacted>"));
        assert!(!r.contains("abc123") && !r.contains("u:p@h"));
        assert!(r.contains("  # comment: keep"));
        assert!(r.contains("memory: 8") && r.contains("cpu: 4"));
        assert_eq!(redact_env("env: {A: secret}"), "env: <redacted>");
        assert_eq!(redact_env("env: {}"), "env: {}");
        let block = redact_env("env:\n  CERT: |\n    secret-line\nx: 1");
        assert!(!block.contains("secret-line"), "{block}");
    }

    #[test]
    fn tidies_home() {
        assert_eq!(
            tidy_home("/Users/me/.colima/x and /Users/me", Some("/Users/me")),
            "~/.colima/x and ~"
        );
        assert_eq!(tidy_home("/", Some("/")), "/");
    }

    #[test]
    fn tails() {
        assert_eq!(tail("a\nb\nc", 2), "b\nc");
        assert_eq!(tail("a", 5), "a");
    }
}
