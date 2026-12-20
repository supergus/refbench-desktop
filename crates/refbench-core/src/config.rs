//! API URL, optional API key, and OAuth session. Secrets are never printed.

use std::fs;
use std::io::Write;
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileConfig {
    pub api_url: Option<String>,
    pub api_key: Option<String>,
    pub mcp_url: Option<String>,
    pub oauth_access_token: Option<String>,
    pub oauth_refresh_token: Option<String>,
    pub oauth_expires_at: Option<String>,
    pub oauth_client_id: Option<String>,
    pub oauth_redirect_uri: Option<String>,
    pub email: Option<String>,
    pub auto_sync: Option<bool>,
    pub aac_check: Option<bool>,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub api_url: String,
    pub api_key: Option<String>,
    pub mcp_url: String,
    pub oauth_access_token: Option<String>,
    pub oauth_refresh_token: Option<String>,
    pub oauth_expires_at: Option<String>,
    pub oauth_client_id: Option<String>,
    pub oauth_redirect_uri: Option<String>,
    pub email: Option<String>,
    /// Raw `auto_sync` from the config file. `None` means the key was omitted.
    pub auto_sync: Option<bool>,
    /// Opt-in local AAC-256 true-peak check. Default off when omitted.
    pub aac_check: bool,
    pub path: PathBuf,
}

pub fn config_path() -> PathBuf {
    if let Some(home) = std::env::var_os("REFBENCH_HOME") {
        return PathBuf::from(home).join("config.toml");
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".refbench").join("config.toml")
}

pub const DEFAULT_API_URL: &str = "https://api.refbench.app";
pub const DEFAULT_MCP_URL: &str = "https://mcp.refbench.app";

pub fn load() -> Config {
    let path = config_path();
    let file = read_file(&path);
    resolve(path, file)
}

pub fn update(api_url: Option<&str>, api_key: Option<&str>) -> Result<Config, String> {
    let path = config_path();
    let mut file = read_file(&path);
    if let Some(url) = api_url {
        file.api_url = Some(url.trim_end_matches('/').to_string());
    }
    if let Some(key) = api_key {
        file.api_key = Some(key.to_string());
    }
    write_file(&path, &file)?;
    Ok(load())
}

pub fn save_oauth(
    access_token: &str,
    refresh_token: Option<&str>,
    expires_at: &str,
    client_id: &str,
    redirect_uri: Option<&str>,
    mcp_url: &str,
    email: Option<&str>,
) -> Result<Config, String> {
    let path = config_path();
    let mut file = read_file(&path);
    file.oauth_access_token = Some(access_token.to_string());
    file.oauth_refresh_token = refresh_token.map(str::to_string);
    file.oauth_expires_at = Some(expires_at.to_string());
    file.oauth_client_id = Some(client_id.to_string());
    if let Some(uri) = redirect_uri {
        file.oauth_redirect_uri = Some(uri.to_string());
    }
    file.mcp_url = Some(mcp_url.trim_end_matches('/').to_string());
    if let Some(value) = email {
        file.email = Some(value.to_string());
    }
    write_file(&path, &file)?;
    Ok(load())
}

pub fn save_tokens(
    access_token: &str,
    refresh_token: Option<&str>,
    expires_at: &str,
) -> Result<Config, String> {
    let path = config_path();
    let mut file = read_file(&path);
    file.oauth_access_token = Some(access_token.to_string());
    if let Some(refresh) = refresh_token {
        file.oauth_refresh_token = Some(refresh.to_string());
    }
    file.oauth_expires_at = Some(expires_at.to_string());
    write_file(&path, &file)?;
    Ok(load())
}

pub fn clear_oauth() -> Result<Config, String> {
    let path = config_path();
    let mut file = read_file(&path);
    file.oauth_access_token = None;
    file.oauth_refresh_token = None;
    file.oauth_expires_at = None;
    file.email = None;
    write_file(&path, &file)?;
    Ok(load())
}

