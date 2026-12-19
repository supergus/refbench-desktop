//! Standalone RefBench executable.
//!
//! Local files are measured with `refbench-dsp`. Catalog, corridor, and
//! similarity calls go to the RefBench API. This binary does not embed
//! catalog rows, collection membership, or corridor math.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use refbench_dsp::{analyze_file, Detail};

mod api;
mod config;
mod mcp;
mod oauth;
mod report;
mod sync;

#[derive(Parser)]
#[command(
    name = "refbench",
    version,
    about = "Local RefBench metrology. Audio stays on this machine."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Measure local audio and write .refbench.json and .refbench.txt.
    Analyze {
        files: Vec<PathBuf>,
        /// `core` is the v1.0 compact vector. `fine` adds 1/12-octave bands.
        #[arg(long, default_value = "core")]
        detail: String,
        #[arg(long)]
        gain_override_db: Option<f64>,
        /// Print the JSON document instead of the terminal summary.
        #[arg(long)]
        json_only: bool,
        #[arg(long)]
        out_dir: Option<PathBuf>,
        #[arg(long)]
        no_pause: bool,
        /// Upload the compact TrackVector to the signed-in account.
        #[arg(long)]
        sync: bool,
        /// Project title for --sync. Defaults to the file stem.
        #[arg(long)]
        project: Option<String>,
        /// Optional revision label for --sync.
        #[arg(long)]
        label: Option<String>,
        /// Optional local stem files. Only numeric vectors are uploaded.
        #[arg(long, num_args = 1..)]
        stems: Vec<PathBuf>,
    },
    /// JSON-RPC MCP server on stdin/stdout.
    Mcp,
    /// Print the canonical TrackVector JSON Schema.
    Schema,
    /// Show or update the API URL and key file. The key value is not printed.
    Config {
        #[arg(long)]
        api_url: Option<String>,
        #[arg(long)]
        api_key: Option<String>,
    },
    /// Sign in with OAuth 2.1 PKCE in the default browser.
    Login,
    /// Clear stored OAuth tokens from the local config file.
    Logout,
    /// Print the signed-in email, plan, and project count.
    Whoami,
}

struct AnalyzeOpts<'a> {
    files: &'a [PathBuf],
    detail: &'a str,
    gain_override_db: Option<f64>,
    json_only: bool,
    out_dir: Option<&'a Path>,
    announce: bool,
    sync: bool,
    project: Option<&'a str>,
    label: Option<&'a str>,
    stems: &'a [PathBuf],
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let no_pause = raw.iter().any(|arg| arg == "--no-pause");
    let empty = raw.is_empty();
    let drag = is_drag_drop(&raw);
    let code = if empty {
        print_double_click_help();
        0
    } else if drag {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_drag(&raw))) {
            Ok(Ok(code)) => code,
            Ok(Err(err)) => {
                eprintln!("refbench: {err}");
                1
            }
            Err(panic) => {
                eprintln!("refbench: {}", panic_message(&panic));
                1
            }
        }
    } else {
        match Cli::try_parse() {
            Ok(cli) => match run(cli) {
                Ok(code) => code,
                Err(err) => {
                    eprintln!("refbench: {err}");
                    1
                }
            },
            Err(err) => {
                err.print().ok();
                if err.use_stderr() {
                    2
                } else {
                    0
                }
            }
        }
    };
    if empty || drag {
        pause_for_windows(no_pause);
    }
    ExitCode::from(code)
}

fn print_double_click_help() {
    println!(
        "\
RefBench measures a mix on this computer and writes a report next to the audio file.

Drag a WAV, FLAC, AIFF, MP3, M4A, OGG, or CAF onto refbench.exe, or run one of these from a terminal:

  refbench analyze path\\to\\mix.wav
  refbench analyze path\\to\\mix.wav --detail fine
  refbench analyze path\\to\\mix.wav --sync --project \"Night Bus\"
  refbench login
  refbench whoami
  refbench mcp
  refbench schema
  refbench config

WAV files from a DAW (RF64, Broadcast WAV, 24-bit and float), M4A
(ALAC or AAC), Ogg Vorbis, and CAF are accepted. Other files, such as
.txt or .pdf, are reported instead of closing the window."
    );
    let _ = io::stdout().flush();
}

