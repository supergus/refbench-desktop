//! Zero-argument desktop launch: status, menu parsing, and copy.

use crate::config::{self, Config};

pub const PRIVACY_NOTE: &str =
    "Audio stays 100% local — only the analysis is passed to RefBench servers.";
pub const PROJECTS_URL: &str = "https://refbench.app/projects/";
pub const SIGNED_OUT_DROP_NOTE: &str = "Until you sign in, if you drag and drop an audio file onto the app icon, it will save the analysis in .txt and .json files next to the audio, but it will not be able to upload the analysis to your account in RefBench.";
pub const LOGIN_PERSIST_NOTE: &str = "After logging in, you may close the app. Login status will persist until you open the app again and explicitly log out.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuChoice {
    Login,
    Logout,
    Close,
    Unknown,
}

pub fn binary_name() -> &'static str {
    if cfg!(windows) {
        "refbench.exe"
    } else {
        "refbench"
    }
}

pub fn parse_menu_choice(input: &str, signed_in: bool) -> MenuChoice {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return MenuChoice::Close;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "l" => MenuChoice::Login,
        "o" if signed_in => MenuChoice::Logout,
        _ => MenuChoice::Unknown,
    }
}

pub fn menu_prompt(signed_in: bool) -> &'static str {
    if signed_in {
        "Press [L] + Enter to switch account, [O] + Enter to sign out, or [Enter] to close:"
    } else {
        "Press [L] + Enter to sign in in your browser, or [Enter] to close."
    }
}

pub fn drop_hint(binary: &str) -> String {
    format!(
        "Drag & drop any WAV, FLAC, AIFF, M4A, or MP3 onto {binary} to measure and auto-sync to {PROJECTS_URL}."
    )
}

pub fn login_confirmation(email: Option<&str>, binary: &str) -> String {
    match email.filter(|value| !value.is_empty()) {
        Some(email) => format!(
            "Signed in as {email}! Drag & drop any audio file onto {binary} to measure & auto-sync."
        ),
        None => {
            format!("Signed in! Drag & drop any audio file onto {binary} to measure & auto-sync.")
        }
    }
}

pub fn unsigned_drop_tip(binary: &str) -> String {
    format!("Tip: double-click {binary} and press L to sign in and auto-sync future drops.")
}

pub fn launch_screen(config: &Config, version: &str, binary: &str) -> String {
    let signed_in = config::signed_in(config);
    let mut text = format!(
        "RefBench {version}\n{PRIVACY_NOTE}\n\n{}\n",
        config::status_line(config)
    );
    if signed_in {
        text.push_str(&drop_hint(binary));
        text.push('\n');
    }
    text
}

/// Signed-out double-click screen, including the prompt and trailing notes.
/// Printed in full before the first input line is read.
pub fn signed_out_interactive_screen(version: &str) -> String {
    format!(
        "RefBench {version}\n{PRIVACY_NOTE}\n\nNot signed in\n\n{}\n\n{SIGNED_OUT_DROP_NOTE}\n\n{LOGIN_PERSIST_NOTE}\n",
        menu_prompt(false)
    )
}

/// Signed-in double-click screen, including the prompt and persistence note.
/// Printed in full before the first input line is read.
pub fn signed_in_interactive_screen(config: &Config, version: &str, binary: &str) -> String {
    format!(
        "{}\n{}\n\n{LOGIN_PERSIST_NOTE}\n",
        launch_screen(config, version, binary),
        menu_prompt(true)
    )
}

