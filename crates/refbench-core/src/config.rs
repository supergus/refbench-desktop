//! API URL, optional API key, and OAuth session. Secrets are never printed.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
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
    /// Last known `/v1/auth/me` plan. Cleared on logout.
    pub plan: Option<String>,
    pub auto_sync: Option<bool>,
    pub aac_check: Option<bool>,
    /// GUI: write `.refbench.json` next to the audio. Omitted means false.
    pub save_local_copy: Option<bool>,
    /// GUI: sync after analyze. Omitted means true after the first sign-in.
    pub sync_analysis: Option<bool>,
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
    /// Last known account plan (`free`, `core`, `pro`, `commercial`).
    pub plan: Option<String>,
    /// Raw `auto_sync` from the config file. `None` means the key was omitted.
    pub auto_sync: Option<bool>,
    /// Opt-in local AAC-256 true-peak check. Default off when omitted.
    pub aac_check: bool,
    /// Write local analytics next to the audio files. Default off when omitted.
    pub save_local_copy: bool,
    /// Saved GUI sync-checkbox preference. `None` means the key was omitted.
    pub sync_analysis: Option<bool>,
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
    plan: Option<&str>,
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
    file.plan = plan
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    write_file(&path, &file)?;
    Ok(load())
}

/// Persist the last known account plan without touching credentials.
pub fn save_plan(plan: Option<&str>) -> Result<Config, String> {
    save_plan_at(&config_path(), plan)
}

pub fn save_plan_at(path: &Path, plan: Option<&str>) -> Result<Config, String> {
    let mut file = read_file(path);
    file.plan = plan
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    write_file(path, &file)?;
    Ok(resolve(path.to_path_buf(), read_file(path)))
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
    file.plan = None;
    write_file(&path, &file)?;
    Ok(load())
}

/// Persist desktop GUI checkbox preferences without touching credentials.
///
/// `sync_analysis` is written only when `Some`, so a signed-out close does not
/// overwrite a previously saved sync choice.
pub fn save_gui_preferences(
    save_local_copy: bool,
    sync_analysis: Option<bool>,
) -> Result<Config, String> {
    save_gui_preferences_at(&config_path(), save_local_copy, sync_analysis)
}

pub fn save_gui_preferences_at(
    path: &Path,
    save_local_copy: bool,
    sync_analysis: Option<bool>,
) -> Result<Config, String> {
    let mut file = read_file(path);
    file.save_local_copy = Some(save_local_copy);
    if let Some(flag) = sync_analysis {
        file.sync_analysis = Some(flag);
    }
    write_file(path, &file)?;
    Ok(resolve(path.to_path_buf(), read_file(path)))
}

pub fn parse_config(text: &str) -> FileConfig {
    toml::from_str::<FileConfig>(text).unwrap_or_else(|_| parse_config_lines(text))
}

fn parse_config_lines(text: &str) -> FileConfig {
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
            "plan" => file.plan = Some(value),
            "auto_sync" => file.auto_sync = Some(parse_bool(&value)),
            "aac_check" => file.aac_check = Some(parse_bool(&value)),
            "save_local_copy" => file.save_local_copy = Some(parse_bool(&value)),
            "sync_analysis" => file.sync_analysis = Some(parse_bool(&value)),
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
    push_quoted(&mut text, "plan", file.plan.as_deref());
    if let Some(flag) = file.auto_sync {
        text.push_str(&format!("auto_sync = {flag}\n"));
    }
    if let Some(flag) = file.aac_check {
        text.push_str(&format!("aac_check = {flag}\n"));
    }
    if let Some(flag) = file.save_local_copy {
        text.push_str(&format!("save_local_copy = {flag}\n"));
    }
    if let Some(flag) = file.sync_analysis {
        text.push_str(&format!("sync_analysis = {flag}\n"));
    }
    text
}

fn read_file(path: &Path) -> FileConfig {
    fs::read_to_string(path)
        .map(|text| parse_config(&text))
        .unwrap_or_default()
}

fn write_file(path: &Path, file: &FileConfig) -> Result<(), String> {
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
        plan: file.plan.filter(|value| !value.is_empty()),
        auto_sync: file.auto_sync,
        aac_check: file.aac_check.unwrap_or(false),
        save_local_copy: file.save_local_copy.unwrap_or(false),
        sync_analysis: file.sync_analysis,
        path,
    }
}