pub fn parse_config(text: &str) -> FileConfig {
    let mut file = FileConfig::default();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let raw = value.trim();
        let value = unquote(raw);
        match key {
            "api_url" => file.api_url = Some(value),
            "api_key" => file.api_key = Some(value),
            "mcp_url" => file.mcp_url = Some(value),
            "oauth_access_token" => file.oauth_access_token = Some(value),
            "oauth_refresh_token" => file.oauth_refresh_token = Some(value),
            "oauth_expires_at" => file.oauth_expires_at = Some(value),
            "oauth_client_id" => file.oauth_client_id = Some(value),
            "oauth_redirect_uri" => file.oauth_redirect_uri = Some(value),
            "email" => file.email = Some(value),
            "auto_sync" => file.auto_sync = Some(parse_bool(&value)),
            "aac_check" => file.aac_check = Some(parse_bool(&value)),
            _ => {}
        }
    }
    file
}

pub fn format_config(file: &FileConfig) -> String {
    let mut text = String::new();
    push_quoted(&mut text, "api_url", file.api_url.as_deref());
    push_quoted(&mut text, "api_key", file.api_key.as_deref());
    push_quoted(&mut text, "mcp_url", file.mcp_url.as_deref());
    push_quoted(
        &mut text,
        "oauth_access_token",
        file.oauth_access_token.as_deref(),
    );
    push_quoted(
        &mut text,
        "oauth_refresh_token",
        file.oauth_refresh_token.as_deref(),
    );
    push_quoted(
        &mut text,
        "oauth_expires_at",
        file.oauth_expires_at.as_deref(),
    );
    push_quoted(
        &mut text,
        "oauth_client_id",
        file.oauth_client_id.as_deref(),
    );
    push_quoted(
        &mut text,
        "oauth_redirect_uri",
        file.oauth_redirect_uri.as_deref(),
    );
    push_quoted(&mut text, "email", file.email.as_deref());
    if let Some(flag) = file.auto_sync {
        text.push_str(&format!("auto_sync = {flag}\n"));
    }
    if let Some(flag) = file.aac_check {
        text.push_str(&format!("aac_check = {flag}\n"));
    }
    text
}

fn read_file(path: &PathBuf) -> FileConfig {
    fs::read_to_string(path)
        .map(|text| parse_config(&text))
        .unwrap_or_default()
}

fn write_file(path: &PathBuf, file: &FileConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let text = format_config(file);
    let mut handle = fs::File::create(path).map_err(|err| err.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    handle
        .write_all(text.as_bytes())
        .map_err(|err| err.to_string())?;
    Ok(())
}

fn resolve(path: PathBuf, file: FileConfig) -> Config {
    let api_url = std::env::var("REFBENCH_API_URL")
        .ok()
        .filter(|value| !value.is_empty())
        .or(file.api_url)
        .unwrap_or_else(|| DEFAULT_API_URL.to_string());
    let api_key = std::env::var("REFBENCH_API_KEY")
        .ok()
        .filter(|value| !value.is_empty())
        .or(file.api_key);
    let mcp_url = std::env::var("REFBENCH_MCP_URL")
        .ok()
        .filter(|value| !value.is_empty())
        .or(file.mcp_url)
        .unwrap_or_else(|| DEFAULT_MCP_URL.to_string());
    Config {
        api_url: api_url.trim_end_matches('/').to_string(),
        api_key,
        mcp_url: mcp_url.trim_end_matches('/').to_string(),
        oauth_access_token: file.oauth_access_token.filter(|value| !value.is_empty()),
        oauth_refresh_token: file.oauth_refresh_token.filter(|value| !value.is_empty()),
        oauth_expires_at: file.oauth_expires_at.filter(|value| !value.is_empty()),
        oauth_client_id: file.oauth_client_id.filter(|value| !value.is_empty()),
        oauth_redirect_uri: file.oauth_redirect_uri.filter(|value| !value.is_empty()),
        email: file.email.filter(|value| !value.is_empty()),
        auto_sync: file.auto_sync,
        aac_check: file.aac_check.unwrap_or(false),
        path,
    }
}

fn push_quoted(text: &mut String, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        text.push_str(&format!("{key} = \"{}\"\n", escape(value)));
    }
}

