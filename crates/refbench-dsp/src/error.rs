use thiserror::Error;

#[derive(Debug, Error)]
pub enum DspError {
    #[error("sample rate must be between 1000 and 384000 Hz")]
    InvalidSampleRate,
    #[error("audio contains no samples")]
    Empty,
    #[error("audio contains non-finite samples")]
    NonFinite,
    #[error("channel count must be at least 1")]
    NoChannels,
    #[error("interleaved buffer length is not divisible by the channel count")]
    ChannelMismatch,
    #[error("unknown detail level '{0}', expected compact or fine")]
    BadDetail(String),
    #[error("unsupported audio format: {0}")]
    UnsupportedFormat(String),
    #[error("could not read audio: {0}")]
    Io(String),
    #[error("resample failed: {0}")]
    Resample(String),
    #[error("gain override rejected: {0}")]
    GainOverride(String),
}
