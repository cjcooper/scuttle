//! Tags of a repository on any registry other than Docker Hub (which has
//! its own richer API, see `hub.rs`): the registry API's tag list
//! (`/v2/<repo>/tags/list`), signed in the way docker would be, and for ECR
//! `aws ecr describe-images`, which adds push dates and sizes.
//!
//! Credentials come from docker's credential helper or config.json and go
//! to curl on stdin, never on its command line.

use std::process::Stdio;
use std::time::Duration;

use base64::Engine;
use serde::Serialize;
use tauri::State;
use tokio::io::AsyncWriteExt;

use crate::aws;
use crate::error::{AppError, Result};
use crate::process;
use crate::state::AppState;

/// Tag lists are fetched whole (registries can't filter), up to this many.
const MAX_TAGS: usize = 5000;
const PAGE: usize = 1000;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RegistryTag {
    pub name: String,
    /// When it was pushed: an ISO date, or seconds since 1970 (ECR only).
    pub pushed: Option<serde_json::Value>,
    /// Compressed size in bytes (ECR only).
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryTags {
    pub registry: String,
    pub repository: String,
    pub tags: Vec<RegistryTag>,
    /// More tags exist than were fetched.
    pub truncated: bool,
    /// `ecr` (with dates and sizes) or `registry`.
    pub source: String,
}

/// `host/repo[:tag|@digest]` → (host, repo). Docker Hub names are refused:
/// they go through the Hub API.
pub fn split_repository(reference: &str) -> Result<(String, String)> {
    let reference = reference.trim();
    let host = aws::registry_of(reference);
    if host == "docker.io" {
        return Err(AppError::msg("Docker Hub repositories use the Hub search"));
    }
    let mut repo = reference
        .split_once('/')
        .map(|(_, r)| r)
        .unwrap_or_default()
        .to_string();
    if let Some(at) = repo.find('@') {
        repo.truncate(at);
    }
    // A tag is a ':' after the last '/'.
    let last = repo.rfind('/').map(|i| i + 1).unwrap_or(0);
    if let Some(colon) = repo[last..].find(':') {
        repo.truncate(last + colon);
    }
    let ok = !repo.is_empty()
        && !repo.starts_with(['/', '-', '.'])
        && repo.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-' | '/')
        });
    if !ok {
        return Err(AppError::msg(format!(
            "`{reference}` is not a repository name such as ghcr.io/org/app"
        )));
    }
    Ok((host, repo))
}

/// Newest-looking first: `latest` on top, then by version numbers, highest
/// first (registry tag lists are alphabetical and have no dates).
fn sort_tags(tags: &mut [String]) {
    fn key(t: &str) -> Vec<(u64, String)> {
        let mut out = Vec::new();
        let mut rest = t;
        while !rest.is_empty() {
            let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if digits > 0 {
                out.push((rest[..digits].parse().unwrap_or(u64::MAX), String::new()));
                rest = &rest[digits..];
            } else {
                let n = rest
                    .find(|c: char| c.is_ascii_digit())
                    .unwrap_or(rest.len());
                out.push((0, rest[..n].to_string()));
                rest = &rest[n..];
            }
        }
        out
    }
    tags.sort_by(|a, b| {
        (b == "latest")
            .cmp(&(a == "latest"))
            .then_with(|| key(b).cmp(&key(a)))
    });
}

#[derive(Debug, PartialEq)]
struct Response {
    status: u16,
    /// Lower-cased names.
    headers: Vec<(String, String)>,
    body: String,
}

impl Response {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// curl's `-D -` output: header blocks (one per redirect) then the body.
fn parse_response(out: &str) -> Result<Response> {
    let mut rest = out;
    let mut last = None;
    while rest.starts_with("HTTP/") {
        let (block, after) = rest
            .split_once("\r\n\r\n")
            .or_else(|| rest.split_once("\n\n"))
            .unwrap_or((rest, ""));
        last = Some(block);
        rest = after;
    }
    let block = last.ok_or_else(|| AppError::msg("no response from the registry"))?;
    let mut lines = block.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| AppError::msg("unreadable response from the registry"))?;
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    Ok(Response {
        status,
        headers,
        body: rest.to_string(),
    })
}