fn parse_bool(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "true" | "1" | "yes" | "on"
    )
}

fn unquote(value: &str) -> String {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        let inner = &value[1..value.len() - 1];
        let mut out = String::new();
        let mut escaped = false;
        for ch in inner.chars() {
            if escaped {
                out.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else {
                out.push(ch);
            }
        }
        out
    } else {
        value.to_string()
    }
}

fn escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn describe(config: &Config) -> String {
    let key = if config
        .api_key
        .as_ref()
        .is_some_and(|value| !value.is_empty())
    {
        "stored"
    } else {
        "missing"
    };
    let oauth = if config
        .oauth_access_token
        .as_ref()
        .is_some_and(|value| !value.is_empty())
    {
        "stored"
    } else {
        "missing"
    };
    let email = config.email.as_deref().unwrap_or("none");
    let auto_sync = match config.auto_sync {
        Some(true) => "true",
        Some(false) => "false",
        None => "unset",
    };
    format!(
        "api_url: {}\nmcp_url: {}\napi_key_path: {}\napi_key: {}\noauth: {}\nemail: {}\nauto_sync: {}\naac_check: {}\n",
        config.api_url,
        config.mcp_url,
        config.path.display(),
        key,
        oauth,
        email,
        auto_sync,
        config.aac_check
    )
}

pub fn logged_in(config: &Config) -> bool {
    config
        .oauth_access_token
        .as_ref()
        .is_some_and(|value| !value.is_empty())
        || config
            .oauth_refresh_token
            .as_ref()
            .is_some_and(|value| !value.is_empty())
}

pub fn has_api_key(config: &Config) -> bool {
    config
        .api_key
        .as_ref()
        .is_some_and(|value| !value.is_empty())
}

pub fn signed_in(config: &Config) -> bool {
    logged_in(config) || has_api_key(config)
}

pub fn status_line(config: &Config) -> String {
    if logged_in(config) {
        match config.email.as_deref() {
            Some(email) => format!("Signed in as {email}"),
            None => "Signed in".to_string(),
        }
    } else if has_api_key(config) {
        "Signed in (API key)".to_string()
    } else {
        "Not signed in".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{format_config, parse_config, FileConfig, DEFAULT_API_URL, DEFAULT_MCP_URL};

    #[test]
    fn default_api_url_is_refbench_app() {
        assert_eq!(DEFAULT_API_URL, "https://api.refbench.app");
        assert_eq!(DEFAULT_MCP_URL, "https://mcp.refbench.app");
    }

    #[test]
    fn config_toml_round_trip_preserves_api_key_and_oauth_fields() {
        let original = FileConfig {
            api_url: Some("https://api.refbench.app".into()),
            api_key: Some("rb_local_placeholder".into()),
            mcp_url: Some("https://mcp.refbench.app".into()),
            oauth_access_token: Some("rbo_access".into()),
            oauth_refresh_token: Some("rbr_refresh".into()),
            oauth_expires_at: Some("2026-12-19T19:00:00Z".into()),
            oauth_client_id: Some("rbcli_example".into()),
            oauth_redirect_uri: Some("http://127.0.0.1:9876/callback".into()),
            email: Some("mixer@example.com".into()),
            auto_sync: Some(true),
            aac_check: Some(false),
        };
        let text = format_config(&original);
        assert!(text.contains("api_key = \"rb_local_placeholder\""));
        assert!(text.contains("oauth_access_token = \"rbo_access\""));
        assert!(text.contains("auto_sync = true"));
        assert!(text.contains("aac_check = false"));
        let parsed = parse_config(&text);
        assert_eq!(parsed, original);
        let legacy =
            parse_config("api_url = \"https://api.refbench.app\"\napi_key = \"rb_legacy\"\n");
        assert_eq!(legacy.api_key.as_deref(), Some("rb_legacy"));
        assert!(legacy.oauth_access_token.is_none());
        assert!(legacy.aac_check.is_none());
    }
}
