//! OAuth 2.1 PKCE login against mcp.refbench.app.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::config::{self, Config};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
const REFRESH_SKEW_SEC: i64 = 60;
const SCOPES: &str = "refbench:read refbench:compare refbench:sync";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PkcePair {
    pub verifier: String,
    pub challenge: String,
}

#[derive(Clone, Debug)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: String,
}

pub fn pkce_s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(digest)
}

pub fn generate_pkce() -> Result<PkcePair, String> {
    let verifier = random_urlsafe(64)?;
    let challenge = pkce_s256(&verifier);
    Ok(PkcePair {
        verifier,
        challenge,
    })
}

pub fn generate_state() -> Result<String, String> {
    random_urlsafe(24)
}

#[derive(Clone)]
pub struct LoginOptions {
    /// Print the authorize URL and wait status. CLI uses this; the GUI does not.
    pub verbose: bool,
    /// Open the default browser automatically.
    pub open_browser: bool,
    /// When set, login returns `login cancelled` once the flag is true.
    pub cancel: Option<Arc<AtomicBool>>,
    /// Dynamic client registration name.
    pub client_name: &'static str,
}

impl Default for LoginOptions {
    fn default() -> Self {
        Self {
            verbose: true,
            open_browser: true,
            cancel: None,
            client_name: "refbench-cli",
        }
    }
}

pub fn login() -> Result<Config, String> {
    login_with(LoginOptions::default())
}

pub fn login_with(options: LoginOptions) -> Result<Config, String> {
    let current = config::load();
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
    let port = listener.local_addr().map_err(|err| err.to_string())?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/callback");
    let client_id = register_or_reuse(&current, &redirect_uri, options.client_name)?;
    let pkce = generate_pkce()?;
    let state = generate_state()?;
    let authorize_url = authorize_url(
        &current.mcp_url,
        &client_id,
        &redirect_uri,
        &pkce.challenge,
        &state,
    );
    if options.verbose {
        println!("Open this URL to sign in:");
        println!("{authorize_url}");
        let _ = std::io::stdout().flush();
    }
    if options.open_browser {
        open_browser(&authorize_url);
    }
    if options.verbose {
        println!("Waiting for the browser callback on {redirect_uri}");
        let _ = std::io::stdout().flush();
    }
    let code = wait_for_callback(&listener, &state, options.cancel.as_deref())?;
    let tokens = exchange_code(
        &current.mcp_url,
        &client_id,
        &redirect_uri,
        &code,
        &pkce.verifier,
    )?;
    let me = fetch_auth_me(&current.api_url, &tokens.access_token).ok();
    let email = me.as_ref().and_then(|value| {
        value
            .get("email")
            .and_then(|item| item.as_str())
            .map(str::to_string)
    });
    let plan = me.as_ref().and_then(plan_from_auth_me);
    config::save_oauth(
        &tokens.access_token,
        tokens.refresh_token.as_deref(),
        &tokens.expires_at,
        &client_id,
        Some(&redirect_uri),
        &current.mcp_url,
        email.as_deref(),
        plan.as_deref(),
    )
}

pub fn login_cancelled(err: &str) -> bool {
    err == "login cancelled"
}

pub fn logout() -> Result<Config, String> {
    config::clear_oauth()
}

pub fn whoami() -> Result<Value, String> {
    let mut config = config::load();
    ensure_fresh_token(&mut config)?;
    crate::api::request(&config, "GET", "/v1/auth/me", &[], None)
}

pub fn ensure_fresh_token(config: &mut Config) -> Result<(), String> {
    if !needs_refresh(
        config.oauth_access_token.as_deref(),
        config.oauth_expires_at.as_deref(),
        Utc::now().timestamp(),
    ) {
        return Ok(());
    }
    let Some(refresh) = config.oauth_refresh_token.clone() else {
        return Ok(());
    };
    let Some(client_id) = config.oauth_client_id.clone() else {
        return Err("OAuth refresh needs oauth_client_id in the config file".into());
    };
    match refresh_tokens(&config.mcp_url, &client_id, &refresh) {
        Ok(tokens) => {
            let saved = config::save_tokens(
                &tokens.access_token,
                tokens.refresh_token.as_deref().or(Some(refresh.as_str())),
                &tokens.expires_at,
            )?;
            *config = saved;
            Ok(())
        }
        Err(err) => {
            if config
                .api_key
                .as_ref()
                .is_some_and(|value| !value.is_empty())
            {
                Ok(())
            } else {
                Err(format!("OAuth token refresh failed: {err}"))
            }
        }
    }
}

