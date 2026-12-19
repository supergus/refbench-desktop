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
        "not signed in. Run `refbench login`, or set REFBENCH_API_KEY / api_key in {}",
        config.path.display()
    ))
}

fn urlencoding(value: &str) -> String {
    oauth::urlencoding(value)
}

pub fn load() -> Config {
    config::load()
}