fn panic_message(panic: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = panic.downcast_ref::<&str>() {
        return format!("analysis panicked: {message}");
    }
    if let Some(message) = panic.downcast_ref::<String>() {
        return format!("analysis panicked: {message}");
    }
    "analysis panicked unexpectedly".to_string()
}

fn run(cli: Cli) -> Result<u8, String> {
    match cli.command {
        Command::Analyze {
            files,
            detail,
            gain_override_db,
            json_only,
            out_dir,
            no_pause: _,
            sync,
            project,
            label,
            stems,
        } => analyze_paths(AnalyzeOpts {
            files: &files,
            detail: &detail,
            gain_override_db,
            json_only,
            out_dir: out_dir.as_deref(),
            announce: false,
            sync,
            project: project.as_deref(),
            label: label.as_deref(),
            stems: &stems,
        }),
        Command::Mcp => {
            mcp::serve()?;
            Ok(0)
        }
        Command::Schema => {
            println!(
                "{}",
                serde_json::to_string_pretty(&refbench_dsp::track_vector_schema())
                    .map_err(|err| err.to_string())?
            );
            Ok(0)
        }
        Command::Config { api_url, api_key } => {
            let config = if api_url.is_some() || api_key.is_some() {
                config::update(api_url.as_deref(), api_key.as_deref())?
            } else {
                config::load()
            };
            print!("{}", config::describe(&config));
            Ok(0)
        }
        Command::Login => {
            let config = oauth::login()?;
            match config.email.as_deref() {
                Some(email) => println!("Logged in as {email}"),
                None => println!("Logged in."),
            }
            Ok(0)
        }
        Command::Logout => {
            oauth::logout()?;
            println!("Logged out.");
            Ok(0)
        }
        Command::Whoami => {
            let me = oauth::whoami()?;
            let email = me
                .get("email")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let plan = me
                .get("plan")
                .and_then(|value| value.as_str())
                .unwrap_or("");
            let projects = me
                .get("project_count")
                .and_then(|value| value.as_i64())
                .unwrap_or(0);
            println!("email: {email}");
            println!("plan: {plan}");
            println!("projects: {projects}");
            Ok(0)
        }
    }
}

fn is_drag_drop(raw: &[String]) -> bool {
    let Some(first) = raw.first() else {
        return false;
    };
    if is_known_invocation(first) {
        return false;
    }
    let path = normalize_dropped_path(first);
    is_audio_path(&path)
        || path.exists()
        || looks_like_path(first)
        || looks_like_path(&path.to_string_lossy())
}

fn is_known_invocation(arg: &str) -> bool {
    matches!(
        arg,
        "analyze"
            | "mcp"
            | "schema"
            | "config"
            | "login"
            | "logout"
            | "whoami"
            | "help"
            | "-h"
            | "--help"
            | "-V"
            | "--version"
    )
}

fn looks_like_path(arg: &str) -> bool {
    arg.contains('\\') || arg.contains('/') || arg.contains('.')
}

fn normalize_dropped_path(arg: &str) -> PathBuf {
    let trimmed = arg.trim();
    let unquoted = if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        let quote = bytes[0];
        if (quote == b'"' || quote == b'\'') && bytes[bytes.len() - 1] == quote {
            &trimmed[1..trimmed.len() - 1]
        } else {
            trimmed
        }
    } else {
        trimmed
    };
    PathBuf::from(unquoted)
}

