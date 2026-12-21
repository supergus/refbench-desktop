//! Upload compact local TrackVector measurements. Audio never leaves this machine.

use std::path::{Path, PathBuf};

use refbench_dsp::{analyze_file_with_mask, kept_frame_mask_file, Detail};
use serde_json::{json, Value};

use crate::api;
use crate::config::{self, Config};
use crate::oauth;

const PROJECTS_URL: &str = "https://refbench.app/projects/";
const STEM_ROLES: &[&str] = &["drums", "bass", "vocals", "keys", "guitars", "fx", "other"];

pub struct SyncRequest<'a> {
    pub source: &'a Path,
    pub vector: &'a Value,
    pub project_title: Option<&'a str>,
    pub label: Option<&'a str>,
    pub stems: &'a [PathBuf],
    pub stem_integrity: Option<&'a Value>,
    pub reference_target: ReferenceTarget,
    pub stage: Option<&'a str>,
}

/// Optional reference bundle or track chosen in the desktop GUI.
///
/// `apply` is false for CLI uploads so older clients leave project defaults
/// unchanged. The GUI sets `apply` so agent mode can clear a previous target.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReferenceTarget {
    pub apply: bool,
    pub collection_slug: Option<String>,
    pub track_id: Option<String>,
    pub track_label: Option<String>,
}

impl ReferenceTarget {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn agent() -> Self {
        Self {
            apply: true,
            collection_slug: None,
            track_id: None,
            track_label: None,
        }
    }

    pub fn bundle(slug: impl Into<String>) -> Self {
        Self {
            apply: true,
            collection_slug: Some(slug.into()),
            track_id: None,
            track_label: None,
        }
    }

    pub fn track(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            apply: true,
            collection_slug: None,
            track_id: Some(id.into()),
            track_label: Some(label.into()),
        }
    }

    pub fn report_json(&self) -> Option<Value> {
        if let Some(slug) = self
            .collection_slug
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return Some(json!({
                "kind": "bundle",
                "collection_slug": slug,
            }));
        }
        if let Some(track_id) = self
            .track_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            let mut body = json!({
                "kind": "track",
                "track_id": track_id,
            });
            if let Some(label) = self
                .track_label
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
            {
                body["label"] = json!(label);
            }
            return Some(body);
        }
        None
    }
}

pub fn basename_only(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.replace('\\', "/"))
        .map(|name| name.rsplit('/').next().unwrap_or(name.as_str()).to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "bounce".to_string())
}

pub fn infer_stem_role(name: &str) -> &'static str {
    let lowered = name.to_ascii_lowercase();
    for role in STEM_ROLES {
        if *role != "other" && lowered.contains(role) {
            return role;
        }
    }
    if lowered.contains("vocal")
        || lowered.contains("vox")
        || lowered.contains("bgv")
        || lowered.contains("lead")
        || lowered.contains("choir")
    {
        return "vocals";
    }
    if lowered.contains("guitar") || lowered.contains("gtr") {
        return "guitars";
    }
    if lowered.contains("drum")
        || lowered.contains("kick")
        || lowered.contains("snare")
        || lowered.contains("perc")
        || lowered.contains("hats")
        || lowered.contains("overheads")
        || lowered.contains("cymbals")
        || has_token(&lowered, "oh")
    {
        return "drums";
    }
    if lowered.contains("bass") || lowered.contains("sub") || lowered.contains("808") {
        return "bass";
    }
    if lowered.contains("key")
        || lowered.contains("piano")
        || lowered.contains("synth")
        || lowered.contains("pad")
        || lowered.contains("organ")
        || lowered.contains("strings")
        || lowered.contains("rhodes")
    {
        return "keys";
    }
    if lowered.contains("fx")
        || lowered.contains("verb")
        || lowered.contains("reverb")
        || lowered.contains("delay")
        || lowered.contains("send")
        || lowered.contains("return")
    {
        return "fx";
    }
    "other"
}

fn has_token(name: &str, token: &str) -> bool {
    name.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part == token)
}

/// Map a caller-supplied role or alias onto the canonical bus role.
pub fn canonical_stem_role(role: &str) -> &'static str {
    let lowered = role.trim().to_ascii_lowercase();
    if STEM_ROLES.contains(&lowered.as_str()) {
        return STEM_ROLES
            .iter()
            .copied()
            .find(|item| *item == lowered)
            .unwrap_or("other");
    }
    infer_stem_role(&lowered)
}