pub fn noninteractive_usage(binary: &str) -> String {
    format!(
        "\
Drag a WAV, FLAC, AIFF, M4A, or MP3 onto {binary}, or run one of these from a terminal:

  {binary} login
  {binary} whoami
  {binary} analyze path/to/mix.wav
  {binary} analyze path/to/mix.wav --sync
  {binary} --help
"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use std::path::PathBuf;

    fn sample_config() -> Config {
        Config {
            api_url: "https://api.refbench.app".into(),
            api_key: None,
            mcp_url: "https://mcp.refbench.app".into(),
            oauth_access_token: None,
            oauth_refresh_token: None,
            oauth_expires_at: None,
            oauth_client_id: None,
            oauth_redirect_uri: None,
            email: None,
            plan: None,
            auto_sync: None,
            aac_check: false,
            save_local_copy: true,
            sync_analysis: None,
            path: PathBuf::from("/tmp/refbench-config.toml"),
        }
    }

    #[test]
    fn menu_choice_parses_login_logout_and_enter() {
        assert_eq!(parse_menu_choice("L", false), MenuChoice::Login);
        assert_eq!(parse_menu_choice("l", false), MenuChoice::Login);
        assert_eq!(parse_menu_choice(" L \n", true), MenuChoice::Login);
        assert_eq!(parse_menu_choice("", false), MenuChoice::Close);
        assert_eq!(parse_menu_choice("\n", true), MenuChoice::Close);
        assert_eq!(parse_menu_choice("   ", true), MenuChoice::Close);
        assert_eq!(parse_menu_choice("O", true), MenuChoice::Logout);
        assert_eq!(parse_menu_choice("o", true), MenuChoice::Logout);
        assert_eq!(parse_menu_choice("o", false), MenuChoice::Unknown);
        assert_eq!(parse_menu_choice("x", true), MenuChoice::Unknown);
    }

    #[test]
    fn status_display_covers_signed_in_api_key_and_signed_out() {
        let mut config = sample_config();
        assert_eq!(config::status_line(&config), "Not signed in");
        assert!(!config::signed_in(&config));
        assert_eq!(
            menu_prompt(false),
            "Press [L] + Enter to sign in in your browser, or [Enter] to close."
        );

        config.api_key = Some("rb_local_placeholder".into());
        assert_eq!(config::status_line(&config), "Signed in (API key)");
        assert!(config::signed_in(&config));

        config.oauth_access_token = Some("rbo_access".into());
        config.email = Some("mixer@example.com".into());
        assert_eq!(
            config::status_line(&config),
            "Signed in as mixer@example.com"
        );
        assert_eq!(
            menu_prompt(true),
            "Press [L] + Enter to switch account, [O] + Enter to sign out, or [Enter] to close:"
        );

        let screen = launch_screen(&config, "1.0.0", "refbench.exe");
        assert!(screen.contains("RefBench 1.0.0"));
        assert!(screen.contains(PRIVACY_NOTE));
        assert_eq!(
            PRIVACY_NOTE,
            "Audio stays 100% local — only the analysis is passed to RefBench servers."
        );
        assert!(screen.contains("Signed in as mixer@example.com"));
        assert!(screen.contains(
            "Drag & drop any WAV, FLAC, AIFF, M4A, or MP3 onto refbench.exe to measure and auto-sync to https://refbench.app/projects/."
        ));

        config.oauth_access_token = None;
        config.email = None;
        config.api_key = None;
        let signed_out = launch_screen(&config, "1.0.0", "refbench.exe");
        assert!(signed_out.contains("Not signed in"));
        assert!(signed_out.contains(PRIVACY_NOTE));
        assert!(!signed_out.contains("Drag & drop any WAV"));

        let interactive = signed_out_interactive_screen("1.0.0");
        assert_eq!(
            interactive,
            "\
RefBench 1.0.0
Audio stays 100% local — only the analysis is passed to RefBench servers.

Not signed in

Press [L] + Enter to sign in in your browser, or [Enter] to close.

Until you sign in, if you drag and drop an audio file onto the app icon, it will save the analysis in .txt and .json files next to the audio, but it will not be able to upload the analysis to your account in RefBench.

After logging in, you may close the app. Login status will persist until you open the app again and explicitly log out.
"
        );
        assert!(interactive.contains(LOGIN_PERSIST_NOTE));

        config.oauth_access_token = Some("rbo_access".into());
        config.email = Some("mixer@example.com".into());
        let signed_in_interactive = signed_in_interactive_screen(&config, "1.0.0", "refbench.exe");
        assert!(signed_in_interactive.contains("Signed in as mixer@example.com"));
        assert!(signed_in_interactive.contains(menu_prompt(true)));
        assert!(signed_in_interactive.contains(LOGIN_PERSIST_NOTE));
        assert!(signed_in_interactive.ends_with(&format!("{LOGIN_PERSIST_NOTE}\n")));
    }
}
