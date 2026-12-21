//! Launch-time desktop version check and verified self-update.
//!
//! The GUI asks `GET {api_url}/v1/desktop/version` on startup. Network errors
//! fail open so an offline engineer can still work. A mandatory upgrade locks
//! the window only after a successful manifest response.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::process::Stdio;

use serde_json::Value;
use sha2::{Digest, Sha256};

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(5);
pub const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
pub const SKIP_UPDATE_CHECK_ENV: &str = "REFBENCH_SKIP_UPDATE_CHECK";
pub const VERSION_PATH: &str = "/v1/desktop/version";

/// Hidden console so Windows PowerShell 5.1 actually runs the helper script.
pub const WINDOWS_UPDATER_CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Keep the helper out of the GUI process group so Ctrl+C / close does not kill it.
pub const WINDOWS_UPDATER_CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
/// Do **not** pass this flag to `powershell.exe`. Combined with a GUI parent it
/// leaves the process with no console, and Windows PowerShell 5.1 then exits 0
/// without executing `-File`. `CREATE_NO_WINDOW` is ignored when this is set.
pub const WINDOWS_UPDATER_DETACHED_PROCESS: u32 = 0x0000_0008;

pub fn update_version_label(current: &str, latest: &str) -> String {
    format!("RefBench {current} -> {latest}")
}

pub fn windows_updater_creation_flags() -> u32 {
    WINDOWS_UPDATER_CREATE_NO_WINDOW | WINDOWS_UPDATER_CREATE_NEW_PROCESS_GROUP
}

pub fn powershell_single_quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

pub fn windows_staged_path(destination: &Path) -> PathBuf {
    let mut staged = destination.as_os_str().to_os_string();
    staged.push(".update");
    PathBuf::from(staged)
}