fn run_drag(args: &[String]) -> Result<u8, String> {
    let mut files = Vec::new();
    let mut detail = "core".to_string();
    let mut gain = None;
    let mut json_only = false;
    let mut out_dir = None;
    let mut sync = false;
    let mut project = None;
    let mut label = None;
    let mut stems = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--no-pause" {
        } else if arg == "--json-only" {
            json_only = true;
        } else if arg == "--sync" {
            sync = true;
        } else if let Some(value) = arg.strip_prefix("--detail=") {
            detail = value.to_string();
        } else if arg == "--detail" {
            index += 1;
            detail = args.get(index).cloned().ok_or("missing --detail value")?;
        } else if let Some(value) = arg.strip_prefix("--gain-override-db=") {
            gain = Some(parse_gain(value)?);
        } else if arg == "--gain-override-db" {
            index += 1;
            let value = args.get(index).ok_or("missing --gain-override-db value")?;
            gain = Some(parse_gain(value)?);
        } else if let Some(value) = arg.strip_prefix("--out-dir=") {
            out_dir = Some(PathBuf::from(value));
        } else if arg == "--out-dir" {
            index += 1;
            out_dir = Some(PathBuf::from(
                args.get(index).ok_or("missing --out-dir value")?,
            ));
        } else if let Some(value) = arg.strip_prefix("--project=") {
            project = Some(value.to_string());
        } else if arg == "--project" {
            index += 1;
            project = Some(args.get(index).cloned().ok_or("missing --project value")?);
        } else if let Some(value) = arg.strip_prefix("--label=") {
            label = Some(value.to_string());
        } else if arg == "--label" {
            index += 1;
            label = Some(args.get(index).cloned().ok_or("missing --label value")?);
        } else if arg == "--stems" {
            index += 1;
            while index < args.len() && !args[index].starts_with("--") {
                stems.push(normalize_dropped_path(&args[index]));
                index += 1;
            }
            index = index.saturating_sub(1);
        } else {
            files.push(normalize_dropped_path(arg));
        }
        index += 1;
    }
    analyze_paths(AnalyzeOpts {
        files: &files,
        detail: &detail,
        gain_override_db: gain,
        json_only,
        out_dir: out_dir.as_deref(),
        announce: true,
        sync,
        project: project.as_deref(),
        label: label.as_deref(),
        stems: &stems,
    })
}

fn analyze_paths(opts: AnalyzeOpts<'_>) -> Result<u8, String> {
    if opts.files.is_empty() {
        return Err("pass at least one audio file".into());
    }
    if !opts.stems.is_empty() && opts.files.len() != 1 {
        return Err("--stems can be used with a single bounce file".into());
    }
    let parsed = parse_detail(opts.detail)?;
    let mut failed = false;
    for file in opts.files {
        match analyze_one(file, parsed, &opts) {
            Ok(()) => {}
            Err(err) => {
                eprintln!("{}: {err}", file.display());
                failed = true;
            }
        }
    }
    if failed {
        Ok(1)
    } else {
        Ok(0)
    }
}

fn analyze_one(file: &Path, detail: Detail, opts: &AnalyzeOpts<'_>) -> Result<(), String> {
    if !is_audio_path(file) {
        let found = file
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| format!(".{ext}"))
            .unwrap_or_else(|| "that file".to_string());
        return Err(format!(
            "{found} is not a WAV, FLAC, AIFF, MP3, M4A, OGG, or CAF file. RefBench left it untouched."
        ));
    }
    if opts.announce {
        println!("Analyzing {}...", file.display());
        io::stdout().flush().ok();
    }
    let document =
        analyze_file(file, detail, opts.gain_override_db).map_err(|err| err.to_string())?;
    let written = report::write_reports(file, &document, opts.out_dir)?;
    if opts.json_only {
        println!(
            "{}",
            serde_json::to_string_pretty(&document).map_err(|err| err.to_string())?
        );
    } else {
        print!("{}", report::terminal_summary(file, &document, &written));
    }
    let config = config::load();
    if sync::should_sync(opts.sync, &config) {
        match sync::upload(sync::SyncRequest {
            source: file,
            vector: &document,
            project_title: opts.project,
            label: opts.label,
            stems: opts.stems,
        }) {
            Ok(summary) => {
                if opts.json_only {
                    eprintln!("{summary}");
                } else {
                    println!("{summary}");
                }
            }
            Err(err) => {
                eprintln!(
                    "sync failed ({err}). Local {} and {} were kept.",
                    written.json_path.display(),
                    written.text_path.display()
                );
            }
        }
    }
    Ok(())
}

