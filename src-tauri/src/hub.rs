//! Docker Hub: search (through the engine, `docker search`) and a
//! repository's tags (Hub's public API, fetched with curl).

use serde::{Deserialize, Serialize};
use tauri::State;

use crate::error::{AppError, Result};
use crate::process;
use crate::state::AppState;

const HUB_API: &str = "https://hub.docker.com/v2/namespaces";
const TAGS_PER_PAGE: u32 = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all(serialize = "camelCase", deserialize = "PascalCase"))]
pub struct HubRepo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// The CLI prints these as strings.
    #[serde(default, deserialize_with = "flexible_u64")]
    pub star_count: u64,
    #[serde(default, deserialize_with = "flexible_bool")]
    pub is_official: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HubTag {
    pub name: String,
    pub size: Option<u64>,
    pub last_updated: Option<String>,
    /// `os/arch[/variant]` for each image in the tag.
    pub platforms: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HubTags {
    pub count: u64,
    pub tags: Vec<HubTag>,
    pub more: bool,
}

fn flexible_u64<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<u64, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Number(n) => n.as_u64().unwrap_or(0),
        serde_json::Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    })
}

fn flexible_bool<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<bool, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::Bool(b) => b,
        serde_json::Value::String(s) => matches!(s.trim(), "true" | "[OK]"),
        _ => false,
    })
}

/// `redis` → `(library, redis)`, `bitnami/redis` → `(bitnami, redis)`.
/// Only Docker Hub names: lowercase letters, digits, `.`, `_`, `-`.
pub fn hub_repository(name: &str) -> Result<(String, String)> {
    let name = name.trim();
    let name = name
        .strip_prefix("docker.io/")
        .or_else(|| name.strip_prefix("index.docker.io/"))
        .unwrap_or(name);
    let parts: Vec<&str> = name.split('/').collect();
    let (ns, repo) = match parts.as_slice() {
        [repo] => ("library", *repo),
        [ns, repo] => (*ns, *repo),
        _ => {
            return Err(AppError::msg(format!(
                "{name} is not a Docker Hub repository"
            )))
        }
    };
    let ok = |s: &str| {
        !s.is_empty()
            && s.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-')
            })
    };
    if ok(ns) && ok(repo) {
        Ok((ns.to_string(), repo.to_string()))
    } else {
        Err(AppError::msg(format!(
            "{name} is not a Docker Hub repository"
        )))
    }
}