/// GUI sync checkbox default: omitted preference means checked.
pub fn sync_analysis_enabled(config: &Config) -> bool {
    config.sync_analysis.unwrap_or(true)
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
    let plan = config.plan.as_deref().unwrap_or("none");
    let auto_sync = match config.auto_sync {
        Some(true) => "true",
        Some(false) => "false",
        None => "unset",
    };
    format!(
        "api_url: {}\nmcp_url: {}\napi_key_path: {}\napi_key: {}\noauth: {}\nemail: {}\nplan: {}\nauto_sync: {}\naac_check: {}\nsave_local_copy: {}\nsync_analysis: {}\n",
        config.api_url,
        config.mcp_url,
        config.path.display(),
        key,
        oauth,
        email,
        plan,
        auto_sync,
        config.aac_check,
        config.save_local_copy,
        match config.sync_analysis {
            Some(true) => "true",
            Some(false) => "false",
            None => "unset",
        }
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
            plan: Some("pro".into()),
            auto_sync: Some(true),
            aac_check: Some(false),
            save_local_copy: Some(true),
            sync_analysis: Some(false),
        };
        let text = format_config(&original);
        assert!(text.contains("api_key = \"rb_local_placeholder\""));
        assert!(text.contains("oauth_access_token = \"rbo_access\""));
        assert!(text.contains("auto_sync = true"));
        assert!(text.contains("aac_check = false"));
        assert!(text.contains("save_local_copy = true"));
        assert!(text.contains("sync_analysis = false"));
        assert!(text.contains("plan = \"pro\""));
        let parsed = parse_config(&text);
        assert_eq!(parsed, original);
        let legacy =
            parse_config("api_url = \"https://api.refbench.app\"\napi_key = \"rb_legacy\"\n");
        assert_eq!(legacy.api_key.as_deref(), Some("rb_legacy"));
        assert!(legacy.oauth_access_token.is_none());
        assert!(legacy.aac_check.is_none());
        assert!(legacy.save_local_copy.is_none());
        assert!(legacy.sync_analysis.is_none());
        assert!(legacy.plan.is_none());
    }

    #[test]
    fn save_plan_round_trip_preserves_credentials_and_clears_blank() {
        let dir = std::env::temp_dir().join(format!(
            "refbench-plan-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "oauth_access_token = \"rbo_access\"\nemail = \"mixer@example.com\"\n",
        )
        .unwrap();
        let saved = super::save_plan_at(&path, Some(" Core ")).unwrap();
        assert_eq!(saved.plan.as_deref(), Some("Core"));
        assert_eq!(saved.oauth_access_token.as_deref(), Some("rbo_access"));
        assert_eq!(saved.email.as_deref(), Some("mixer@example.com"));
        let cleared = super::save_plan_at(&path, Some("")).unwrap();
        assert!(cleared.plan.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn omitted_gui_preferences_keep_serde_defaults() {
        let parsed = parse_config("api_url = \"https://api.refbench.app\"\n");
        assert!(parsed.save_local_copy.is_none());
        assert!(parsed.sync_analysis.is_none());
        let resolved = super::resolve(
            std::path::PathBuf::from("/tmp/refbench-config.toml"),
            parsed,
        );
        assert!(!resolved.save_local_copy);
        assert!(super::sync_analysis_enabled(&resolved));
    }

    #[test]
    fn save_gui_preferences_round_trip_preserves_credentials() {
        let dir = std::env::temp_dir().join(format!(
            "refbench-gui-prefs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            "api_key = \"rb_local_placeholder\"\noauth_access_token = \"rbo_access\"\n",
        )
        .unwrap();
        let saved = super::save_gui_preferences_at(&path, false, Some(false)).unwrap();
        assert!(!saved.save_local_copy);
        assert_eq!(saved.sync_analysis, Some(false));
        assert_eq!(saved.api_key.as_deref(), Some("rb_local_placeholder"));
        assert_eq!(saved.oauth_access_token.as_deref(), Some("rbo_access"));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("save_local_copy = false"));
        assert!(text.contains("sync_analysis = false"));
        let signed_out = super::save_gui_preferences_at(&path, true, None).unwrap();
        assert!(signed_out.save_local_copy);
        assert_eq!(signed_out.sync_analysis, Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fresh_config_defaults_save_local_copy_off_and_sync_on() {
        let resolved = super::resolve(
            std::path::PathBuf::from("/tmp/refbench-missing-config.toml"),
            super::FileConfig::default(),
        );
        assert!(!resolved.save_local_copy);
        assert!(super::sync_analysis_enabled(&resolved));
        let explicit = parse_config("save_local_copy = true\nsync_analysis = false\n");
        let saved = super::resolve(
            std::path::PathBuf::from("/tmp/refbench-explicit-config.toml"),
            explicit,
        );
        assert!(saved.save_local_copy);
        assert!(!super::sync_analysis_enabled(&saved));
    }
}