fn parse_detail(value: &str) -> Result<Detail, String> {
    match value {
        "core" | "compact" => Ok(Detail::Compact),
        "fine" => Ok(Detail::Fine),
        other => Err(format!("detail must be core or fine (got {other})")),
    }
}

fn parse_gain(value: &str) -> Result<f64, String> {
    value
        .parse()
        .map_err(|_| format!("gain override is not a number: {value}"))
}

fn is_audio_path(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .as_deref(),
        Some("wav" | "wave" | "flac" | "aiff" | "aif" | "mp3" | "m4a" | "aac" | "ogg" | "caf")
    )
}

fn pause_for_windows(no_pause: bool) {
    if no_pause || !cfg!(windows) {
        return;
    }
    let _ = io::stdout().flush();
    let _ = io::stderr().flush();
    println!("Press Enter to close...");
    let _ = io::stdout().flush();
    let _ = io::stderr().flush();
    let mut line = String::new();
    // Explorer-spawned consoles sometimes fail IsTerminal. Block for Enter,
    // and return immediately only when stdin is already at EOF.
    match io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => {}
        Ok(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    #[test]
    fn drag_and_drop_detects_windows_paths_and_rejects_commands() {
        assert!(!is_drag_drop(&args(&[])));
        assert!(is_drag_drop(&args(&[
            r"C:\Users\Chris\My Mixes\bounce.WAV"
        ])));
        assert!(is_drag_drop(&args(&[r#""D:\Mixes\song.wav""#])));
        assert!(is_drag_drop(&args(&[r"C:\exports\stems.m4a"])));
        assert!(is_audio_path(&PathBuf::from(r"C:\exports\stems.m4a")));
        assert!(is_audio_path(&PathBuf::from(r"C:\exports\vocal.AAC")));
        assert!(is_audio_path(&PathBuf::from(r"C:\exports\bounce.ogg")));
        assert!(is_audio_path(&PathBuf::from(r"C:\exports\bounce.CAF")));
        assert!(is_drag_drop(&args(&[r"C:\exports\notes.txt"])));
        assert!(!is_audio_path(&PathBuf::from(r"C:\exports\notes.txt")));
        assert!(!is_audio_path(&PathBuf::from(r"C:\exports\notes.pdf")));
        let rejected = analyze_one(
            Path::new(r"C:\exports\notes.pdf"),
            refbench_dsp::Detail::Compact,
            &AnalyzeOpts {
                files: &[],
                detail: "core",
                gain_override_db: None,
                json_only: false,
                out_dir: None,
                announce: false,
                sync: false,
                project: None,
                label: None,
                stems: &[],
            },
        )
        .unwrap_err();
        assert_eq!(
            rejected,
            ".pdf is not a WAV, FLAC, AIFF, MP3, M4A, OGG, or CAF file. RefBench left it untouched."
        );
        assert_eq!(
            normalize_dropped_path(r#""D:\Mixes\song.wav""#),
            PathBuf::from(r"D:\Mixes\song.wav")
        );
        assert!(is_audio_path(&normalize_dropped_path(
            r"C:\Users\Chris\My Mixes\bounce.WAV"
        )));
        for command in [
            "analyze",
            "mcp",
            "schema",
            "config",
            "login",
            "logout",
            "whoami",
            "help",
            "-h",
            "--help",
            "-V",
            "--version",
        ] {
            assert!(!is_drag_drop(&args(&[command])), "{command}");
        }
    }
}
