//! Bounce-stage selection for mix vs master comparison.
//!
//! Defaults to Mix / Pre-Master. Filename hints can flip the selector until
//! the user picks a stage explicitly.

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BounceStage {
    Mix,
    Master,
}

impl Default for BounceStage {
    fn default() -> Self {
        Self::Mix
    }
}

impl BounceStage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mix => "mix",
            Self::Master => "master",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mix => "Mix / Pre-Master",
            Self::Master => "Master",
        }
    }
}

pub fn infer_bounce_stage(filename: &str) -> BounceStage {
    let lowered = filename.to_ascii_lowercase();
    if lowered.contains("pre-master")
        || lowered.contains("pre_master")
        || lowered.contains("premaster")
        || lowered.contains("mix")
    {
        return BounceStage::Mix;
    }
    if lowered.contains("master") {
        return BounceStage::Master;
    }
    BounceStage::Mix
}

pub fn infer_bounce_stage_from_path(path: Option<&Path>) -> BounceStage {
    path.and_then(|item| item.file_name())
        .and_then(|name| name.to_str())
        .map(infer_bounce_stage)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn defaults_to_mix_and_honors_filename_hints() {
        assert_eq!(BounceStage::default(), BounceStage::Mix);
        assert_eq!(infer_bounce_stage("Night Bus Mix.wav"), BounceStage::Mix);
        assert_eq!(infer_bounce_stage("song_pre-master.wav"), BounceStage::Mix);
        assert_eq!(infer_bounce_stage("song_pre_master.wav"), BounceStage::Mix);
        assert_eq!(infer_bounce_stage("song-premaster.wav"), BounceStage::Mix);
        assert_eq!(infer_bounce_stage("Night Bus Master.wav"), BounceStage::Master);
        assert_eq!(infer_bounce_stage("bounce-final.wav"), BounceStage::Mix);
        assert_eq!(
            infer_bounce_stage_from_path(Some(Path::new("/tmp/album/premaster.flac"))),
            BounceStage::Mix
        );
        assert_eq!(
            infer_bounce_stage_from_path(Some(&PathBuf::from("/tmp/album/final-master.wav"))),
            BounceStage::Master
        );
        assert_eq!(BounceStage::Mix.as_str(), "mix");
        assert_eq!(BounceStage::Master.label(), "Master");
    }
}