/// `Bearer realm="…",service="…",scope="…"` → ("bearer", params).
fn parse_challenge(h: &str) -> (String, Vec<(String, String)>) {
    let (scheme, rest) = h.trim().split_once(' ').unwrap_or((h.trim(), ""));
    let mut params = Vec::new();
    let mut s = rest.trim();
    while let Some((k, after)) = s.split_once('=') {
        let k = k.trim().trim_start_matches(',').trim().to_ascii_lowercase();
        let after = after.trim_start();
        let (v, next) = if let Some(q) = after.strip_prefix('"') {
            let end = q.find('"').unwrap_or(q.len());
            (&q[..end], q.get(end + 1..).unwrap_or(""))
        } else {
            let end = after.find(',').unwrap_or(after.len());
            (&after[..end], &after[end..])
        };
        params.push((k, v.to_string()));
        s = next.trim_start_matches(',').trim();
    }
    (scheme.to_ascii_lowercase(), params)
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A double-quoted string in a curl config file.
fn curl_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// Plain HTTP only for registries on this machine (e.g. `registry:2`).
fn is_local(host: &str) -> bool {
    let name = host.split(':').next().unwrap_or(host);
    matches!(name, "localhost" | "127.0.0.1")
}

/// GET `url` with an optional `Authorization` value; the header and URL go
/// to curl on stdin.
async fn get(url: &str, authorization: Option<&str>, allow_http: bool) -> Result<Response> {
    let mut cmd = process::command("curl")?;
    cmd.args(["--silent", "--show-error", "--location", "--max-time", "30"])
        .args(["--proto", if allow_http { "=http,https" } else { "=https" }])
        .args(["--dump-header", "-", "--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut config = format!("url = {}\n", curl_quote(url));
    if let Some(a) = authorization {
        config.push_str(&format!(
            "header = {}\n",
            curl_quote(&format!("Authorization: {a}"))
        ));
    }
    let mut child = cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(config.as_bytes()).await?;
    }
    let out = tokio::time::timeout(Duration::from_secs(40), child.wait_with_output())
        .await
        .map_err(|_| AppError::msg("the registry did not answer in time"))??;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(AppError::msg(format!(
            "could not reach the registry: {}",
            err.trim()
        )));
    }
    parse_response(&String::from_utf8_lossy(&out.stdout))
}

/// Docker's stored credentials for `host`: its credential helper (as
/// `profile` for ECR), else an `auth` entry in config.json.
async fn credentials(host: &str, profile: Option<&str>) -> Option<(String, String)> {
    let config = aws::docker_config()?;
    if let Some(helper) = aws::helper_in(&config, host) {
        if !helper
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return None;
        }
        let mut cmd = process::command(&format!("docker-credential-{helper}")).ok()?;
        cmd.arg("get")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(p) = profile {
            cmd.env("AWS_PROFILE", p);
        }
        let mut child = cmd.spawn().ok()?;
        let mut stdin = child.stdin.take()?;
        stdin.write_all(host.as_bytes()).await.ok()?;
        drop(stdin);
        let out = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
            .await
            .ok()?
            .ok()?;
        if out.status.success() {
            let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
            let user = v["Username"].as_str()?.to_string();
            let secret = v["Secret"].as_str()?.to_string();
            if !secret.is_empty() {
                return Some((user, secret));
            }
        }
    }
    let auths = config.get("auths")?;
    [
        host.to_string(),
        format!("https://{host}"),
        format!("https://{host}/v1/"),
    ]
    .iter()
    .find_map(|k| auths.get(k)?.get("auth")?.as_str())
    .and_then(|a| base64::engine::general_purpose::STANDARD.decode(a).ok())
    .and_then(|b| String::from_utf8(b).ok())
    .and_then(|s| {
        s.split_once(':')
            .map(|(u, p)| (u.to_string(), p.to_string()))
    })
}

fn basic(user: &str, secret: &str) -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{secret}"))
    )
}