pub fn needs_refresh(access_token: Option<&str>, expires_at: Option<&str>, now_unix: i64) -> bool {
    let Some(token) = access_token.filter(|value| !value.is_empty()) else {
        return false;
    };
    let _ = token;
    match expires_at.and_then(parse_expires_at) {
        Some(expiry) => now_unix + REFRESH_SKEW_SEC >= expiry,
        None => true,
    }
}

pub fn refresh_request_body(client_id: &str, refresh_token: &str) -> Value {
    json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
        "client_id": client_id,
    })
}

pub fn token_set_from_response(body: &Value, now_unix: i64) -> Result<TokenSet, String> {
    let access = body
        .get("access_token")
        .and_then(|value| value.as_str())
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "token response missing access_token".to_string())?;
    let refresh = body
        .get("refresh_token")
        .and_then(|value| value.as_str())
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    let expires_in = body
        .get("expires_in")
        .and_then(|value| value.as_i64())
        .unwrap_or(3600);
    let expires_at = format_expires_at(now_unix + expires_in);
    Ok(TokenSet {
        access_token: access.to_string(),
        refresh_token: refresh,
        expires_at,
    })
}

pub fn authorize_url(
    mcp_url: &str,
    client_id: &str,
    redirect_uri: &str,
    challenge: &str,
    state: &str,
) -> String {
    format!(
        "{}/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&code_challenge={}&code_challenge_method=S256&state={}&scope={}",
        mcp_url.trim_end_matches('/'),
        urlencoding(client_id),
        urlencoding(redirect_uri),
        urlencoding(challenge),
        urlencoding(state),
        urlencoding(SCOPES),
    )
}

pub fn parse_callback_target(target: &str) -> Result<(String, Option<String>), String> {
    let path = target.split_whitespace().next().unwrap_or(target);
    let query = path.split_once('?').map(|(_, query)| query).unwrap_or("");
    let mut code = None;
    let mut state = None;
    let mut error = None;
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let decoded = urldecode(value);
        match key {
            "code" => code = Some(decoded),
            "state" => state = Some(decoded),
            "error" => error = Some(decoded),
            _ => {}
        }
    }
    if let Some(error) = error {
        return Err(format!("authorization failed: {error}"));
    }
    let code = code
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "callback did not include an authorization code".to_string())?;
    Ok((code, state))
}

fn register_or_reuse(
    config: &Config,
    redirect_uri: &str,
    client_name: &str,
) -> Result<String, String> {
    if let (Some(client_id), Some(cached_uri)) = (
        config.oauth_client_id.as_deref(),
        config.oauth_redirect_uri.as_deref(),
    ) {
        if cached_uri == redirect_uri {
            return Ok(client_id.to_string());
        }
    }
    register_client(&config.mcp_url, redirect_uri, client_name)
}

fn register_client(mcp_url: &str, redirect_uri: &str, client_name: &str) -> Result<String, String> {
    let url = format!("{}/oauth/register", mcp_url.trim_end_matches('/'));
    let body = json!({
        "client_name": client_name,
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "token_endpoint_auth_method": "none",
        "response_types": ["code"],
    });
    let response = ureq::post(&url)
        .set("Accept", "application/json")
        .set("Content-Type", "application/json")
        .send_json(body);
    let value = read_json(response, "OAuth registration")?;
    value
        .get("client_id")
        .and_then(|item| item.as_str())
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "OAuth registration did not return client_id".to_string())
}

fn exchange_code(
    mcp_url: &str,
    client_id: &str,
    redirect_uri: &str,
    code: &str,
    verifier: &str,
) -> Result<TokenSet, String> {
    let url = format!("{}/oauth/token", mcp_url.trim_end_matches('/'));
    let body = json!({
        "grant_type": "authorization_code",
        "code": code,
        "redirect_uri": redirect_uri,
        "client_id": client_id,
        "code_verifier": verifier,
    });
    let response = ureq::post(&url)
        .set("Accept", "application/json")
        .set("Content-Type", "application/json")
        .send_json(body);
    let value = read_json(response, "OAuth token exchange")?;
    token_set_from_response(&value, Utc::now().timestamp())
}

fn refresh_tokens(mcp_url: &str, client_id: &str, refresh_token: &str) -> Result<TokenSet, String> {
    let url = format!("{}/oauth/token", mcp_url.trim_end_matches('/'));
    let response = ureq::post(&url)
        .set("Accept", "application/json")
        .set("Content-Type", "application/json")
        .send_json(refresh_request_body(client_id, refresh_token));
    let value = read_json(response, "OAuth token refresh")?;
    token_set_from_response(&value, Utc::now().timestamp())
}

fn fetch_auth_me(api_url: &str, access_token: &str) -> Result<Value, String> {
    let url = format!("{}/v1/auth/me", api_url.trim_end_matches('/'));
    let response = ureq::get(&url)
        .set("Authorization", &format!("Bearer {access_token}"))
        .set("Accept", "application/json")
        .call();
    read_json(response, "auth/me")
}

