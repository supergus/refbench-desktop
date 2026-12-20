//! Thin HTTP client. This binary does not ship catalog data or corridor math.

use serde_json::{json, Value};

use crate::config::{self, Config};
use crate::oauth;

pub fn request(
    config: &Config,
    method: &str,
    path: &str,
    query: &[(&str, String)],
    body: Option<&Value>,
) -> Result<Value, String> {
    let mut live = config.clone();
    oauth::ensure_fresh_token(&mut live)?;
    match send(&live, method, path, query, body) {
        Err(err) if err.contains("refbench API 401") && live.oauth_refresh_token.is_some() => {
            live.oauth_expires_at = Some("1970-01-01T00:00:00Z".into());
            oauth::ensure_fresh_token(&mut live)?;
            send(&live, method, path, query, body)
        }
        other => other,
    }
}

fn send(
    config: &Config,
    method: &str,
    path: &str,
    query: &[(&str, String)],
    body: Option<&Value>,
) -> Result<Value, String> {
    let mut url = format!("{}{}", config.api_url, path);
    if !query.is_empty() {
        let mut first = true;
        url.push('?');
        for (key, value) in query {
            if value.is_empty() {
                continue;
            }
            if !first {
                url.push('&');
            }
            first = false;
            url.push_str(&urlencoding(key));
            url.push('=');
            url.push_str(&urlencoding(value));
        }
        if url.ends_with('?') {
            url.pop();
        }
    }
    let key = bearer_token(config)?;
    let response = match method {
        "GET" => ureq::get(&url)
            .set("Authorization", &format!("Bearer {key}"))
            .set("Accept", "application/json")
            .call(),
        "POST" => ureq::post(&url)
            .set("Authorization", &format!("Bearer {key}"))
            .set("Accept", "application/json")
            .set("Content-Type", "application/json")
            .send_json(body.unwrap_or(&json!({}))),
        other => return Err(format!("unsupported method {other}")),
    };
    match response {
        Ok(response) => response
            .into_json()
            .map_err(|err| format!("API response was not JSON: {err}")),
        Err(ureq::Error::Status(status, response)) => {
            let text = response.into_string().unwrap_or_default();
            Err(format!("refbench API {status}: {text}"))
        }
        Err(err) => Err(format!("refbench API request failed: {err}")),
    }
}

pub fn bearer_token(config: &Config) -> Result<String, String> {
    if let Some(token) = config
        .oauth_access_token
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        if !oauth::needs_refresh(
            Some(token),
            config.oauth_expires_at.as_deref(),
            chrono::Utc::now().timestamp(),
        ) {
            return Ok(token.to_string());
        }
    }
    if let Some(key) = config.api_key.as_deref().filter(|value| !value.is_empty()) {
        return Ok(key.to_string());
    }
    if let Some(token) = config
        .oauth_access_token
        .as_deref()
        .filter(|value| !value.is_empty())
    {
        return Ok(token.to_string());
    }
    Err(format!(
        "not signed in. Sign in, or set REFBENCH_API_KEY / api_key in {}",
        config.path.display()
    ))
}

fn urlencoding(value: &str) -> String {
    oauth::urlencoding(value)
}

pub fn load() -> Config {
    config::load()
}

/// Curated reference bundle shown in the desktop picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectionChoice {
    pub slug: String,
    pub name: String,
    pub genre: Option<String>,
    pub era: Option<String>,
    pub n_tracks: i64,
}

impl CollectionChoice {
    pub fn label(&self) -> String {
        let genre = self
            .genre
            .as_deref()
            .filter(|value| !value.is_empty())
            .unwrap_or("mixed");
        let era = self
            .era
            .as_deref()
            .filter(|value| !value.is_empty())
            .unwrap_or("mixed");
        format!(
            "{} ({}, {}, {} tracks)",
            self.name, genre, era, self.n_tracks
        )
    }
}

/// Catalog track shown in the desktop search results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackChoice {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub genre: Option<String>,
    pub era: Option<String>,
}

impl TrackChoice {
    pub fn label(&self) -> String {
        let genre = self
            .genre
            .as_deref()
            .filter(|value| !value.is_empty())
            .unwrap_or("mixed");
        let era = self
            .era
            .as_deref()
            .filter(|value| !value.is_empty())
            .unwrap_or("mixed");
        format!("{} — {} ({}, {})", self.title, self.artist, genre, era)
    }
}

/// Read-only catalog list. Uses the signed-in session or saved API key.
pub fn list_collections(config: &Config) -> Result<Vec<CollectionChoice>, String> {
    let body = request(config, "GET", "/v1/collections", &[], None)?;
    parse_collections(&body)
}

/// Read-only catalog search. `limit` is capped at 20 to match the desktop picker.
pub fn search_tracks(config: &Config, query: &str, limit: u32) -> Result<Vec<TrackChoice>, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("enter a track title, artist, or album to search".into());
    }
    let limit = limit.clamp(1, 20);
    let body = request(
        config,
        "GET",
        "/v1/tracks",
        &[("q", q.to_string()), ("limit", limit.to_string())],
        None,
    )?;
    parse_tracks(&body)
}

pub fn parse_collections(body: &Value) -> Result<Vec<CollectionChoice>, String> {
    let items = body
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| "collections response is missing items".to_string())?;
    let mut out = Vec::new();
    for item in items {
        let slug = item
            .get("slug")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if slug.is_empty() {
            continue;
        }
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or(slug.as_str())
            .to_string();
        out.push(CollectionChoice {
            slug,
            name,
            genre: optional_text(item, "genre"),
            era: optional_text(item, "era"),
            n_tracks: item
                .get("n_tracks")
                .and_then(Value::as_i64)
                .or_else(|| item.get("n").and_then(Value::as_i64))
                .unwrap_or(0),
        });
    }
    Ok(out)
}

pub fn parse_tracks(body: &Value) -> Result<Vec<TrackChoice>, String> {
    let items = body
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| "tracks response is missing items".to_string())?;
    let mut out = Vec::new();
    for item in items {
        let id = item
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty() {
            continue;
        }
        out.push(TrackChoice {
            id,
            title: item
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Untitled")
                .to_string(),
            artist: item
                .get("artist")
                .and_then(Value::as_str)
                .unwrap_or("Unknown artist")
                .to_string(),
            genre: optional_text(item, "genre"),
            era: optional_text(item, "era"),
        });
    }
    Ok(out)
}

fn optional_text(item: &Value, key: &str) -> Option<String> {
    item.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_collections_reads_bundle_labels() {
        let items = parse_collections(&json!({
            "items": [{
                "slug": "example-loud-rock",
                "name": "Example loud rock",
                "genre": "rock",
                "era": "1990s",
                "n_tracks": 4
            }],
            "total": 1
        }))
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            items[0].label(),
            "Example loud rock (rock, 1990s, 4 tracks)"
        );
    }

    #[test]
    fn parse_tracks_reads_search_labels() {
        let items = parse_tracks(&json!({
            "items": [{
                "id": "ex_rock_01",
                "title": "Night Bus",
                "artist": "Example Artist",
                "genre": "rock",
                "era": "1990s"
            }]
        }))
        .unwrap();
        assert_eq!(items[0].id, "ex_rock_01");
        assert_eq!(items[0].label(), "Night Bus — Example Artist (rock, 1990s)");
    }
}