/// The `Authorization` to use after `challenge`: a Bearer token from the
/// realm (with the stored credentials when there are any), or Basic.
async fn answer(challenge: &str, repo: &str, creds: Option<&(String, String)>) -> Result<String> {
    let (scheme, params) = parse_challenge(challenge);
    let param = |k: &str| params.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    match scheme.as_str() {
        "bearer" => {
            let realm = param("realm")
                .ok_or_else(|| AppError::msg("the registry sent no sign-in address"))?;
            if !realm.starts_with("https://") {
                return Err(AppError::msg("the registry's sign-in address is not https"));
            }
            let scope = param("scope")
                .map(str::to_string)
                .unwrap_or_else(|| format!("repository:{repo}:pull"));
            let mut url = format!("{realm}?scope={}", encode(&scope));
            if let Some(service) = param("service") {
                url.push_str(&format!("&service={}", encode(service)));
            }
            let auth = creds.map(|(u, s)| basic(u, s));
            let r = get(&url, auth.as_deref(), false).await?;
            if r.status != 200 {
                return Err(AppError::msg(if creds.is_some() {
                    format!(
                        "the registry refused the saved credentials (HTTP {})",
                        r.status
                    )
                } else {
                    "this repository needs a sign-in: add the registry under Images ▸ Registries"
                        .to_string()
                }));
            }
            let v: serde_json::Value = serde_json::from_str(&r.body)?;
            let token = v["token"]
                .as_str()
                .or_else(|| v["access_token"].as_str())
                .ok_or_else(|| AppError::msg("the registry sent no token"))?;
            Ok(format!("Bearer {token}"))
        }
        "basic" => creds.map(|(u, s)| basic(u, s)).ok_or_else(|| {
            AppError::msg("this registry needs a sign-in: add it under Images ▸ Registries")
        }),
        other => Err(AppError::msg(format!(
            "unsupported registry sign-in ({other})"
        ))),
    }
}

/// The next page from a `Link: </v2/…>; rel="next"` header.
fn next_link(r: &Response, origin: &str) -> Option<String> {
    let link = r.header("link")?;
    let target = link
        .split(';')
        .next()?
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>');
    if target.starts_with("http://") || target.starts_with("https://") {
        target.starts_with(origin).then(|| target.to_string())
    } else {
        target.starts_with('/').then(|| format!("{origin}{target}"))
    }
}