pub fn stem_name(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .unwrap_or("stem")
        .to_string()
}

pub fn measure_stems(stems: &[PathBuf], bounce: &Value) -> Result<Vec<Value>, String> {
    measure_stems_with_bounce(stems, bounce, None)
}

pub fn measure_stems_with_bounce(
    stems: &[PathBuf],
    bounce: &Value,
    bounce_path: Option<&Path>,
) -> Result<Vec<Value>, String> {
    if stems.is_empty() {
        return Ok(Vec::new());
    }
    let gain = bounce["normalization"]["applied_gain_db"]
        .as_f64()
        .ok_or_else(|| {
            "bounce has no applied_gain_db, so stems cannot share its scale".to_string()
        })?;
    let mask = match bounce_path {
        Some(path) => Some(
            kept_frame_mask_file(path, bounce["normalization"]["applied_gain_db"].as_f64())
                .map_err(|err| err.to_string())?,
        ),
        None => None,
    };
    let mut payload = Vec::new();
    for path in stems {
        let name = stem_name(path);
        let role = infer_stem_role(&name);
        let vector = analyze_file_with_mask(path, Detail::Compact, Some(gain), mask.as_deref())
            .map_err(|err| err.to_string())?;
        payload.push(json!({
            "name": name,
            "role": role,
            "vector": vector,
        }));
    }
    Ok(payload)
}

pub fn build_sync_payload(
    source: &Path,
    vector: &Value,
    project_title: Option<&str>,
    label: Option<&str>,
    bus_stems: Option<&[Value]>,
    stem_integrity: Option<&Value>,
) -> Value {
    build_sync_payload_with_target(
        source,
        vector,
        project_title,
        label,
        bus_stems,
        stem_integrity,
        &ReferenceTarget::none(),
    )
}

pub fn build_sync_payload_with_target(
    source: &Path,
    vector: &Value,
    project_title: Option<&str>,
    label: Option<&str>,
    bus_stems: Option<&[Value]>,
    stem_integrity: Option<&Value>,
    reference_target: &ReferenceTarget,
) -> Value {
    build_sync_payload_with_stage(
        source,
        vector,
        project_title,
        label,
        bus_stems,
        stem_integrity,
        reference_target,
        None,
    )
}

pub fn build_sync_payload_with_stage(
    source: &Path,
    vector: &Value,
    project_title: Option<&str>,
    label: Option<&str>,
    bus_stems: Option<&[Value]>,
    stem_integrity: Option<&Value>,
    reference_target: &ReferenceTarget,
    stage: Option<&str>,
) -> Value {
    let mut body = json!({
        "vector": vector,
        "source_filename": basename_only(source),
    });
    if let Some(title) = project_title
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        body["project_title"] = json!(title);
    }
    if let Some(label) = label.map(str::trim).filter(|value| !value.is_empty()) {
        body["label"] = json!(label);
    }
    if let Some(stems) = bus_stems.filter(|items| !items.is_empty()) {
        body["bus_stems"] = json!(stems);
    }
    if let Some(integrity) = stem_integrity {
        body["stem_integrity"] = integrity.clone();
    }
    if reference_target.apply {
        body["default_collection_slug"] = json!(reference_target
            .collection_slug
            .as_deref()
            .map(str::trim)
            .unwrap_or(""));
        body["default_reference_track_id"] = json!(reference_target
            .track_id
            .as_deref()
            .map(str::trim)
            .unwrap_or(""));
        body["default_reference_track_label"] = json!(reference_target
            .track_label
            .as_deref()
            .map(str::trim)
            .unwrap_or(""));
    }
    if let Some(stage) = stage.map(str::trim).filter(|value| !value.is_empty()) {
        body["stage"] = json!(stage);
    }
    body
}

pub fn payload_has_audio_bytes(payload: &Value) -> bool {
    contains_audio(payload)
}

pub fn sync_summary(response: &Value) -> String {
    let title = response["project"]["title"]
        .as_str()
        .unwrap_or("Untitled track");
    let rev = response["revision"]["rev_number"]
        .as_i64()
        .or_else(|| response["revision"]["label"].as_str().and_then(parse_rev))
        .unwrap_or(1);
    format!("Synced {title} v{rev} {PROJECTS_URL}")
}

