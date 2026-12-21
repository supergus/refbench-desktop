//! Folder scanning, mix auto-detection, and drop assignment.
//! Pure logic so unit tests can run without a display server.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

pub const LOSSLESS_AUDIO_EXTENSIONS: &[&str] = &["wav", "wave", "aif", "aiff", "flac", "caf"];
pub const ALL_AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "wave", "aif", "aiff", "flac", "caf", "mp3", "m4a", "mp4", "aac", "ogg",
];
pub const GUI_AUDIO_EXTENSIONS: &[&str] = ALL_AUDIO_EXTENSIONS;
pub const LOSSY_FORMAT_WARNING: &str = "Lossy format selected — measurements may differ from a lossless WAV/AIFF/FLAC bounce (especially high frequencies and true peak). Analysis still runs normally.";
pub const MAYBE_LOSSY_CONTAINER_NOTE: &str = "M4A/MP4 selected — RefBench will confirm whether the codec is AAC (lossy) or ALAC (lossless) after decoding. Analysis still runs normally.";
const MIX_TOKENS: &[(&str, u8)] = &[
    ("mix", 5),
    ("master", 4),
    ("bounce", 3),
    ("print", 2),
    ("full", 1),
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionFiles {
    pub main_mix: Option<PathBuf>,
    pub stems: Vec<PathBuf>,
    pub project_title: String,
    pub revision_label: String,
    pub title_is_auto: bool,
}

impl SessionFiles {
    pub fn new() -> Self {
        Self {
            title_is_auto: true,
            ..Self::default()
        }
    }

    pub fn apply_paths(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        let expanded = expand_dropped_paths(paths)?;
        if expanded.audio.is_empty() {
            return Err(
                "drop WAV, AIFF, FLAC, CAF, MP3, M4A, MP4, AAC, or OGG files, or a folder that contains them"
                    .into(),
            );
        }
        if expanded.audio.len() == 1 && expanded.folder_name.is_none() {
            self.assign_single(&expanded.audio[0]);
        } else {
            self.assign_many(&expanded.audio);
        }
        if self.title_is_auto || self.project_title.trim().is_empty() {
            self.project_title =
                default_project_title(expanded.folder_name.as_deref(), self.main_mix.as_deref());
            self.title_is_auto = true;
        }
        Ok(())
    }

    pub fn set_main_mix(&mut self, path: PathBuf) {
        if !is_gui_audio_path(&path) {
            return;
        }
        if let Some(previous) = self.main_mix.replace(path.clone()) {
            if previous != path {
                self.push_stem(previous);
            }
        }
        self.stems.retain(|stem| stem != &path);
        self.refresh_auto_title();
    }

    pub fn add_stems(&mut self, paths: &[PathBuf]) {
        for path in paths {
            if is_gui_audio_path(path) {
                if self.main_mix.as_ref() == Some(path) {
                    continue;
                }
                self.push_stem(path.clone());
            }
        }
    }

    pub fn promote_stem(&mut self, index: usize) {
        if index >= self.stems.len() {
            return;
        }
        let next = self.stems.remove(index);
        if let Some(previous) = self.main_mix.replace(next) {
            self.stems.insert(index.min(self.stems.len()), previous);
        }
        self.refresh_auto_title();
    }

    pub fn remove_stem(&mut self, index: usize) {
        if index < self.stems.len() {
            self.stems.remove(index);
        }
    }

    pub fn clear(&mut self) {
        self.main_mix = None;
        self.stems.clear();
        if self.title_is_auto {
            self.project_title.clear();
        }
    }

    fn assign_single(&mut self, path: &Path) {
        if self.main_mix.is_none() {
            self.main_mix = Some(path.to_path_buf());
            self.stems.retain(|stem| stem != path);
        } else if self.main_mix.as_deref() != Some(path) {
            self.push_stem(path.to_path_buf());
        }
    }

    fn assign_many(&mut self, files: &[PathBuf]) {
        let mix_index = detect_main_mix_index(files).unwrap_or(0);
        let mix = files[mix_index].clone();
        if let Some(previous) = self.main_mix.replace(mix.clone()) {
            if previous != mix && !files.iter().any(|path| path == &previous) {
                self.push_stem(previous);
            }
        }
        for (index, path) in files.iter().enumerate() {
            if index == mix_index {
                continue;
            }
            self.push_stem(path.clone());
        }
        self.stems.retain(|stem| stem != &mix);
    }

    fn push_stem(&mut self, path: PathBuf) {
        if self.main_mix.as_ref() == Some(&path) {
            return;
        }
        if !self.stems.iter().any(|stem| stem == &path) {
            self.stems.push(path);
        }
    }

    fn refresh_auto_title(&mut self) {
        if self.title_is_auto {
            self.project_title = default_project_title(None, self.main_mix.as_deref());
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ExpandedDrop {
    pub audio: Vec<PathBuf>,
    pub folder_name: Option<String>,
}

pub fn is_gui_audio_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            GUI_AUDIO_EXTENSIONS
                .iter()
                .any(|allowed| ext.eq_ignore_ascii_case(allowed))
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LossySelection {
    None,
    Lossy,
    ConfirmAfterDecode,
}

pub fn extension_lossy_selection(path: &Path) -> LossySelection {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("mp3" | "ogg" | "aac") => LossySelection::Lossy,
        Some("m4a" | "mp4") => LossySelection::ConfirmAfterDecode,
        _ => LossySelection::None,
    }
}

/// Immediate warning or container note for the current mix and stems.
/// `confirmed` maps a path to the decoded lossy flag when a probe has finished.
pub fn session_lossy_notice(
    files: &SessionFiles,
    confirmed: &std::collections::HashMap<PathBuf, bool>,
) -> Option<&'static str> {
    let mut saw_unconfirmed_container = false;
    let mut paths = Vec::new();
    if let Some(mix) = &files.main_mix {
        paths.push(mix);
    }
    paths.extend(files.stems.iter());
    for path in paths {
        if let Some(lossy) = confirmed.get(path) {
            if *lossy {
                return Some(LOSSY_FORMAT_WARNING);
            }
            continue;
        }
        match extension_lossy_selection(path) {
            LossySelection::Lossy => return Some(LOSSY_FORMAT_WARNING),
            LossySelection::ConfirmAfterDecode => saw_unconfirmed_container = true,
            LossySelection::None => {}
        }
    }
    if saw_unconfirmed_container {
        Some(MAYBE_LOSSY_CONTAINER_NOTE)
    } else {
        None
    }
}

pub fn scan_folder(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    let entries = fs::read_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            continue;
        }
        if is_ignored_sidecar(&path) {
            continue;
        }
        if is_gui_audio_path(&path) {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

pub fn expand_dropped_paths(paths: &[PathBuf]) -> Result<ExpandedDrop, String> {
    let mut audio = Vec::new();
    let mut seen = HashSet::new();
    let mut folder_name = None;
    let mut saw_folder = false;
    for path in paths {
        if path.is_dir() {
            saw_folder = true;
            if folder_name.is_none() {
                folder_name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_string);
            }
            for file in scan_folder(path)? {
                if seen.insert(file.clone()) {
                    audio.push(file);
                }
            }
        } else if is_gui_audio_path(path) && seen.insert(path.clone()) {
            audio.push(path.clone());
        }
    }
    if !saw_folder {
        folder_name = None;
    }
    Ok(ExpandedDrop { audio, folder_name })
}

pub fn mix_token_score(path: &Path) -> u8 {
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let tokens: Vec<&str> = stem
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    MIX_TOKENS
        .iter()
        .filter(|(token, _)| tokens.iter().any(|part| part == token))
        .map(|(_, score)| *score)
        .max()
        .unwrap_or(0)
}

pub fn detect_main_mix_index(files: &[PathBuf]) -> Option<usize> {
    let mut best: Option<(usize, u8)> = None;
    for (index, path) in files.iter().enumerate() {
        let score = mix_token_score(path);
        if score == 0 {
            continue;
        }
        match best {
            Some((_, best_score)) if score <= best_score => {}
            _ => best = Some((index, score)),
        }
    }
    best.map(|(index, _)| index)
}

/// Filename shown in a Bus Stems row. Falls back to `stem` when the path has no UTF-8 name.
pub fn stem_display_name(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("stem")
}

pub fn default_project_title(folder_name: Option<&str>, mix: Option<&Path>) -> String {
    if let Some(folder) = folder_name.map(str::trim).filter(|value| !value.is_empty()) {
        return folder.to_string();
    }
    mix.and_then(|path| path.file_stem())
        .and_then(|stem| stem.to_str())
        .unwrap_or("")
        .to_string()
}

fn is_ignored_sidecar(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    name == ".ds_store"
        || name.ends_with(".txt")
        || name.ends_with(".json")
        || name.ends_with(".refbench.txt")
        || name.ends_with(".refbench.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("refbench-app-drop-{stamp}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        File::create(&path).unwrap();
        path
    }

    #[test]
    fn folder_scan_is_non_recursive_and_ignores_sidecars() {
        let dir = temp_dir();
        touch(&dir, "Drums.wav");
        touch(&dir, "Bass.FLAC");
        touch(&dir, "Vox.mp3");
        touch(&dir, "Keys.mp4");
        touch(&dir, "notes.txt");
        touch(&dir, "bounce.refbench.json");
        touch(&dir, ".DS_Store");
        let nested = dir.join("nested");
        fs::create_dir_all(&nested).unwrap();
        touch(&nested, "hidden.wav");
        let files = scan_folder(&dir).unwrap();
        let names: Vec<_> = files
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            names,
            vec![
                "Bass.FLAC".to_string(),
                "Drums.wav".to_string(),
                "Keys.mp4".to_string(),
                "Vox.mp3".to_string()
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mix_heuristic_matches_tokens_and_ignores_remix() {
        assert!(mix_token_score(Path::new("NightBus_Mix_v2.wav")) > 0);
        assert!(mix_token_score(Path::new("master.aiff")) > 0);
        assert!(mix_token_score(Path::new("full-print.flac")) > 0);
        assert!(mix_token_score(Path::new("song-bounce.wav")) > 0);
        assert_eq!(mix_token_score(Path::new("remix.wav")), 0);
        assert_eq!(mix_token_score(Path::new("Drums.wav")), 0);
        let files = vec![
            PathBuf::from("Drums.wav"),
            PathBuf::from("Night Bus Mix.wav"),
            PathBuf::from("Bass.wav"),
        ];
        assert_eq!(detect_main_mix_index(&files), Some(1));
        let untitled = vec![PathBuf::from("a.wav"), PathBuf::from("b.wav")];
        assert_eq!(detect_main_mix_index(&untitled), None);
    }

    #[test]
    fn gui_audio_paths_include_lossy_and_wave_extensions() {
        for name in [
            "mix.wav", "mix.WAVE", "mix.aif", "mix.aiff", "mix.flac", "mix.caf", "mix.mp3",
            "mix.m4a", "mix.mp4", "mix.aac", "mix.ogg",
        ] {
            assert!(is_gui_audio_path(Path::new(name)), "{name}");
        }
        assert!(!is_gui_audio_path(Path::new("notes.txt")));
        assert_eq!(
            extension_lossy_selection(Path::new("bounce.mp3")),
            LossySelection::Lossy
        );
        assert_eq!(
            extension_lossy_selection(Path::new("bounce.mp4")),
            LossySelection::ConfirmAfterDecode
        );
        let mut session = SessionFiles::new();
        session.set_main_mix(PathBuf::from("/tmp/bounce.mp3"));
        let confirmed = std::collections::HashMap::new();
        assert_eq!(
            session_lossy_notice(&session, &confirmed),
            Some(LOSSY_FORMAT_WARNING)
        );
        session.clear();
        session.set_main_mix(PathBuf::from("/tmp/bounce.m4a"));
        assert_eq!(
            session_lossy_notice(&session, &confirmed),
            Some(MAYBE_LOSSY_CONTAINER_NOTE)
        );
        let mut alac = std::collections::HashMap::new();
        alac.insert(PathBuf::from("/tmp/bounce.m4a"), false);
        assert_eq!(session_lossy_notice(&session, &alac), None);
        let mut aac = std::collections::HashMap::new();
        aac.insert(PathBuf::from("/tmp/bounce.m4a"), true);
        assert_eq!(
            session_lossy_notice(&session, &aac),
            Some(LOSSY_FORMAT_WARNING)
        );
    }

    #[test]
    fn single_drop_fills_mix_then_stems_and_promotion_swaps() {
        let mut session = SessionFiles::new();
        session
            .apply_paths(&[PathBuf::from("/tmp/Drums.wav")])
            .unwrap();
        assert_eq!(session.main_mix, Some(PathBuf::from("/tmp/Drums.wav")));
        session
            .apply_paths(&[PathBuf::from("/tmp/Bass.wav")])
            .unwrap();
        assert_eq!(session.stems, vec![PathBuf::from("/tmp/Bass.wav")]);
        session
            .apply_paths(&[PathBuf::from("/tmp/Bass.wav")])
            .unwrap();
        assert_eq!(session.stems.len(), 1);
        session.promote_stem(0);
        assert_eq!(session.main_mix, Some(PathBuf::from("/tmp/Bass.wav")));
        assert_eq!(session.stems, vec![PathBuf::from("/tmp/Drums.wav")]);
        session.remove_stem(0);
        assert!(session.stems.is_empty());
        session.clear();
        assert!(session.main_mix.is_none());
    }

    #[test]
    fn multi_drop_assigns_mix_keyword_and_project_title_from_folder_or_stem() {
        let dir = temp_dir();
        let folder = dir.join("Night Bus");
        fs::create_dir_all(&folder).unwrap();
        touch(&folder, "Drums.wav");
        touch(&folder, "NightBus_Mix.wav");
        touch(&folder, "Bass.aiff");
        touch(&folder, "readme.txt");
        let mut session = SessionFiles::new();
        session.apply_paths(&[folder.clone()]).unwrap();
        assert_eq!(
            session.main_mix.as_ref().and_then(|path| path.file_name()),
            Some(std::ffi::OsStr::new("NightBus_Mix.wav"))
        );
        assert_eq!(session.stems.len(), 2);
        assert_eq!(session.project_title, "Night Bus");
        assert_eq!(
            default_project_title(None, Some(Path::new("/mixes/print-final.wav"))),
            "print-final"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stem_display_name_uses_the_utf8_filename() {
        assert_eq!(
            stem_display_name(Path::new(
                "/tmp/08 - Robert Schumann Kreisleriana, Op. 16 - VIII. Schnell und spielerisch.wav"
            )),
            "08 - Robert Schumann Kreisleriana, Op. 16 - VIII. Schnell und spielerisch.wav"
        );
        assert_eq!(stem_display_name(Path::new("/")), "stem");
    }
}