/// Every tag (up to [`MAX_TAGS`]) from the registry API.
async fn v2_tags(host: &str, repo: &str, profile: Option<&str>) -> Result<(Vec<String>, bool)> {
    let local = is_local(host);
    let origin = format!("{}://{host}", if local { "http" } else { "https" });
    let mut url = format!("{origin}/v2/{repo}/tags/list?n={PAGE}");
    let mut auth: Option<String> = None;
    let mut creds = None;
    let mut asked = false;
    let mut tags = Vec::new();
    loop {
        let mut r = get(&url, auth.as_deref(), local).await?;
        if r.status == 401 && auth.is_none() {
            let challenge = r
                .header("www-authenticate")
                .ok_or_else(|| {
                    AppError::msg("the registry asked for a sign-in without saying how")
                })?
                .to_string();
            if !asked {
                creds = credentials(host, profile).await;
                asked = true;
            }
            auth = Some(answer(&challenge, repo, creds.as_ref()).await?);
            r = get(&url, auth.as_deref(), local).await?;
        }
        match r.status {
            200 => {}
            401 | 403 => {
                return Err(AppError::msg(if creds.is_some() {
                    "the saved credentials can't list this repository's tags"
                } else {
                    "this repository needs a sign-in: add the registry under Images ▸ Registries"
                }))
            }
            404 => return Err(AppError::msg(format!("{host}/{repo} was not found"))),
            s => return Err(AppError::msg(format!("the registry answered HTTP {s}"))),
        }
        let v: serde_json::Value = serde_json::from_str(&r.body)
            .map_err(|_| AppError::msg("the registry's tag list could not be read"))?;
        tags.extend(
            v["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_str().map(str::to_string)),
        );
        match next_link(&r, &origin) {
            Some(next) if tags.len() < MAX_TAGS => url = next,
            Some(_) => return Ok((tags, true)),
            None => return Ok((tags, false)),
        }
    }
}

/// Tags from `aws ecr describe-images`, newest push first.
async fn ecr_tags(host: &str, repo: &str, profile: Option<&str>) -> Result<Vec<RegistryTag>> {
    let reg = aws::ecr_registry(&format!("{host}/{repo}"))
        .ok_or_else(|| AppError::msg("not an ECR registry"))?;
    let (Some(account), Some(region)) = (reg.account.as_deref(), reg.region.as_deref()) else {
        return Err(AppError::msg("not a private ECR registry"));
    };
    let mut cmd = process::command("aws")?;
    cmd.args(["ecr", "describe-images", "--output", "json"])
        .args([
            "--repository-name",
            repo,
            "--registry-id",
            account,
            "--region",
            region,
        ])
        .args([
            "--query",
            "imageDetails[?imageTags].{tags:imageTags,pushed:imagePushedAt,size:imageSizeInBytes}",
        ]);
    if let Some(p) = profile {
        cmd.args(["--profile", p]);
    }
    let out = process::output(cmd, Duration::from_secs(90))
        .await
        .map_err(|e| {
            let msg = e.to_string();
            let lower = msg.to_lowercase();
            match profile {
                Some(p)
                    if lower.contains("expired")
                        || lower.contains("sso")
                        || lower.contains("token") =>
                {
                    AppError::msg(format!("{} `{p}`: {}", aws::SIGN_IN_REQUIRED, msg.trim()))
                }
                _ => e,
            }
        })?;
    parse_ecr_images(&out)
}

fn parse_ecr_images(json: &str) -> Result<Vec<RegistryTag>> {
    let v: serde_json::Value = serde_json::from_str(json)?;
    let mut out: Vec<RegistryTag> = v
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|img| {
            let pushed = img.get("pushed").filter(|p| !p.is_null()).cloned();
            let size = img.get("size").and_then(|s| s.as_u64());
            img["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t.as_str())
                .map(move |t| RegistryTag {
                    name: t.to_string(),
                    pushed: pushed.clone(),
                    size,
                })
                .collect::<Vec<_>>()
        })
        .collect();
    // Seconds (CLI v1) or ISO dates (v2) both sort as pushed.
    let when = |t: &RegistryTag| match &t.pushed {
        Some(serde_json::Value::Number(n)) => n.as_f64().unwrap_or(0.0).to_string(),
        Some(serde_json::Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let numeric = out
        .iter()
        .all(|t| matches!(t.pushed, Some(serde_json::Value::Number(_))));
    if numeric {
        out.sort_by(|a, b| {
            let n = |t: &RegistryTag| t.pushed.as_ref().and_then(|p| p.as_f64()).unwrap_or(0.0);
            n(b).total_cmp(&n(a))
        });
    } else {
        out.sort_by_key(|t| std::cmp::Reverse(when(t)));
    }
    Ok(out)
}

/// A repository's tags on a registry other than Docker Hub. ECR uses the AWS
/// profile given, else the one last used for that registry.
#[tauri::command]
pub async fn registry_tags(
    state: State<'_, AppState>,
    reference: String,
    aws_profile: Option<String>,
) -> Result<RegistryTags> {
    let (host, repo) = split_repository(&reference)?;
    let ecr = aws::ecr_registry(&reference);
    let profile = aws_profile.filter(|p| !p.trim().is_empty()).or_else(|| {
        ecr.as_ref()
            .and_then(|r| state.settings().ecr_profiles.get(&r.host).cloned())
    });
    if ecr.as_ref().is_some_and(|r| r.account.is_some()) {
        match ecr_tags(&host, &repo, profile.as_deref()).await {
            Ok(tags) => {
                return Ok(RegistryTags {
                    registry: host,
                    repository: repo,
                    tags,
                    truncated: false,
                    source: "ecr".into(),
                })
            }
            Err(e) if e.to_string().starts_with(aws::SIGN_IN_REQUIRED) => return Err(e),
            // e.g. no ecr:DescribeImages permission: the registry API may still work.
            Err(_) => {}
        }
    }
    let (mut names, truncated) = v2_tags(&host, &repo, profile.as_deref()).await?;
    sort_tags(&mut names);
    Ok(RegistryTags {
        registry: host,
        repository: repo,
        tags: names
            .into_iter()
            .map(|name| RegistryTag {
                name,
                pushed: None,
                size: None,
            })
            .collect(),
        truncated,
        source: "registry".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_names() {
        let s = |r| split_repository(r).map(|(h, p)| format!("{h} {p}"));
        assert_eq!(s("ghcr.io/org/app:1.2").unwrap(), "ghcr.io org/app");
        assert_eq!(
            s("localhost:5000/app@sha256:abc").unwrap(),
            "localhost:5000 app"
        );
        assert_eq!(
            s("123456789012.dkr.ecr.us-east-1.amazonaws.com/team/api").unwrap(),
            "123456789012.dkr.ecr.us-east-1.amazonaws.com team/api"
        );
        assert!(s("redis").is_err());
        assert!(s("library/redis").is_err());
        assert!(s("ghcr.io/Org/App").is_err());
        assert!(s("ghcr.io/").is_err());
    }

    #[test]
    fn sorts_newest_looking_first() {
        let mut t: Vec<String> = ["1.9.0", "latest", "1.10.0", "1.10.0-alpine", "edge", "2"]
            .map(String::from)
            .to_vec();
        sort_tags(&mut t);
        assert_eq!(
            t,
            ["latest", "2", "1.10.0-alpine", "1.10.0", "1.9.0", "edge"]
        );
    }

    #[test]
    fn parses_curl_output() {
        let out = "HTTP/1.1 301 Moved\r\nLocation: /x\r\n\r\nHTTP/2 401\r\nwww-authenticate: Bearer realm=\"https://ghcr.io/token\",service=\"ghcr.io\",scope=\"repository:org/app:pull\"\r\n\r\n{\"errors\":[]}";
        let r = parse_response(out).unwrap();
        assert_eq!(r.status, 401);
        assert_eq!(r.body, "{\"errors\":[]}");
        let (scheme, params) = parse_challenge(r.header("www-authenticate").unwrap());
        assert_eq!(scheme, "bearer");
        assert_eq!(
            params,
            [
                ("realm".to_string(), "https://ghcr.io/token".to_string()),
                ("service".into(), "ghcr.io".into()),
                ("scope".into(), "repository:org/app:pull".into())
            ]
        );
        assert_eq!(parse_challenge("Basic realm=\"x\"").0, "basic");
    }

    #[test]
    fn follows_next_links() {
        let r = Response {
            status: 200,
            headers: vec![(
                "link".into(),
                "</v2/org/app/tags/list?last=b&n=1000>; rel=\"next\"".into(),
            )],
            body: String::new(),
        };
        assert_eq!(
            next_link(&r, "https://ghcr.io").as_deref(),
            Some("https://ghcr.io/v2/org/app/tags/list?last=b&n=1000")
        );
        let elsewhere = Response {
            headers: vec![(
                "link".into(),
                "<https://evil.example/v2/x>; rel=\"next\"".into(),
            )],
            ..r
        };
        assert_eq!(next_link(&elsewhere, "https://ghcr.io"), None);
    }

    #[test]
    fn quoting_and_encoding() {
        assert_eq!(curl_quote(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(
            encode("repository:org/app:pull"),
            "repository%3Aorg%2Fapp%3Apull"
        );
        assert!(is_local("localhost:5000") && is_local("127.0.0.1") && !is_local("ghcr.io"));
    }

    #[test]
    fn parses_ecr_images() {
        let json = r#"[{"tags":["v1","stable"],"pushed":"2026-11-01T10:00:00-05:00","size":1000},
                       {"tags":["v2"],"pushed":"2026-12-01T10:00:00-05:00","size":2000}]"#;
        let t = parse_ecr_images(json).unwrap();
        assert_eq!(
            t.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["v2", "v1", "stable"]
        );
        assert_eq!(t[0].size, Some(2000));
        let v1 =
            r#"[{"tags":["old"],"pushed":1700000000.0},{"tags":["new"],"pushed":1800000000.5}]"#;
        let t = parse_ecr_images(v1).unwrap();
        assert_eq!(t[0].name, "new");
    }

    /// Live, read-only: a public GHCR repository's tags (anonymous token).
    /// `cargo test live_registry_tags -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_registry_tags() {
        let (tags, truncated) = v2_tags("ghcr.io", "linuxcontainers/alpine", None)
            .await
            .unwrap();
        println!(
            "{} tags, truncated {truncated}: {:?}",
            tags.len(),
            &tags[..tags.len().min(10)]
        );
        assert!(!tags.is_empty());
    }
}