fn plan_from_auth_me(value: &Value) -> Option<String> {
    for key in ["plan", "tier"] {
        if let Some(plan) = value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            return Some(plan.to_string());
        }
    }
    None
}

fn wait_for_callback(
    listener: &TcpListener,
    expected_state: &str,
    cancel: Option<&AtomicBool>,
) -> Result<String, String> {
    listener
        .set_nonblocking(true)
        .map_err(|err| err.to_string())?;
    let deadline = Instant::now() + LOGIN_TIMEOUT;
    loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            return Err("login cancelled".into());
        }
        match listener.accept() {
            Ok((stream, _)) => {
                if let Some(code) = handle_callback_stream(stream, expected_state)? {
                    return Ok(code);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err("timed out waiting for the OAuth browser callback".into());
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(err) => return Err(err.to_string()),
        }
    }
}

fn handle_callback_stream(
    mut stream: TcpStream,
    expected_state: &str,
) -> Result<Option<String>, String> {
    stream
        .set_nonblocking(false)
        .map_err(|err| err.to_string())?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut buffer = [0u8; 4096];
    let read = stream.read(&mut buffer).map_err(|err| err.to_string())?;
    let request = String::from_utf8_lossy(&buffer[..read]);
    let first = request.lines().next().unwrap_or("");
    let target = first.split_whitespace().nth(1).unwrap_or("");
    if !target.starts_with("/callback") {
        write_http(&mut stream, 404, "Not found")?;
        return Ok(None);
    }
    match parse_callback_target(target) {
        Ok((code, state)) => {
            if state.as_deref() != Some(expected_state) {
                write_http(
                    &mut stream,
                    400,
                    "State mismatch. You can close this window.",
                )?;
                return Err("OAuth state mismatch".into());
            }
            write_http(
                &mut stream,
                200,
                "RefBench login complete. You can close this window.",
            )?;
            Ok(Some(code))
        }
        Err(err) => {
            write_http(&mut stream, 400, &err)?;
            Err(err)
        }
    }
}

fn write_http(stream: &mut TcpStream, status: u16, body: &str) -> Result<(), String> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let html = format!(
        "<!doctype html><html><body style=\"font-family:sans-serif;background:#12141A;color:#E5E7EB;padding:2rem\"><p>{body}</p></body></html>"
    );
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
        html.len()
    );
    stream
        .write_all(response.as_bytes())
        .map_err(|err| err.to_string())?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BrowserCommandSpec {
    program: &'static str,
    args: Vec<String>,
}

/// Windows launcher that never goes through `cmd.exe`, so `&`, `?`, `%`, and
/// `=` in OAuth query strings reach the default browser untouched.
#[cfg(any(test, target_os = "windows"))]
fn windows_browser_command_spec(url: &str) -> BrowserCommandSpec {
    BrowserCommandSpec {
        program: "rundll32",
        args: vec!["url.dll,FileProtocolHandler".to_string(), url.to_string()],
    }
}

#[cfg(any(test, target_os = "macos"))]
fn macos_browser_command_spec(url: &str) -> BrowserCommandSpec {
    BrowserCommandSpec {
        program: "open",
        args: vec![url.to_string()],
    }
}

#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn linux_browser_command_spec(url: &str) -> BrowserCommandSpec {
    BrowserCommandSpec {
        program: "xdg-open",
        args: vec![url.to_string()],
    }
}

/// Program and arguments used to open `url` in the default browser.
fn browser_command_spec(url: &str) -> BrowserCommandSpec {
    #[cfg(target_os = "windows")]
    {
        windows_browser_command_spec(url)
    }
    #[cfg(target_os = "macos")]
    {
        macos_browser_command_spec(url)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        linux_browser_command_spec(url)
    }
}

pub fn open_browser(url: &str) {
    let spec = browser_command_spec(url);
    let result = Command::new(spec.program).args(&spec.args).spawn();
    if result.is_err() {
        println!("Could not open a browser automatically. Paste the URL above.");
    }
}

fn read_json(response: Result<ureq::Response, ureq::Error>, label: &str) -> Result<Value, String> {
    match response {
        Ok(response) => response
            .into_json()
            .map_err(|err| format!("{label} response was not JSON: {err}")),
        Err(ureq::Error::Status(status, response)) => {
            let text = response.into_string().unwrap_or_default();
            Err(format!("{label} failed ({status}): {text}"))
        }
        Err(err) => Err(format!("{label} request failed: {err}")),
    }
}

fn random_urlsafe(bytes: usize) -> Result<String, String> {
    let mut buffer = vec![0u8; bytes];
    getrandom::getrandom(&mut buffer).map_err(|err| err.to_string())?;
    Ok(URL_SAFE_NO_PAD.encode(buffer))
}