/// Parse a page of Hub's tag list.
pub fn parse_tags(json: &str) -> Result<HubTags> {
    let v: serde_json::Value = serde_json::from_str(json)?;
    let tags = v["results"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|t| {
                    let name = t["name"].as_str()?.to_string();
                    let mut platforms: Vec<String> = t["images"]
                        .as_array()
                        .map(|imgs| {
                            imgs.iter()
                                .filter_map(|i| {
                                    let os = i["os"]
                                        .as_str()
                                        .filter(|s| !s.is_empty() && *s != "unknown")?;
                                    let arch = i["architecture"]
                                        .as_str()
                                        .filter(|s| !s.is_empty() && *s != "unknown")?;
                                    Some(match i["variant"].as_str().filter(|s| !s.is_empty()) {
                                        Some(v) => format!("{os}/{arch}/{v}"),
                                        None => format!("{os}/{arch}"),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    platforms.sort();
                    platforms.dedup();
                    Some(HubTag {
                        name,
                        size: t["full_size"].as_u64(),
                        last_updated: t["last_updated"].as_str().map(str::to_string),
                        platforms,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(HubTags {
        count: v["count"].as_u64().unwrap_or(0),
        tags,
        more: v["next"].as_str().is_some_and(|s| !s.is_empty()),
    })
}

/// `docker search`: Docker Hub repositories matching `term`.
#[tauri::command]
pub async fn hub_search(state: State<'_, AppState>, term: String) -> Result<Vec<HubRepo>> {
    let term = term.trim();
    if term.is_empty() {
        return Ok(Vec::new());
    }
    let docker = state.docker().await?;
    let cmd = docker.cli(&[
        "search",
        "--no-trunc",
        "--limit",
        "50",
        "--format",
        "{{json .}}",
        term,
    ])?;
    let out = process::output(cmd, process::QUICK).await?;
    out.lines()
        .map(str::trim)
        .filter(|l| l.starts_with('{'))
        .map(|l| serde_json::from_str(l).map_err(AppError::from))
        .collect()
}

/// A page of a Hub repository's tags, most recently pushed first;
/// `filter` keeps tags whose name contains it.
#[tauri::command]
pub async fn hub_tags(
    repository: String,
    filter: Option<String>,
    page: Option<u32>,
) -> Result<HubTags> {
    let (ns, repo) = hub_repository(&repository)?;
    let mut url = format!(
        "{HUB_API}/{ns}/repositories/{repo}/tags?page_size={TAGS_PER_PAGE}&page={}&ordering=last_updated",
        page.unwrap_or(1).max(1)
    );
    if let Some(f) = filter.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
        if !f
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Err(AppError::msg(
                "Tag filters use letters, digits, '.', '_' and '-'",
            ));
        }
        url.push_str("&name=");
        url.push_str(f);
    }
    let mut cmd = process::command("curl")?;
    cmd.args([
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
    ])
    .args(["--max-time", "20", &url]);
    let out = process::output(cmd, process::QUICK).await.map_err(|e| {
        let e = e.to_string();
        if e.contains("404") {
            AppError::msg(format!("{repository} was not found on Docker Hub"))
        } else {
            AppError::msg(format!("Docker Hub: {e}"))
        }
    })?;
    parse_tags(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_names() {
        assert_eq!(
            hub_repository("redis").unwrap(),
            ("library".into(), "redis".into())
        );
        assert_eq!(
            hub_repository("docker.io/bitnami/redis").unwrap(),
            ("bitnami".into(), "redis".into())
        );
        assert!(hub_repository("ghcr.io/a/b").is_err());
        assert!(hub_repository("Redis").is_err());
        assert!(hub_repository("a/b?x=1").is_err());
        assert!(hub_repository("").is_err());
    }

    #[test]
    fn parses_search_lines() {
        let r: HubRepo = serde_json::from_str(
            r#"{"Description":"Redis is fast","IsOfficial":"true","Name":"redis","StarCount":"13645"}"#,
        )
        .unwrap();
        assert!(r.is_official);
        assert_eq!(r.star_count, 13645);
        let r: HubRepo =
            serde_json::from_str(r#"{"Name":"x/y","StarCount":3,"IsOfficial":false}"#).unwrap();
        assert!(!r.is_official);
        assert_eq!(r.star_count, 3);
    }

    #[test]
    fn parses_tag_pages() {
        let page = r#"{"count":2,"next":"https://hub.docker.com/v2/...page=2","results":[
            {"name":"alpine","full_size":36639190,"last_updated":"2026-12-11T06:06:48Z",
             "images":[{"architecture":"amd64","os":"linux"},{"architecture":"arm64","variant":"v8","os":"linux"},
                       {"architecture":"unknown","os":"unknown"}]},
            {"name":"old"}]}"#;
        let t = parse_tags(page).unwrap();
        assert!(t.more);
        assert_eq!(t.count, 2);
        assert_eq!(t.tags[0].platforms, vec!["linux/amd64", "linux/arm64/v8"]);
        assert_eq!(t.tags[0].size, Some(36639190));
        assert_eq!(t.tags[1].size, None);
        assert!(
            !parse_tags(r#"{"count":0,"next":null,"results":[]}"#)
                .unwrap()
                .more
        );
    }

    /// Fetches from Docker Hub: `cargo test live_hub -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn live_hub_tags() {
        let t = hub_tags("redis".into(), Some("alpine".into()), None)
            .await
            .unwrap();
        println!("{} tags, more={}", t.count, t.more);
        for tag in t.tags.iter().take(3) {
            println!("  {} {:?} {}", tag.name, tag.size, tag.platforms.join(","));
        }
        assert!(!t.tags.is_empty());
    }
}