pub fn windows_backup_path(destination: &Path) -> PathBuf {
    let mut backup = destination.as_os_str().to_os_string();
    backup.push(".old");
    PathBuf::from(backup)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowsUpdatePlan {
    pub pid: u32,
    pub source: PathBuf,
    pub staged: PathBuf,
    pub destination: PathBuf,
    pub backup: PathBuf,
    pub log_path: PathBuf,
}

impl WindowsUpdatePlan {
    pub fn new(pid: u32, source: PathBuf, destination: PathBuf, log_path: PathBuf) -> Self {
        let staged = windows_staged_path(&destination);
        let backup = windows_backup_path(&destination);
        Self {
            pid,
            source,
            staged,
            destination,
            backup,
            log_path,
        }
    }
}

pub fn windows_update_script(plan: &WindowsUpdatePlan) -> String {
    format!(
        "$ErrorActionPreference = 'Stop'\r\n\
         $targetPid = {pid}\r\n\
         $src = {src}\r\n\
         $staged = {staged}\r\n\
         $dst = {dst}\r\n\
         $backup = {backup}\r\n\
         $log = {log}\r\n\
         function Write-UpdateLog([string]$message) {{\r\n\
           try {{ Add-Content -LiteralPath $log -Value (\"{{0}} {{1}}\" -f (Get-Date -Format o), $message) }} catch {{}}\r\n\
         }}\r\n\
         function Restore-Backup {{\r\n\
           if ((Test-Path -LiteralPath $backup) -and -not (Test-Path -LiteralPath $dst)) {{\r\n\
             [System.IO.File]::Move($backup, $dst)\r\n\
           }}\r\n\
         }}\r\n\
         function Wait-TargetExit {{\r\n\
           try {{\r\n\
             $proc = [System.Diagnostics.Process]::GetProcessById($targetPid)\r\n\
             Write-UpdateLog \"waiting for pid $targetPid\"\r\n\
             $null = $proc.WaitForExit(120000)\r\n\
           }} catch {{\r\n\
             Write-UpdateLog \"pid $targetPid already exited\"\r\n\
           }}\r\n\
           $spin = 0\r\n\
           while ($spin -lt 50) {{\r\n\
             $alive = Get-Process -Id $targetPid -ErrorAction SilentlyContinue\r\n\
             if (-not $alive) {{ break }}\r\n\
             Start-Sleep -Milliseconds 200\r\n\
             $spin++\r\n\
           }}\r\n\
           Start-Sleep -Milliseconds 300\r\n\
         }}\r\n\
         try {{\r\n\
           Write-UpdateLog 'updater start'\r\n\
           if (-not (Test-Path -LiteralPath $staged)) {{\r\n\
             [System.IO.File]::Copy($src, $staged, $true)\r\n\
           }}\r\n\
           Wait-TargetExit\r\n\
           $attempts = 0\r\n\
           while ($true) {{\r\n\
             try {{\r\n\
               if (Test-Path -LiteralPath $backup) {{\r\n\
                 Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue\r\n\
               }}\r\n\
               [System.IO.File]::Replace($staged, $dst, $backup, $true)\r\n\
               break\r\n\
             }} catch {{\r\n\
               $attempts++\r\n\
               Write-UpdateLog (\"swap attempt {{0}} failed: {{1}}\" -f $attempts, $_.Exception.Message)\r\n\
               Restore-Backup\r\n\
               if ($attempts -ge 80) {{ throw }}\r\n\
               Start-Sleep -Milliseconds 250\r\n\
             }}\r\n\
           }}\r\n\
           $workDir = [System.IO.Path]::GetDirectoryName($dst)\r\n\
           Start-Process -FilePath $dst -WorkingDirectory $workDir\r\n\
           Write-UpdateLog \"relaunched $dst\"\r\n\
           Remove-Item -LiteralPath $src -Force -ErrorAction SilentlyContinue\r\n\
           Remove-Item -LiteralPath $staged -Force -ErrorAction SilentlyContinue\r\n\
           Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue\r\n\
           Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue\r\n\
         }} catch {{\r\n\
           Write-UpdateLog (\"updater failed: {{0}}\" -f $_.Exception.Message)\r\n\
           Restore-Backup\r\n\
           if (Test-Path -LiteralPath $dst) {{\r\n\
             try {{\r\n\
               $workDir = [System.IO.Path]::GetDirectoryName($dst)\r\n\
               Start-Process -FilePath $dst -WorkingDirectory $workDir\r\n\
             }} catch {{}}\r\n\
           }}\r\n\
           exit 1\r\n\
         }}\r\n",
        pid = plan.pid,
        src = powershell_single_quoted(&plan.source.to_string_lossy()),
        staged = powershell_single_quoted(&plan.staged.to_string_lossy()),
        dst = powershell_single_quoted(&plan.destination.to_string_lossy()),
        backup = powershell_single_quoted(&plan.backup.to_string_lossy()),
        log = powershell_single_quoted(&plan.log_path.to_string_lossy()),
    )
}

pub fn macos_update_script(
    pid: u32,
    bundle: &Path,
    staged: &Path,
    work: &Path,
    zip: &Path,
) -> String {
    format!(
        "#!/bin/sh\n\
         set -eu\n\
         PID={pid}\n\
         BUNDLE={bundle}\n\
         STAGED={staged}\n\
         WORK={work}\n\
         ZIP={zip}\n\
         while kill -0 \"$PID\" 2>/dev/null; do sleep 0.2; done\n\
         OLD=\"${{BUNDLE}}.old\"\n\
         rm -rf \"$OLD\"\n\
         if [ -d \"$BUNDLE\" ]; then mv \"$BUNDLE\" \"$OLD\"; fi\n\
         if mv \"$STAGED\" \"$BUNDLE\"; then\n\
           rm -rf \"$OLD\"\n\
         else\n\
           if [ -d \"$OLD\" ]; then mv \"$OLD\" \"$BUNDLE\"; fi\n\
           exit 1\n\
         fi\n\
         open -n \"$BUNDLE\"\n\
         rm -rf \"$WORK\"\n\
         rm -f \"$ZIP\"\n",
        pid = pid,
        bundle = sh_single_quoted(&bundle.to_string_lossy()),
        staged = sh_single_quoted(&staged.to_string_lossy()),
        work = sh_single_quoted(&work.to_string_lossy()),
        zip = sh_single_quoted(&zip.to_string_lossy()),
    )
}

pub fn sh_single_quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn write_windows_script(path: &Path, script: &str) -> Result<(), String> {
    let mut bytes = Vec::with_capacity(script.len() + 3);
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(script.as_bytes());
    fs::write(path, bytes).map_err(|err| format!("write updater script: {err}"))
}

pub fn cleanup_update_leftovers() {
    let temp = std::env::temp_dir();
    let _ = fs::remove_file(temp.join("RefBench-update.exe"));
    let _ = fs::remove_file(temp.join("RefBench-update.ps1"));
    let _ = fs::remove_file(temp.join("RefBench-macos.app.zip"));
    if let Ok(entries) = fs::read_dir(&temp) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("RefBench-update-") && name.ends_with(".ps1") {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    if let Ok(current) = std::env::current_exe() {
        let _ = fs::remove_file(windows_staged_path(&current));
        let _ = fs::remove_file(windows_backup_path(&current));
        if let Some(bundle) = enclosing_app_bundle(&current) {
            let mut old = bundle.as_os_str().to_os_string();
            old.push(".old");
            let _ = fs::remove_dir_all(PathBuf::from(old));
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopAsset {
    pub filename: String,
    pub url: String,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopManifest {
    pub latest_version: String,
    pub min_required_version: String,
    pub mandatory: bool,
    pub release_notes: String,
    pub releases_url: String,
    pub checksums_url: String,
    pub windows: DesktopAsset,
    pub macos: DesktopAsset,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckDecision {
    Allow,
    Require(DesktopManifest),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateProgress {
    Downloading,
    Verifying,
    Installing,
}

pub fn skip_update_check_value(raw: Option<&str>) -> bool {
    matches!(
        raw.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

pub fn skip_update_check() -> bool {
    skip_update_check_value(std::env::var(SKIP_UPDATE_CHECK_ENV).ok().as_deref())
}

pub fn parse_semver(value: &str) -> Option<(u64, u64, u64)> {
    let core = value.trim().split(['-', '+']).next().unwrap_or("");
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn version_less_than(left: &str, right: &str) -> Option<bool> {
    Some(parse_semver(left)? < parse_semver(right)?)
}

pub fn update_required(current: &str, manifest: &DesktopManifest) -> bool {
    let Some(below_min) = version_less_than(current, &manifest.min_required_version) else {
        return false;
    };
    if below_min {
        return true;
    }
    if !manifest.mandatory {
        return false;
    }
    version_less_than(current, &manifest.latest_version).unwrap_or(false)
}

pub fn parse_manifest(text: &str) -> Result<DesktopManifest, String> {
    let value: Value = serde_json::from_str(text)
        .map_err(|err| format!("version manifest was not JSON: {err}"))?;
    manifest_from_value(&value)
}

pub fn manifest_from_value(value: &Value) -> Result<DesktopManifest, String> {
    let latest_version = required_string(value, "latest_version")?;
    let min_required_version = required_string(value, "min_required_version")?;
    if parse_semver(&latest_version).is_none() {
        return Err("latest_version is not a semantic version".into());
    }
    if parse_semver(&min_required_version).is_none() {
        return Err("min_required_version is not a semantic version".into());
    }
    let mandatory = value
        .get("mandatory")
        .and_then(Value::as_bool)
        .ok_or_else(|| "version manifest is missing mandatory".to_string())?;
    let assets = value
        .get("assets")
        .ok_or_else(|| "version manifest is missing assets".to_string())?;
    Ok(DesktopManifest {
        latest_version,
        min_required_version,
        mandatory,
        release_notes: optional_string(value, "release_notes").unwrap_or_default(),
        releases_url: required_string(value, "releases_url")?,
        checksums_url: required_string(value, "checksums_url")?,
        windows: parse_asset(assets, "windows")?,
        macos: parse_asset(assets, "macos")?,
    })
}

pub fn decide_update(current: &str, fetched: Result<String, String>, skip: bool) -> CheckDecision {
    if skip {
        return CheckDecision::Allow;
    }
    let Ok(body) = fetched else {
        return CheckDecision::Allow;
    };
    let Ok(manifest) = parse_manifest(&body) else {
        return CheckDecision::Allow;
    };
    if update_required(current, &manifest) {
        CheckDecision::Require(manifest)
    } else {
        CheckDecision::Allow
    }
}

pub fn check_for_update(api_url: &str, current_version: &str) -> CheckDecision {
    cleanup_update_leftovers();
    if skip_update_check() {
        return CheckDecision::Allow;
    }
    decide_update(current_version, fetch_manifest_body(api_url), false)
}

pub fn fetch_manifest_body(api_url: &str) -> Result<String, String> {
    let url = format!("{}{VERSION_PATH}", api_url.trim_end_matches('/'));
    let response = ureq::get(&url)
        .set("Accept", "application/json")
        .timeout(CHECK_TIMEOUT)
        .call()
        .map_err(|err| format!("desktop version check failed: {err}"))?;
    if !(200..300).contains(&response.status()) {
        return Err(format!(
            "desktop version check returned HTTP {}",
            response.status()
        ));
    }
    response
        .into_string()
        .map_err(|err| format!("desktop version check body: {err}"))
}

pub fn parse_sha256sums(text: &str, filename: &str) -> Result<String, String> {
    let wanted = filename.trim();
    if wanted.is_empty() {
        return Err("checksum filename is empty".into());
    }
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(digest) = parts.next() else {
            continue;
        };
        let Some(name) = parts.next() else {
            continue;
        };
        let name = name.trim_start_matches('*');
        let basename = Path::new(name)
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or(name);
        if basename == wanted || name == wanted {
            return normalize_sha256(digest);
        }
    }
    Err(format!("SHA256SUMS.txt has no entry for {wanted}"))
}

pub fn normalize_sha256(value: &str) -> Result<String, String> {
    let hex = value.trim().to_ascii_lowercase();
    if hex.len() != 64 || !hex.chars().all(|ch| ch.is_ascii_hexdigit()) {
        return Err("SHA-256 digest is not 64 hexadecimal characters".into());
    }
    Ok(hex)
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|err| format!("read {}: {err}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|err| format!("read {}: {err}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

pub fn verify_sha256(path: &Path, expected: &str) -> Result<(), String> {
    let expected = normalize_sha256(expected)?;
    let actual = sha256_file(path)?;
    if actual != expected {
        return Err(format!(
            "SHA-256 mismatch for {}: expected {expected}, got {actual}",
            path.display()
        ));
    }
    Ok(())
}

pub fn enclosing_app_bundle(exe: &Path) -> Option<PathBuf> {
    for ancestor in exe.ancestors() {
        let Some(name) = ancestor.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if name.ends_with(".app") {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

pub fn platform_asset(manifest: &DesktopManifest) -> Option<&DesktopAsset> {
    #[cfg(target_os = "windows")]
    {
        Some(&manifest.windows)
    }
    #[cfg(target_os = "macos")]
    {
        Some(&manifest.macos)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = manifest;
        None
    }
}

pub fn download_temp_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "RefBench-update.exe"
    }
    #[cfg(target_os = "macos")]
    {
        "RefBench-macos.app.zip"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "RefBench-update.bin"
    }
}

pub fn apply_update(
    manifest: &DesktopManifest,
    mut on_progress: impl FnMut(UpdateProgress),
) -> Result<(), String> {
    let Some(asset) = platform_asset(manifest) else {
        return Err(format!(
            "Automatic install is available on Windows and macOS. Download the update from {}",
            manifest.releases_url
        ));
    };
    on_progress(UpdateProgress::Downloading);
    let temp_path = std::env::temp_dir().join(download_temp_name());
    download_https(&asset.url, &temp_path)?;
    on_progress(UpdateProgress::Verifying);
    let expected = resolve_expected_sha256(asset, &manifest.checksums_url)?;
    verify_sha256(&temp_path, &expected)?;
    on_progress(UpdateProgress::Installing);
    install_verified_update(&temp_path, manifest)
}

fn resolve_expected_sha256(asset: &DesktopAsset, checksums_url: &str) -> Result<String, String> {
    if let Some(digest) = asset
        .sha256
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        return normalize_sha256(digest);
    }
    require_https(checksums_url)?;
    let body = ureq::get(checksums_url)
        .timeout(CHECK_TIMEOUT)
        .call()
        .map_err(|err| format!("could not fetch SHA256SUMS.txt: {err}"))?
        .into_string()
        .map_err(|err| format!("SHA256SUMS.txt was not text: {err}"))?;
    parse_sha256sums(&body, &asset.filename)
}

fn download_https(url: &str, dest: &Path) -> Result<(), String> {
    require_https(url)?;
    let response = ureq::get(url)
        .timeout(DOWNLOAD_TIMEOUT)
        .call()
        .map_err(|err| format!("download failed: {err}"))?;
    if !(200..300).contains(&response.status()) {
        return Err(format!("download returned HTTP {}", response.status()));
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("create {}: {err}", parent.display()))?;
    }
    let mut reader = response.into_reader();
    let mut file = File::create(dest).map_err(|err| format!("write {}: {err}", dest.display()))?;
    std::io::copy(&mut reader, &mut file)
        .map_err(|err| format!("write {}: {err}", dest.display()))?;
    file.flush()
        .map_err(|err| format!("write {}: {err}", dest.display()))?;
    Ok(())
}

fn require_https(url: &str) -> Result<(), String> {
    if url.starts_with("https://") {
        Ok(())
    } else {
        Err(format!("refusing non-HTTPS update URL: {url}"))
    }
}

fn install_verified_update(temp_path: &Path, manifest: &DesktopManifest) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        install_windows(temp_path, manifest)
    }
    #[cfg(target_os = "macos")]
    {
        install_macos(temp_path, manifest)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = temp_path;
        Err(format!(
            "Automatic install is available on Windows and macOS. Download the update from {}",
            manifest.releases_url
        ))
    }
}

#[cfg(target_os = "windows")]
fn install_windows(temp_path: &Path, manifest: &DesktopManifest) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    let current = std::env::current_exe().map_err(|err| format!("current_exe: {err}"))?;
    let target_dir = current
        .parent()
        .ok_or_else(|| "could not resolve the RefBench install directory".to_string())?;
    ensure_writable_dir(target_dir)
        .map_err(|err| format!("{err}. Download the update from {}", manifest.releases_url))?;

    let pid = std::process::id();
    let log_path = std::env::temp_dir().join("RefBench-update.log");
    let plan = WindowsUpdatePlan::new(pid, temp_path.to_path_buf(), current.clone(), log_path);
    fs::copy(temp_path, &plan.staged).map_err(|err| {
        format!(
            "could not stage the update next to {}: {err}. Download the update from {}",
            current.display(),
            manifest.releases_url
        )
    })?;

    let script_path = std::env::temp_dir().join(format!("RefBench-update-{pid}.ps1"));
    write_windows_script(&script_path, &windows_update_script(&plan))?;

    let powershell = windows_powershell_exe();
    let mut child = Command::new(&powershell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
            &script_path.to_string_lossy(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(windows_updater_creation_flags())
        .spawn()
        .map_err(|err| format!("could not start the Windows updater: {err}"))?;

    std::thread::sleep(Duration::from_millis(750));
    match child.try_wait() {
        Ok(Some(status)) => Err(format!(
            "The Windows updater helper exited immediately ({status}). Download the update from {}",
            manifest.releases_url
        )),
        Ok(None) => {
            std::process::exit(0);
        }
        Err(err) => Err(format!(
            "could not confirm the Windows updater started: {err}"
        )),
    }
}

#[cfg(target_os = "windows")]
fn windows_powershell_exe() -> PathBuf {
    let system_root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    PathBuf::from(system_root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe")
}

#[cfg(target_os = "macos")]
fn install_macos(temp_path: &Path, manifest: &DesktopManifest) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let current = std::env::current_exe().map_err(|err| format!("current_exe: {err}"))?;
    let Some(bundle) = enclosing_app_bundle(&current) else {
        return Err(format!(
            "This RefBench build is not running from a .app bundle, so it cannot replace itself. Download the update from {}",
            manifest.releases_url
        ));
    };
    let parent = bundle
        .parent()
        .ok_or_else(|| "could not resolve the RefBench.app parent directory".to_string())?;
    ensure_writable_dir(parent)
        .map_err(|err| format!("{err}. Download the update from {}", manifest.releases_url))?;

    // Stage beside the installed bundle so the final mv is a same-volume rename.
    let work = parent.join(format!(".RefBench-update-{}", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|err| format!("create {}: {err}", work.display()))?;
    let status = Command::new("/usr/bin/ditto")
        .args(["-xk", &temp_path.to_string_lossy(), &work.to_string_lossy()])
        .status()
        .map_err(|err| format!("ditto unzip failed: {err}"))?;
    if !status.success() {
        let _ = fs::remove_dir_all(&work);
        return Err("ditto could not unzip the macOS update".into());
    }
    let staged = work.join("RefBench.app");
    if !staged.is_dir() {
        let _ = fs::remove_dir_all(&work);
        return Err(format!(
            "The macOS update archive did not contain RefBench.app. Download the update from {}",
            manifest.releases_url
        ));
    }

    let script_path = work.join("apply-update.sh");
    let pid = std::process::id();
    let script = macos_update_script(pid, &bundle, &staged, &work, temp_path);
    fs::write(&script_path, script).map_err(|err| format!("write updater script: {err}"))?;
    let mut permissions = fs::metadata(&script_path)
        .map_err(|err| format!("stat updater script: {err}"))?
        .permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&script_path, permissions)
        .map_err(|err| format!("chmod updater script: {err}"))?;
    use std::os::unix::process::CommandExt;
    Command::new("/bin/sh")
        .arg(&script_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|err| format!("could not start the macOS updater: {err}"))?;
    std::process::exit(0);
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn ensure_writable_dir(dir: &Path) -> Result<(), String> {
    let probe = dir.join(format!(".refbench-write-{}", std::process::id()));
    match File::create(&probe) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(err) => Err(format!("RefBench cannot write to {}: {err}", dir.display())),
    }
}

fn required_string(value: &Value, key: &str) -> Result<String, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .ok_or_else(|| format!("version manifest is missing {key}"))
}

fn optional_string(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn parse_asset(assets: &Value, key: &str) -> Result<DesktopAsset, String> {
    let asset = assets
        .get(key)
        .ok_or_else(|| format!("version manifest is missing assets.{key}"))?;
    let sha256 = match asset.get("sha256") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.trim().is_empty() => None,
        Some(Value::String(text)) => Some(normalize_sha256(text)?),
        Some(_) => return Err(format!("assets.{key}.sha256 must be a string or null")),
    };
    Ok(DesktopAsset {
        filename: required_string(asset, "filename")?,
        url: required_string(asset, "url")?,
        sha256,
    })
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn sample_manifest_json(latest: &str, min: &str, mandatory: bool) -> String {
        format!(
            r#"{{
                "latest_version": "{latest}",
                "min_required_version": "{min}",
                "mandatory": {mandatory},
                "release_notes": "Bug fixes.",
                "releases_url": "https://github.com/supergus/refbench-desktop/releases/latest",
                "checksums_url": "https://github.com/supergus/refbench-desktop/releases/latest/download/SHA256SUMS.txt",
                "assets": {{
                    "windows": {{
                        "filename": "RefBench.exe",
                        "url": "https://github.com/supergus/refbench-desktop/releases/latest/download/RefBench.exe",
                        "sha256": null
                    }},
                    "macos": {{
                        "filename": "RefBench-macos.app.zip",
                        "url": "https://github.com/supergus/refbench-desktop/releases/latest/download/RefBench-macos.app.zip",
                        "sha256": null
                    }}
                }}
            }}"#
        )
    }

    fn sample_manifest(latest: &str, min: &str, mandatory: bool) -> DesktopManifest {
        parse_manifest(&sample_manifest_json(latest, min, mandatory)).unwrap()
    }

    fn temp_file(name: &str, bytes: &[u8]) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("refbench-update-{nanos}-{name}"));
        fs::write(&path, bytes).unwrap();
        path
    }

    fn serve_once(status: &str, body: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let status = status.to_string();
        let body = body.to_string();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn semver_compares_numeric_patch_versions() {
        assert_eq!(version_less_than("1.0.0", "1.0.1"), Some(true));
        assert_eq!(version_less_than("1.0.1", "1.0.0"), Some(false));
        assert_eq!(version_less_than("1.0.9", "1.0.10"), Some(true));
        assert_eq!(version_less_than("1.0.10", "1.0.9"), Some(false));
        assert_eq!(parse_semver("1.0.0"), Some((1, 0, 0)));
        assert_eq!(parse_semver("not-a-version"), None);
    }

    #[test]
    fn update_required_honors_min_version_and_mandatory_flag() {
        let below_min = sample_manifest("1.0.2", "1.0.1", false);
        assert!(update_required("1.0.0", &below_min));

        let mandatory_latest = sample_manifest("1.0.1", "1.0.0", true);
        assert!(update_required("1.0.0", &mandatory_latest));
        assert!(!update_required("1.0.1", &mandatory_latest));

        let optional_latest = sample_manifest("1.0.1", "1.0.0", false);
        assert!(!update_required("1.0.0", &optional_latest));

        let current = sample_manifest("1.0.0", "1.0.0", true);
        assert!(!update_required("1.0.0", &current));
    }

    #[test]
    fn offline_network_and_malformed_json_fail_open() {
        assert_eq!(
            decide_update("1.0.0", Err("timed out".into()), false),
            CheckDecision::Allow
        );
        assert_eq!(
            decide_update("1.0.0", Ok("not-json".into()), false),
            CheckDecision::Allow
        );
        assert_eq!(
            decide_update("1.0.0", Ok("{\"latest_version\":\"1.0.1\"}".into()), false),
            CheckDecision::Allow
        );
        assert_eq!(
            decide_update(
                "1.0.0",
                Ok(sample_manifest_json("1.0.1", "1.0.1", true)),
                true
            ),
            CheckDecision::Allow
        );
        match decide_update(
            "1.0.0",
            Ok(sample_manifest_json("1.0.1", "1.0.1", true)),
            false,
        ) {
            CheckDecision::Require(manifest) => {
                assert_eq!(manifest.latest_version, "1.0.1");
            }
            CheckDecision::Allow => panic!("expected a required update"),
        }
    }

    #[test]
    fn live_http_errors_fail_open() {
        assert_eq!(
            check_for_update("http://127.0.0.1:1", "1.0.0"),
            CheckDecision::Allow
        );

        let refused = serve_once("503 Service Unavailable", "{\"error\":\"nope\"}");
        assert_eq!(check_for_update(&refused, "1.0.0"), CheckDecision::Allow);

        let malformed = serve_once("200 OK", "this is not json");
        assert_eq!(check_for_update(&malformed, "1.0.0"), CheckDecision::Allow);

        let body = sample_manifest_json("1.0.1", "1.0.1", true);
        let ok = serve_once("200 OK", &body);
        match check_for_update(&ok, "1.0.0") {
            CheckDecision::Require(manifest) => assert_eq!(manifest.min_required_version, "1.0.1"),
            CheckDecision::Allow => panic!("expected a required update from a valid manifest"),
        }
    }

    #[test]
    fn sha256sums_parsing_and_verification() {
        let sums = "\
# comment\n\
aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa  RefBench.exe\n\
bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb *RefBench-macos.app.zip\n\
";
        assert_eq!(
            parse_sha256sums(sums, "RefBench.exe").unwrap(),
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert_eq!(
            parse_sha256sums(sums, "RefBench-macos.app.zip").unwrap(),
            "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
        );
        assert!(parse_sha256sums(sums, "missing.bin").is_err());

        let path = temp_file("payload.bin", b"refbench-update");
        let digest = sha256_file(&path).unwrap();
        verify_sha256(&path, &digest).unwrap();
        verify_sha256(&path, &digest.to_ascii_uppercase()).unwrap();
        let mismatch = verify_sha256(
            &path,
            "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
        )
        .unwrap_err();
        assert!(mismatch.contains("SHA-256 mismatch"));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn bundle_path_resolution_finds_app_and_rejects_bare_binaries() {
        let bundled = PathBuf::from("/Applications/RefBench.app/Contents/MacOS/RefBench");
        assert_eq!(
            enclosing_app_bundle(&bundled),
            Some(PathBuf::from("/Applications/RefBench.app"))
        );
        let nested = PathBuf::from("/Users/mix/RefBench.app/Contents/MacOS/RefBench");
        assert_eq!(
            enclosing_app_bundle(&nested),
            Some(PathBuf::from("/Users/mix/RefBench.app"))
        );
        assert_eq!(
            enclosing_app_bundle(Path::new("/usr/local/bin/refbench-app")),
            None
        );
        assert_eq!(
            enclosing_app_bundle(Path::new("/tmp/target/debug/refbench-app")),
            None
        );
    }

    #[test]
    fn skip_flag_accepts_truthy_values() {
        assert!(skip_update_check_value(Some("1")));
        assert!(skip_update_check_value(Some("true")));
        assert!(!skip_update_check_value(Some("0")));
        assert!(!skip_update_check_value(None));
    }

    #[test]
    fn update_dialog_version_label_is_ascii() {
        let label = update_version_label("1.0.2", "1.0.3");
        assert_eq!(label, "RefBench 1.0.2 -> 1.0.3");
        assert!(label.is_ascii());
        assert!(!label.contains('→'));
    }

    #[test]
    fn windows_updater_flags_keep_a_hidden_console() {
        let flags = windows_updater_creation_flags();
        assert_eq!(
            flags & WINDOWS_UPDATER_CREATE_NO_WINDOW,
            WINDOWS_UPDATER_CREATE_NO_WINDOW
        );
        assert_eq!(
            flags & WINDOWS_UPDATER_CREATE_NEW_PROCESS_GROUP,
            WINDOWS_UPDATER_CREATE_NEW_PROCESS_GROUP
        );
        assert_eq!(flags & WINDOWS_UPDATER_DETACHED_PROCESS, 0);
    }

    #[test]
    fn windows_script_quotes_spaces_and_cross_drive_paths() {
        let destination = PathBuf::from(r"D:\chris\Desktop\Grok Bots\RefBench.exe");
        let source = PathBuf::from(r"C:\Users\mix\AppData\Local\Temp\RefBench-update.exe");
        let log = PathBuf::from(r"C:\Users\O'Brien\AppData\Local\Temp\RefBench-update.log");
        let plan = WindowsUpdatePlan::new(4242, source, destination.clone(), log);
        let script = windows_update_script(&plan);

        assert!(script.contains("$targetPid = 4242"));
        assert!(!script.contains("$PID"));
        assert!(!script.to_ascii_lowercase().contains("$pid "));
        assert!(script.contains(r"'C:\Users\mix\AppData\Local\Temp\RefBench-update.exe'"));
        assert!(script.contains(r"'D:\chris\Desktop\Grok Bots\RefBench.exe'"));
        assert!(script.contains(r"'D:\chris\Desktop\Grok Bots\RefBench.exe.update'"));
        assert!(script.contains(r"'D:\chris\Desktop\Grok Bots\RefBench.exe.old'"));
        assert!(script.contains(r"'C:\Users\O''Brien\AppData\Local\Temp\RefBench-update.log'"));
        assert!(script.contains("[System.Diagnostics.Process]::GetProcessById($targetPid)"));
        assert!(script.contains("$proc.WaitForExit"));
        assert!(script.contains("[System.IO.File]::Replace($staged, $dst, $backup, $true)"));
        assert!(script.contains("[System.IO.File]::Move($backup, $dst)"));
        assert!(script.contains("Start-Process -FilePath $dst -WorkingDirectory $workDir"));
        assert!(script.contains("Remove-Item -LiteralPath $src"));
        assert!(script.contains("Remove-Item -LiteralPath $staged"));
        assert!(script.contains("Remove-Item -LiteralPath $backup"));
        assert_eq!(
            windows_staged_path(&destination),
            PathBuf::from(r"D:\chris\Desktop\Grok Bots\RefBench.exe.update")
        );
        assert_eq!(
            windows_backup_path(&destination),
            PathBuf::from(r"D:\chris\Desktop\Grok Bots\RefBench.exe.old")
        );
    }

    #[test]
    fn windows_script_escapes_powershell_metacharacters() {
        assert_eq!(
            powershell_single_quoted(r"C:\Users\O'Brien\RefBench.exe"),
            r"'C:\Users\O''Brien\RefBench.exe'"
        );
        assert_eq!(
            powershell_single_quoted(r"D:\mix\$Recycle\RefBench.exe"),
            r"'D:\mix\$Recycle\RefBench.exe'"
        );
    }

    #[test]
    fn windows_script_file_is_utf8_with_bom() {
        let path = temp_file("update.ps1", b"");
        write_windows_script(&path, "Write-Output 'ok'\r\n").unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!(&bytes[..3], &[0xEF, 0xBB, 0xBF]);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn macos_script_quotes_spaces_and_waits_for_pid() {
        let script = macos_update_script(
            99,
            Path::new("/Users/mix/Grok Bots/RefBench.app"),
            Path::new("/Users/mix/Grok Bots/.RefBench-update-99/RefBench.app"),
            Path::new("/Users/mix/Grok Bots/.RefBench-update-99"),
            Path::new("/tmp/RefBench-macos.app.zip"),
        );
        assert!(script.contains("PID=99"));
        assert!(script.contains("BUNDLE='/Users/mix/Grok Bots/RefBench.app'"));
        assert!(script.contains("while kill -0 \"$PID\""));
        assert!(script.contains("open -n \"$BUNDLE\""));
        assert_eq!(
            sh_single_quoted("/Users/O'Brien/RefBench.app"),
            "'/Users/O'\\''Brien/RefBench.app'"
        );
    }
}