fn parse_expires_at(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|stamp| stamp.timestamp())
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%SZ")
                .ok()
                .map(|stamp| stamp.and_utc().timestamp())
        })
}

fn format_expires_at(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .unwrap_or_else(|| Utc::now() + ChronoDuration::hours(1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

pub fn urlencoding(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn urldecode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = &value[index + 1..index + 3];
                if let Ok(byte) = u8::from_str_radix(hex, 16) {
                    out.push(byte);
                    index += 3;
                } else {
                    out.push(bytes[index]);
                    index += 1;
                }
            }
            other => {
                out.push(other);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pkce_s256_matches_rfc7636_appendix_b() {
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(
            pkce_s256(verifier),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn generated_pkce_is_s256_and_url_safe() {
        let pair = generate_pkce().expect("pkce");
        assert!(pair.verifier.len() >= 43 && pair.verifier.len() <= 128);
        assert!(pair
            .verifier
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_' | '~')));
        assert_eq!(pair.challenge, pkce_s256(&pair.verifier));
        assert!(!pair.challenge.contains('='));
        assert!(!pair.challenge.contains('+'));
        assert!(!pair.challenge.contains('/'));
    }

    #[test]
    fn token_refresh_handling_detects_expiry_and_builds_request() {
        let now = 1_797_703_200; // 2026-12-19T18:00:00Z
        assert!(!needs_refresh(
            Some("rbo_live"),
            Some("2026-12-19T20:00:00Z"),
            now,
        ));
        assert!(needs_refresh(
            Some("rbo_live"),
            Some("2026-12-19T18:00:30Z"),
            now,
        ));
        assert!(needs_refresh(Some("rbo_live"), None, now));
        assert!(!needs_refresh(None, Some("2026-12-19T18:00:00Z"), now));
        let body = refresh_request_body("rbcli_example", "rbr_refresh");
        assert_eq!(body["grant_type"], "refresh_token");
        assert_eq!(body["client_id"], "rbcli_example");
        assert_eq!(body["refresh_token"], "rbr_refresh");
        let tokens = token_set_from_response(
            &json!({
                "access_token": "rbo_new",
                "refresh_token": "rbr_new",
                "expires_in": 3600,
                "token_type": "Bearer"
            }),
            now,
        )
        .unwrap();
        assert_eq!(tokens.access_token, "rbo_new");
        assert_eq!(tokens.refresh_token.as_deref(), Some("rbr_new"));
        assert_eq!(tokens.expires_at, "2026-12-19T19:00:00Z");
    }

    #[test]
    fn callback_parser_reads_code_and_state() {
        let (code, state) = parse_callback_target("/callback?code=rbc_abc&state=xyz%201").unwrap();
        assert_eq!(code, "rbc_abc");
        assert_eq!(state.as_deref(), Some("xyz 1"));
        let err = parse_callback_target("/callback?error=access_denied").unwrap_err();
        assert!(err.contains("access_denied"));
    }

    #[test]
    fn windows_browser_command_does_not_use_cmd_and_keeps_oauth_query() {
        let url = authorize_url(
            "https://mcp.refbench.app",
            "rbcli_example",
            "http://127.0.0.1:54321/callback",
            "pkce-challenge",
            "oauth-state",
        );
        assert!(
            url.contains('&'),
            "authorize URL should contain query separators"
        );

        let spec = windows_browser_command_spec(&url);
        assert_ne!(spec.program, "cmd");
        assert_eq!(spec.program, "rundll32");
        assert_eq!(
            spec.args,
            vec!["url.dll,FileProtocolHandler".to_string(), url.clone(),]
        );
        assert!(
            !spec
                .args
                .iter()
                .any(|arg| arg.eq_ignore_ascii_case("cmd") || arg == "/C" || arg == "start"),
            "Windows browser command must not invoke cmd /C start"
        );

        let launched = &spec.args[1];
        assert_eq!(launched, &url);
        assert!(launched.contains('&'));
        for key in [
            "client_id",
            "redirect_uri",
            "code_challenge",
            "state",
            "scope",
        ] {
            assert!(
                launched.contains(&format!("{key}=")),
                "Windows browser command dropped {key} from {launched}"
            );
        }
    }

    #[test]
    fn macos_and_linux_browser_commands_pass_the_url_directly() {
        let url = "https://mcp.refbench.app/oauth/authorize?client_id=rbcli&state=abc";
        let macos = macos_browser_command_spec(url);
        assert_eq!(macos.program, "open");
        assert_eq!(macos.args, vec![url.to_string()]);
        let linux = linux_browser_command_spec(url);
        assert_eq!(linux.program, "xdg-open");
        assert_eq!(linux.args, vec![url.to_string()]);
    }
}