pub fn stem_entry(path: &Path, vector: &Value) -> Value {
    let name = stem_name(path);
    let role = infer_stem_role(&name);
    json!({
        "name": name,
        "role": role,
        "vector": vector,
    })
}

pub fn upload(request: SyncRequest<'_>) -> Result<String, String> {
    let stems = measure_stems_with_bounce(request.stems, request.vector, Some(request.source))?;
    upload_measured(
        request.source,
        request.vector,
        request.project_title,
        request.label,
        &stems,
        request.stem_integrity,
        &request.reference_target,
        request.stage,
    )
}

/// Upload already-measured mix and stem vectors. Audio paths stay local.
pub fn upload_measured(
    source: &Path,
    vector: &Value,
    project_title: Option<&str>,
    label: Option<&str>,
    stems: &[Value],
    stem_integrity: Option<&Value>,
    reference_target: &ReferenceTarget,
    stage: Option<&str>,
) -> Result<String, String> {
    let mut config = config::load();
    oauth::ensure_fresh_token(&mut config)?;
    let payload = build_sync_payload_with_stage(
        source,
        vector,
        project_title,
        label,
        Some(stems),
        stem_integrity,
        reference_target,
        stage,
    );
    if payload_has_audio_bytes(&payload) {
        return Err("sync payload unexpectedly contained audio data".into());
    }
    let filename = payload["source_filename"].as_str().unwrap_or("");
    if filename.contains('/') || filename.contains('\\') {
        return Err("sync source_filename must be a basename".into());
    }
    let response = api::request(
        &config,
        "POST",
        "/v1/measurements/sync",
        &[],
        Some(&payload),
    )?;
    Ok(sync_summary(&response))
}

pub fn should_sync(explicit: bool, no_sync: bool, config: &Config) -> bool {
    if no_sync {
        return false;
    }
    explicit || (config.auto_sync == Some(true) && config::signed_in(config))
}

/// Drag-and-drop uploads when the user is signed in, unless `auto_sync = false`
/// or `--no-sync` was passed. `--sync` still forces an upload.
pub fn should_sync_drop(
    explicit: bool,
    no_sync: bool,
    signed_in: bool,
    auto_sync: Option<bool>,
) -> bool {
    if no_sync {
        return false;
    }
    if explicit {
        return true;
    }
    signed_in && auto_sync != Some(false)
}

fn parse_rev(label: &str) -> Option<i64> {
    label.strip_prefix('v')?.parse().ok()
}

fn contains_audio(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.iter().any(|(key, child)| {
            let lowered = key.to_ascii_lowercase();
            matches!(
                lowered.as_str(),
                "pcm"
                    | "audio"
                    | "audio_bytes"
                    | "audio_url"
                    | "waveform"
                    | "wav"
                    | "flac"
                    | "raw_audio"
                    | "file_bytes"
                    | "signal"
            ) || (lowered == "samples" && child.is_array())
                || contains_audio(child)
        }),
        Value::Array(items) => items.iter().any(contains_audio),
        Value::String(text) => looks_like_audio_url(text),
        _ => false,
    }
}

fn looks_like_audio_url(value: &str) -> bool {
    let lowered = value.to_ascii_lowercase();
    (lowered.starts_with("http://")
        || lowered.starts_with("https://")
        || lowered.starts_with("file://"))
        && [
            ".wav", ".wave", ".flac", ".aiff", ".aif", ".mp3", ".m4a", ".mp4", ".aac", ".ogg",
            ".caf",
        ]
        .iter()
        .any(|suffix| lowered.contains(suffix))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    fn compact_vector() -> Value {
        json!({
            "schema_version": "1.0.0",
            "dsp_version": "1.0.0",
            "detail": "compact",
            "input": {"samples": 48000, "sample_rate": 48000, "channels": 2},
            "loudness": {"integrated_lufs": -14.0},
            "normalization": {"mode": "self_minus14_lufs", "applied_gain_db": 0.0},
            "spectrum": {"bands": []},
            "stereo": {},
            "notes": []
        })
    }

    fn fine_vector() -> Value {
        let mut vector = compact_vector();
        vector["detail"] = json!("fine");
        vector["fine"] = json!({
            "level_reference": "after -14 LUFS normalization and 48000 Hz resampling",
            "twelfth_octave_hz": [20.0, 21.2],
            "twelfth_octave_db": [-30.1, -29.4],
            "time_window_s": 3.0,
            "time_hop_s": 1.5
        });
        vector
    }

    #[test]
    fn sync_payload_uses_basename_and_contains_no_audio_bytes() {
        let source = Path::new("/Users/mixer/My Mixes/night-bus-final.wav");
        let vector = compact_vector();
        let payload = build_sync_payload(
            source,
            &vector,
            Some("Night Bus"),
            Some("print"),
            None,
            None,
        );
        let encoded = serde_json::to_vec(&payload).unwrap();
        assert_eq!(payload["source_filename"], "night-bus-final.wav");
        assert_eq!(payload["project_title"], "Night Bus");
        assert_eq!(payload["label"], "print");
        assert!(payload.get("audio").is_none());
        assert!(payload.get("pcm").is_none());
        assert!(!payload_has_audio_bytes(&payload));
        assert!(payload.get("default_collection_slug").is_none());
        assert!(payload.get("default_reference_track_id").is_none());
        assert!(!encoded.windows(4).any(|window| window == b"RIFF"));
        assert!(!String::from_utf8_lossy(&encoded).contains("/Users/mixer"));
        assert!(
            encoded.len() < 8_192,
            "compact payload was {} bytes",
            encoded.len()
        );
        let blank = build_sync_payload(source, &vector, Some("  "), Some(""), None, None);
        assert!(blank.get("project_title").is_none());
        assert!(blank.get("label").is_none());
        let windows = Path::new(r"C:\Users\Chris\My Mixes\bounce.WAV");
        assert_eq!(basename_only(windows), "bounce.WAV");
    }

    #[test]
    fn sync_summary_prints_title_revision_and_projects_url() {
        let summary = sync_summary(&json!({
            "project": {"title": "Night Bus"},
            "revision": {"rev_number": 2, "label": "v2"}
        }));
        assert_eq!(
            summary,
            "Synced Night Bus v2 https://refbench.app/projects/"
        );
    }

    #[test]
    fn drag_and_drop_auto_sync_decision_covers_signed_in_opt_out_and_signed_out() {
        assert!(should_sync_drop(false, false, true, None));
        assert!(should_sync_drop(false, false, true, Some(true)));
        assert!(!should_sync_drop(false, false, true, Some(false)));
        assert!(!should_sync_drop(false, true, true, None));
        assert!(!should_sync_drop(true, true, true, None));
        assert!(!should_sync_drop(false, false, false, None));
        assert!(!should_sync_drop(false, false, false, Some(true)));
        assert!(should_sync_drop(true, false, false, None));
    }

    #[test]
    fn cli_analyze_sync_still_requires_explicit_flag_or_auto_sync_true() {
        let mut config = crate::config::Config {
            api_url: "https://api.refbench.app".into(),
            api_key: None,
            mcp_url: "https://mcp.refbench.app".into(),
            oauth_access_token: Some("rbo_access".into()),
            oauth_refresh_token: None,
            oauth_expires_at: None,
            oauth_client_id: None,
            oauth_redirect_uri: None,
            email: Some("mixer@example.com".into()),
            plan: None,
            auto_sync: None,
            aac_check: false,
            save_local_copy: true,
            sync_analysis: None,
            path: std::path::PathBuf::from("/tmp/refbench-config.toml"),
        };
        assert!(!should_sync(false, false, &config));
        assert!(should_sync(true, false, &config));
        assert!(!should_sync(true, true, &config));
        config.auto_sync = Some(true);
        assert!(should_sync(false, false, &config));
        assert!(!should_sync(false, true, &config));
        config.auto_sync = Some(false);
        assert!(!should_sync(false, false, &config));
    }

    #[test]
    fn stem_role_aliases_cover_tier1_names() {
        assert_eq!(infer_stem_role("OH Perc Hats"), "drums");
        assert_eq!(infer_stem_role("overheads"), "drums");
        assert_eq!(infer_stem_role("cymbals"), "drums");
        assert_eq!(infer_stem_role("Sub 808"), "bass");
        assert_eq!(infer_stem_role("BGV Choir"), "vocals");
        assert_eq!(infer_stem_role("Lead Vox"), "vocals");
        assert_eq!(infer_stem_role("Plate Verb Return"), "fx");
        assert_eq!(infer_stem_role("Delay Send"), "fx");
        assert_eq!(infer_stem_role("Rhodes Pad"), "keys");
        assert_eq!(infer_stem_role("Organ Strings"), "keys");
        assert_eq!(canonical_stem_role("lead"), "vocals");
        assert_eq!(canonical_stem_role("808"), "bass");
        assert_eq!(canonical_stem_role("reverb"), "fx");
    }

    #[test]
    fn sync_payload_sends_optional_reference_target_without_audio() {
        let source = Path::new("/tmp/bounce.wav");
        let vector = compact_vector();
        let bundle = build_sync_payload_with_target(
            source,
            &vector,
            Some("Night Bus"),
            None,
            None,
            None,
            &ReferenceTarget::bundle("example-loud-rock"),
        );
        assert_eq!(bundle["default_collection_slug"], "example-loud-rock");
        assert_eq!(bundle["default_reference_track_id"], "");
        assert!(!payload_has_audio_bytes(&bundle));

        let track = build_sync_payload_with_target(
            source,
            &vector,
            Some("Night Bus"),
            None,
            None,
            None,
            &ReferenceTarget::track("ex_rock_01", "Night Bus — Example Artist (rock, 1990s)"),
        );
        assert_eq!(track["default_reference_track_id"], "ex_rock_01");
        assert_eq!(
            track["default_reference_track_label"],
            "Night Bus — Example Artist (rock, 1990s)"
        );
        assert_eq!(
            ReferenceTarget::track("ex_rock_01", "Night Bus — Example Artist (rock, 1990s)")
                .report_json()
                .unwrap()["kind"],
            "track"
        );
        let agent = build_sync_payload_with_target(
            source,
            &vector,
            Some("Night Bus"),
            None,
            None,
            None,
            &ReferenceTarget::agent(),
        );
        assert_eq!(agent["default_collection_slug"], "");
        assert_eq!(agent["default_reference_track_id"], "");
        assert!(agent.get("stage").is_none());
    }

    #[test]
    fn sync_payload_sends_optional_bounce_stage_without_audio() {
        let source = Path::new("/tmp/Night Bus Mix.wav");
        let vector = compact_vector();
        let payload = build_sync_payload_with_stage(
            source,
            &vector,
            Some("Night Bus"),
            None,
            None,
            None,
            &ReferenceTarget::none(),
            Some("mix"),
        );
        assert_eq!(payload["stage"], "mix");
        assert_eq!(payload["source_filename"], "Night Bus Mix.wav");
        assert!(!payload_has_audio_bytes(&payload));
        let master = build_sync_payload_with_stage(
            source,
            &vector,
            Some("Night Bus"),
            None,
            None,
            None,
            &ReferenceTarget::none(),
            Some("master"),
        );
        assert_eq!(master["stage"], "master");
    }

    #[test]
    fn fine_sync_payload_uses_basename_and_contains_no_audio_bytes() {
        let source = Path::new("/Users/mixer/My Mixes/night-bus-final.wav");
        let vector = fine_vector();
        let stem = json!({
            "name": "Drums",
            "role": "drums",
            "vector": fine_vector(),
        });
        let payload = build_sync_payload(
            source,
            &vector,
            Some("Night Bus"),
            Some("print"),
            Some(&[stem]),
            None,
        );
        let encoded = serde_json::to_vec(&payload).unwrap();
        assert_eq!(payload["source_filename"], "night-bus-final.wav");
        assert_eq!(payload["vector"]["detail"], "fine");
        assert_eq!(payload["bus_stems"][0]["vector"]["detail"], "fine");
        assert!(payload.get("audio").is_none());
        assert!(payload.get("pcm").is_none());
        assert!(!payload_has_audio_bytes(&payload));
        assert!(!encoded.windows(4).any(|window| window == b"RIFF"));
        assert!(!String::from_utf8_lossy(&encoded).contains("/Users/mixer"));
        assert!(
            encoded.len() < 256 * 1024,
            "fine payload was {} bytes",
            encoded.len()
        );
        let compact = serde_json::to_vec(&build_sync_payload(
            source,
            &compact_vector(),
            Some("Night Bus"),
            Some("print"),
            None,
            None,
        ))
        .unwrap();
        assert!(
            compact.len() < 8_192,
            "compact payload was {} bytes",
            compact.len()
        );
    }
}
