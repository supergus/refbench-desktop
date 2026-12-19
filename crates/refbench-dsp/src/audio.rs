//! In-memory decoders for WAV, FLAC, AIFF, MP3, M4A, Ogg Vorbis, and CAF.
//!
//! The file bytes and the decoded PCM live only inside the analysis call.
//! There is no decoder cache. `hound` and `claxon` handle ordinary files.
//! `RF64` / `BW64` and any WAV, FLAC, or AIFF that those decoders reject
//! fall back to `symphonia`. ISO MP4, Ogg Vorbis, and Core Audio (CAF)
//! are decoded only by `symphonia` and then dropped.

use std::fs::File;
use std::io::{Cursor, Read};
use std::path::Path;

use crate::error::DspError;

#[derive(Clone, Debug)]
pub struct Decoded {
    pub sample_rate: u32,
    pub channels_in: usize,
    pub left: Vec<f64>,
    pub right: Vec<f64>,
    pub mono_promoted: bool,
    pub channels_truncated: bool,
    pub format: String,
}

pub fn decode_file(path: &Path) -> Result<Decoded, DspError> {
    let mut file =
        File::open(path).map_err(|e| DspError::Io(format!("{} ({e})", path.display())))?;
    let mut head = [0u8; 12];
    let n = file
        .read(&mut head)
        .map_err(|e| DspError::Io(e.to_string()))?;
    if n < 12 {
        return Err(DspError::UnsupportedFormat(
            "file is too small to be WAV, FLAC, AIFF, MP3, M4A, Ogg, or CAF".into(),
        ));
    }
    let id = &head[0..4];
    let form = &head[8..12];
    if (id == b"RF64" || id == b"BW64") && form == b"WAVE" {
        let data = read_rest(file, &head)?;
        // Symphonia 0.5 reads RIFF. Rewrite the 64-bit container into a RIFF
        // image, keeping ds64 so the real data length can be restored.
        let normalized = normalize_rf64_bw64(&data);
        read_with_symphonia(&normalized, "wav", "wav")
    } else if id == b"RIFF" && form == b"WAVE" {
        match read_wav(path) {
            Ok(decoded) => Ok(decoded),
            Err(primary) => {
                let data = std::fs::read(path).map_err(|e| DspError::Io(e.to_string()))?;
                read_with_symphonia(&data, "wav", "wav").map_err(|fallback| {
                    DspError::Io(format!(
                        "{primary}; symphonia wav fallback failed: {fallback}"
                    ))
                })
            }
        }
    } else if id == b"fLaC" {
        match read_flac(path) {
            Ok(decoded) => Ok(decoded),
            Err(primary) => {
                let data = std::fs::read(path).map_err(|e| DspError::Io(e.to_string()))?;
                read_with_symphonia(&data, "flac", "flac").map_err(|fallback| {
                    DspError::Io(format!(
                        "{primary}; symphonia flac fallback failed: {fallback}"
                    ))
                })
            }
        }
    } else if id == b"FORM" && (form == b"AIFF" || form == b"AIFC") {
        let data = read_rest(file, &head)?;
        match read_aiff(&data) {
            Ok(decoded) => Ok(decoded),
            Err(primary) => read_with_symphonia(&data, "aiff", "aiff").map_err(|fallback| {
                DspError::Io(format!(
                    "{primary}; symphonia aiff fallback failed: {fallback}"
                ))
            }),
        }
    } else if &head[0..3] == b"ID3" || mp3_frame_sync(&head) {
        let data = read_rest(file, &head)?;
        read_with_symphonia(&data, "mp3", "mp3")
    } else if &head[4..8] == b"ftyp" {
        // ISO BMFF: size at bytes 0..4, box type `ftyp` at 4..8.
        // Covers .m4a, .mp4 audio, ALAC, and AAC. PCM stays in this buffer.
        let data = read_rest(file, &head)?;
        read_with_symphonia(&data, "m4a", "m4a")
    } else if id == b"OggS" {
        let data = read_rest(file, &head)?;
        read_with_symphonia(&data, "ogg", "ogg")
    } else if id == b"caff" {
        let data = read_rest(file, &head)?;
        read_with_symphonia(&data, "caf", "caf")
    } else {
        Err(DspError::UnsupportedFormat(
            "only WAV, FLAC, AIFF, MP3, M4A, Ogg Vorbis, and CAF are accepted".into(),
        ))
    }
}

/// Turn an `RF64` or `BW64` file into a RIFF/WAVE image symphonia can read.
///
/// The 32-bit RIFF and `data` sizes are filled from `ds64` when the original
/// fields are `0xFFFFFFFF` and the real length still fits in 32 bits.
fn normalize_rf64_bw64(data: &[u8]) -> Vec<u8> {
    if data.len() < 12 || !matches!(&data[0..4], b"RF64" | b"BW64") {
        return data.to_vec();
    }
    let mut out = data.to_vec();
    out[0..4].copy_from_slice(b"RIFF");
    let riff_len = (out.len() - 8).min(u32::MAX as usize) as u32;
    out[4..8].copy_from_slice(&riff_len.to_le_bytes());
    if let Some((data_size, size_at)) = rf64_data_size_field(&out) {
        if data_size <= u32::MAX as u64 && size_at + 4 <= out.len() {
            out[size_at..size_at + 4].copy_from_slice(&(data_size as u32).to_le_bytes());
        }
    }
    out
}

fn rf64_data_size_field(file: &[u8]) -> Option<(u64, usize)> {
    if file.len() < 12 || &file[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    let mut from_ds64 = None;
    let mut data_field = None;
    let mut data_is_sentinel = false;
    while offset + 8 <= file.len() {
        let id = &file[offset..offset + 4];
        let size = u32::from_le_bytes(file[offset + 4..offset + 8].try_into().ok()?);
        let payload = offset + 8;
        if id == b"ds64" && payload + 24 <= file.len() {
            from_ds64 = Some(u64::from_le_bytes(
                file[payload + 8..payload + 16].try_into().ok()?,
            ));
        } else if id == b"data" {
            data_field = Some(offset + 4);
            data_is_sentinel = size == u32::MAX;
        }
        let step = 8usize.saturating_add(size as usize);
        let step = step + (size as usize % 2);
        if step == 0 {
            break;
        }
        offset = offset.saturating_add(step);
        if id == b"data" {
            break;
        }
    }
    if data_is_sentinel {
        from_ds64.zip(data_field)
    } else {
        None
    }
}

fn read_rest(mut file: File, head: &[u8]) -> Result<Vec<u8>, DspError> {
    let mut data = head.to_vec();
    file.read_to_end(&mut data)
        .map_err(|e| DspError::Io(e.to_string()))?;
    Ok(data)
}

fn mp3_frame_sync(head: &[u8]) -> bool {
    head.len() >= 2 && head[0] == 0xff && (head[1] & 0xe0) == 0xe0
}

fn read_with_symphonia(
    data: &[u8],
    extension: &str,
    format_label: &'static str,
) -> Result<Decoded, DspError> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::errors::Error as SymphoniaError;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let stream = MediaSourceStream::new(Box::new(Cursor::new(data.to_vec())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(extension);
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|err| DspError::Io(format!("{format_label} probe failed: {err}")))?;
    let mut format = probed.format;
    let track = format.default_track().ok_or_else(|| {
        DspError::UnsupportedFormat(format!("{format_label} file has no audio track"))
    })?;
    let track_id = track.id;
    // MP4/AAC often omits codec_params.channels. The decoded buffer is the
    // source of truth; a header count is kept only when it matches that.
    let header_channels = track
        .codec_params
        .channels
        .map(|layout| layout.count())
        .filter(|count| *count > 0);
    let mut sample_rate = track.codec_params.sample_rate.filter(|rate| *rate > 0);
    let mut channels: Option<usize> = None;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|err| DspError::Io(format!("{format_label} decoder failed: {err}")))?;
    let mut interleaved = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(err) => return Err(DspError::Io(format!("{format_label} packet failed: {err}"))),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(err) => return Err(DspError::Io(format!("{format_label} decode failed: {err}"))),
        };
        let spec = *decoded.spec();
        let mut buffer = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        buffer.copy_interleaved_ref(decoded);
        let packet_channels = spec.channels.count().max(1);
        let target_channels = *channels.get_or_insert_with(|| {
            header_channels
                .filter(|count| *count == packet_channels)
                .unwrap_or(packet_channels)
        });
        if sample_rate.is_none() && spec.rate > 0 {
            sample_rate = Some(spec.rate);
        }
        if packet_channels == target_channels {
            interleaved.extend(buffer.samples().iter().copied().map(f64::from));
        } else {
            for frame in buffer.samples().chunks(packet_channels) {
                for index in 0..target_channels {
                    let sample = frame.get(index).copied().unwrap_or(0.0);
                    interleaved.push(f64::from(sample));
                }
            }
        }
    }
    if interleaved.is_empty() {
        return Err(DspError::Io(format!(
            "{format_label} file did not yield any PCM samples"
        )));
    }
    let channels = channels.unwrap_or(0);
    let sample_rate = sample_rate.ok_or_else(|| {
        DspError::UnsupportedFormat(format!(
            "{format_label} header and decoded packets have no sample rate"
        ))
    })?;
    deinterleave(Raw {
        sample_rate,
        channels,
        interleaved,
        format: format_label,
    })
}

struct Raw {
    sample_rate: u32,
    channels: usize,
    interleaved: Vec<f64>,
    format: &'static str,
}

fn deinterleave(raw: Raw) -> Result<Decoded, DspError> {
    if raw.channels == 0 || raw.sample_rate == 0 {
        return Err(DspError::UnsupportedFormat(
            "audio header is missing channels or rate".into(),
        ));
    }
    if raw.interleaved.len() % raw.channels != 0 {
        return Err(DspError::ChannelMismatch);
    }
    let frames = raw.interleaved.len() / raw.channels;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);
    let mono = raw.channels == 1;
    let truncated = raw.channels > 2;
    for i in 0..frames {
        let base = i * raw.channels;
        let l = raw.interleaved[base];
        let r = if mono { l } else { raw.interleaved[base + 1] };
        left.push(l);
        right.push(r);
    }
    Ok(Decoded {
        sample_rate: raw.sample_rate,
        channels_in: raw.channels,
        left,
        right,
        mono_promoted: mono,
        channels_truncated: truncated,
        format: raw.format.to_string(),
    })
}

fn read_wav(path: &Path) -> Result<Decoded, DspError> {
    let mut reader = hound::WavReader::open(path).map_err(|e| DspError::Io(e.to_string()))?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let sample_rate = spec.sample_rate;
    let mut interleaved = Vec::new();
    match spec.sample_format {
        hound::SampleFormat::Int => {
            let div = 2f64.powi(i32::from(spec.bits_per_sample) - 1);
            for sample in reader.samples::<i32>() {
                let sample = sample.map_err(|e| DspError::Io(e.to_string()))?;
                interleaved.push(sample as f64 / div);
            }
        }
        hound::SampleFormat::Float => {
            for sample in reader.samples::<f32>() {
                let sample = sample.map_err(|e| DspError::Io(e.to_string()))?;
                interleaved.push(f64::from(sample));
            }
        }
    }
    deinterleave(Raw {
        sample_rate,
        channels,
        interleaved,
        format: "wav",
    })
}

fn read_flac(path: &Path) -> Result<Decoded, DspError> {
    let mut reader = claxon::FlacReader::open(path).map_err(|e| DspError::Io(e.to_string()))?;
    let info = reader.streaminfo();
    let channels = info.channels as usize;
    let sample_rate = info.sample_rate;
    let div = 2f64.powi(info.bits_per_sample as i32 - 1);
    let mut interleaved = Vec::new();
    for sample in reader.samples() {
        let sample = sample.map_err(|e| DspError::Io(e.to_string()))?;
        interleaved.push(sample as f64 / div);
    }
    deinterleave(Raw {
        sample_rate,
        channels,
        interleaved,
        format: "flac",
    })
}

fn read_aiff(data: &[u8]) -> Result<Decoded, DspError> {
    if data.len() < 12 {
        return Err(DspError::UnsupportedFormat("truncated AIFF".into()));
    }
    let aifc = &data[8..12] == b"AIFC";
    let mut offset = 12usize;
    let mut channels: i16 = 0;
    let mut frames: u32 = 0;
    let mut bits: i16 = 0;
    let mut rate = 0.0f64;
    let mut compression = *b"NONE";
    let mut ssnd: Option<(usize, usize)> = None;
    while offset + 8 <= data.len() {
        let id = &data[offset..offset + 4];
        let size = u32::from_be_bytes(data[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let start = offset + 8;
        if start + size > data.len() {
            return Err(DspError::UnsupportedFormat(
                "AIFF chunk overruns the file".into(),
            ));
        }
        if id == b"COMM" && size >= 18 {
            channels = i16::from_be_bytes([data[start], data[start + 1]]);
            frames = u32::from_be_bytes(data[start + 2..start + 6].try_into().unwrap());
            bits = i16::from_be_bytes([data[start + 6], data[start + 7]]);
            rate = extended80(&data[start + 8..start + 18]);
            if aifc && size >= 22 {
                compression = data[start + 18..start + 22].try_into().unwrap();
            }
        } else if id == b"SSND" && size >= 8 {
            let data_offset =
                u32::from_be_bytes(data[start..start + 4].try_into().unwrap()) as usize;
            ssnd = Some((start + 8, data_offset));
        }
        offset = start + size + (size % 2);
    }
    if channels <= 0 || frames == 0 || bits <= 0 || rate <= 0.0 {
        return Err(DspError::UnsupportedFormat(
            "AIFF COMM chunk is incomplete".into(),
        ));
    }
    let (audio_at, data_offset) =
        ssnd.ok_or_else(|| DspError::UnsupportedFormat("AIFF file has no SSND chunk".into()))?;
    let sample_rate = rate.round() as u32;
    let channels_us = channels as usize;
    let float = match &compression {
        b"NONE" | b"none" | b"sowt" => false,
        b"fl32" | b"FL32" => true,
        b"fl64" | b"FL64" => true,
        other => {
            return Err(DspError::UnsupportedFormat(format!(
                "AIFF compression {} is not PCM",
                String::from_utf8_lossy(other)
            )));
        }
    };
    let width = if &compression == b"fl32" || &compression == b"FL32" {
        4
    } else if &compression == b"fl64" || &compression == b"FL64" {
        8
    } else {
        ((bits as usize) + 7) / 8
    };
    let little = &compression == b"sowt";
    let need = frames as usize * channels_us * width;
    let start = audio_at + data_offset;
    if start + need > data.len() {
        return Err(DspError::UnsupportedFormat(
            "AIFF SSND is shorter than COMM declares".into(),
        ));
    }
    let bytes = &data[start..start + need];
    let mut interleaved = Vec::with_capacity(frames as usize * channels_us);
    if float && width == 4 {
        for chunk in bytes.chunks_exact(4) {
            interleaved.push(f64::from(f32::from_be_bytes(chunk.try_into().unwrap())));
        }
    } else if float && width == 8 {
        for chunk in bytes.chunks_exact(8) {
            interleaved.push(f64::from_be_bytes(chunk.try_into().unwrap()));
        }
    } else {
        for chunk in bytes.chunks_exact(width) {
            interleaved.push(pcm_int_be(chunk, bits, little));
        }
    }
    deinterleave(Raw {
        sample_rate,
        channels: channels_us,
        interleaved,
        format: "aiff",
    })
}

fn pcm_int_be(chunk: &[u8], bits: i16, little: bool) -> f64 {
    let mut v: i32 = 0;
    if little {
        for (i, byte) in chunk.iter().enumerate().take(4) {
            v |= i32::from(*byte) << (8 * i);
        }
    } else {
        for byte in chunk.iter().take(4) {
            v = (v << 8) | i32::from(*byte);
        }
    }
    let shift = (32 - i32::from(bits)).clamp(0, 31);
    v = (v << shift) >> shift;
    let div = 2f64.powi(i32::from(bits) - 1);
    f64::from(v) / div
}

fn extended80(b: &[u8]) -> f64 {
    if b.len() < 10 {
        return 0.0;
    }
    let sign = b[0] & 0x80 != 0;
    let exp = (u16::from(b[0] & 0x7f) << 8) | u16::from(b[1]);
    let mut mant: u64 = 0;
    for i in 0..8 {
        mant = (mant << 8) | u64::from(b[2 + i]);
    }
    if exp == 0 && mant == 0 {
        return 0.0;
    }
    if exp == 0x7fff {
        return if sign {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    let frac = (mant as f64) / (1u64 << 63) as f64;
    let val = frac * 2f64.powi(i32::from(exp) - 16383);
    if sign {
        -val
    } else {
        val
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    #[test]
    fn wav_roundtrip_sample_and_extended80() {
        // 48000 Hz as an 80-bit extended float: sign 0, exp 16383+15 = 16398?
        // 48000 = 1.46484375 * 2^15, mantissa with explicit 1.
        let path = env::temp_dir().join("refbench-dsp-roundtrip.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        {
            let mut w = hound::WavWriter::create(&path, spec).unwrap();
            w.write_sample(16_384i16).unwrap();
            w.write_sample(-16_384i16).unwrap();
            w.finalize().unwrap();
        }
        let decoded = decode_file(&path).unwrap();
        assert_eq!(decoded.format, "wav");
        assert!(decoded.mono_promoted);
        assert_eq!(decoded.sample_rate, 48_000);
        assert!((decoded.left[0] - 0.5).abs() < 1e-4);
        assert!((decoded.right[0] - 0.5).abs() < 1e-4);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn broadcast_chunks_and_rf64_decode_to_the_same_samples() {
        let dir = env::temp_dir().join(format!("refbench-dsp-wav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let broadcast = dir.join("broadcast.wav");
        let rf64 = dir.join("large.rf64.wav");
        std::fs::write(&broadcast, broadcast_wav_with_bext_junk_ixml()).unwrap();
        std::fs::write(&rf64, rf64_pcm16()).unwrap();

        let broadcast_decoded = decode_file(&broadcast).unwrap();
        assert_eq!(broadcast_decoded.format, "wav");
        assert_eq!(broadcast_decoded.sample_rate, 48_000);
        assert!((broadcast_decoded.left[0] - 0.5).abs() < 1e-4);
        assert!((broadcast_decoded.left[1] + 0.5).abs() < 1e-4);

        assert!(
            hound::WavReader::open(&rf64).is_err(),
            "hound should reject an RF64 header so the symphonia path is the one that succeeds"
        );
        let rf64_decoded = decode_file(&rf64).unwrap();
        assert_eq!(rf64_decoded.format, "wav");
        assert_eq!(rf64_decoded.sample_rate, 48_000);
        assert_eq!(rf64_decoded.left.len(), 2);
        assert!((rf64_decoded.left[0] - 0.5).abs() < 1e-4);
        assert!((rf64_decoded.left[1] + 0.5).abs() < 1e-4);

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn broadcast_wav_with_bext_junk_ixml() -> Vec<u8> {
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&1u16.to_le_bytes());
        fmt.extend_from_slice(&1u16.to_le_bytes());
        fmt.extend_from_slice(&48_000u32.to_le_bytes());
        fmt.extend_from_slice(&(48_000u32 * 2).to_le_bytes());
        fmt.extend_from_slice(&2u16.to_le_bytes());
        fmt.extend_from_slice(&16u16.to_le_bytes());
        let pcm = [16384i16, -16384];
        let mut data = Vec::new();
        for sample in pcm {
            data.extend_from_slice(&sample.to_le_bytes());
        }
        let mut body = b"WAVE".to_vec();
        body.extend(riff_chunk(b"JUNK", b"pad!"));
        body.extend(riff_chunk(b"bext", b"RefBench\0description"));
        body.extend(riff_chunk(b"iXML", b"<BWFXML></BWFXML>"));
        body.extend(riff_chunk(b"fmt ", &fmt));
        body.extend(riff_chunk(b"data", &data));
        let mut file = b"RIFF".to_vec();
        file.extend_from_slice(&(body.len() as u32).to_le_bytes());
        file.extend(body);
        file
    }

    fn rf64_pcm16() -> Vec<u8> {
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&1u16.to_le_bytes());
        fmt.extend_from_slice(&1u16.to_le_bytes());
        fmt.extend_from_slice(&48_000u32.to_le_bytes());
        fmt.extend_from_slice(&(48_000u32 * 2).to_le_bytes());
        fmt.extend_from_slice(&2u16.to_le_bytes());
        fmt.extend_from_slice(&16u16.to_le_bytes());
        let mut pcm = Vec::new();
        for sample in [16384i16, -16384] {
            pcm.extend_from_slice(&sample.to_le_bytes());
        }
        let mut ds64 = Vec::new();
        // Filled after the chunk layout is known. riffSize is the file size minus 8.
        ds64.extend_from_slice(&0u64.to_le_bytes());
        ds64.extend_from_slice(&(pcm.len() as u64).to_le_bytes());
        ds64.extend_from_slice(&2u64.to_le_bytes());
        ds64.extend_from_slice(&0u32.to_le_bytes());
        let mut data_chunk = riff_chunk(b"data", &pcm);
        // DAWs store 0xFFFFFFFF here and the real length in ds64.
        data_chunk[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut body = b"WAVE".to_vec();
        body.extend(riff_chunk(b"ds64", &ds64));
        body.extend(riff_chunk(b"fmt ", &fmt));
        body.extend(data_chunk);
        let riff_size = body.len() as u64;
        body[12..20].copy_from_slice(&riff_size.to_le_bytes());
        let mut file = b"RF64".to_vec();
        file.extend_from_slice(&u32::MAX.to_le_bytes());
        file.extend(body);
        file
    }

    #[test]
    fn m4a_ftyp_aac_and_alac_decode_in_memory() {
        let ffmpeg = std::process::Command::new("ffmpeg")
            .arg("-version")
            .output();
        let Ok(version) = ffmpeg else {
            panic!("ffmpeg is required to build the m4a fixtures");
        };
        assert!(version.status.success(), "ffmpeg -version failed");

        let dir = env::temp_dir().join(format!("refbench-dsp-m4a-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("tone.wav");
        let aac = dir.join("tone-aac.m4a");
        let alac = dir.join("tone-alac.m4a");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        {
            let mut writer = hound::WavWriter::create(&wav, spec).unwrap();
            for i in 0..24_000 {
                let sample = (i as f64 * 2.0 * std::f64::consts::PI * 440.0 / 48_000.0).sin();
                writer.write_sample((sample * 12_000.0) as i16).unwrap();
            }
            writer.finalize().unwrap();
        }
        encode_m4a(&wav, &aac, &["-c:a", "aac", "-b:a", "96k"]);
        encode_m4a(&wav, &alac, &["-c:a", "alac"]);
        let ogg = dir.join("tone.ogg");
        let caf = dir.join("tone.caf");
        encode_m4a(&wav, &ogg, &["-c:a", "libvorbis", "-q:a", "4"]);
        encode_m4a(&wav, &caf, &["-f", "caf", "-c:a", "pcm_s16le"]);
        for (path, magic, format) in [
            (&ogg, &b"OggS"[..], "ogg"),
            (&caf, &b"caff"[..], "caf"),
        ] {
            let bytes = std::fs::read(path).unwrap();
            assert_eq!(&bytes[..4], magic, "{}", path.display());
            let decoded = decode_file(path)
                .unwrap_or_else(|err| panic!("{} failed to decode: {err}", path.display()));
            assert_eq!(decoded.format, format);
            assert!(decoded.sample_rate >= 8_000, "{}", decoded.sample_rate);
            assert!(decoded.left.len() > 1_000);
            assert!(decoded.left.iter().any(|sample| sample.abs() > 1e-4));
            assert!(decoded.left.iter().all(|sample| sample.is_finite()));
        }

        for path in [&aac, &alac] {
            let bytes = std::fs::read(path).unwrap();
            assert_eq!(&bytes[4..8], b"ftyp", "{}", path.display());
            let decoded = decode_file(path)
                .unwrap_or_else(|err| panic!("{} failed to decode: {err}", path.display()));
            assert_eq!(decoded.format, "m4a");
            assert!(decoded.sample_rate >= 8_000, "{}", decoded.sample_rate);
            assert!(decoded.left.len() > 1_000);
            assert!(decoded.left.iter().any(|sample| sample.abs() > 1e-4));
            assert!(decoded.left.iter().all(|sample| sample.is_finite()));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stereo_aac_m4a_keeps_both_channels() {
        let ffmpeg = std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .expect("ffmpeg is required to build the stereo fixtures");
        assert!(ffmpeg.status.success(), "ffmpeg -version failed");

        let dir = env::temp_dir().join(format!("refbench-dsp-stereo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("stereo.wav");
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        {
            let mut writer = hound::WavWriter::create(&wav, spec).unwrap();
            for i in 0..48_000 {
                let t = i as f64 / 48_000.0;
                let left = (2.0 * std::f64::consts::PI * 440.0 * t).sin();
                let right = (2.0 * std::f64::consts::PI * 6_000.0 * t).sin();
                writer.write_sample((left * 8_000.0) as i16).unwrap();
                writer.write_sample((right * 8_000.0) as i16).unwrap();
            }
            writer.finalize().unwrap();
        }
        let m4a = dir.join("stereo.m4a");
        let ogg = dir.join("stereo.ogg");
        let caf = dir.join("stereo.caf");
        encode_m4a(&wav, &m4a, &["-c:a", "aac", "-b:a", "192k"]);
        encode_m4a(&wav, &ogg, &["-c:a", "libvorbis", "-q:a", "5"]);
        encode_m4a(&wav, &caf, &["-f", "caf", "-c:a", "pcm_s16le"]);

        for path in [&m4a, &ogg, &caf] {
            let decoded = decode_file(path)
                .unwrap_or_else(|err| panic!("{} failed to decode: {err}", path.display()));
            assert_eq!(decoded.channels_in, 2, "{}", path.display());
            assert!(!decoded.mono_promoted, "{}", path.display());
            let report = crate::analyze_file(path, crate::Detail::Compact, None)
                .unwrap_or_else(|err| panic!("{} failed to analyze: {err}", path.display()));
            let correlation = report["stereo"]["full_band_phase_correlation"]
                .as_f64()
                .unwrap_or(1.0);
            assert!(
                correlation < 0.5,
                "{} correlation {correlation}",
                path.display()
            );
            let sibilance = &report["stereo"]["sibilance_side_5_7k"];
            for key in [
                "sustained_side_db",
                "side_max_30ms_db",
                "side_minus_mid_db",
            ] {
                let value = sibilance[key].as_f64();
                assert!(
                    value.is_some_and(|level| level.is_finite()),
                    "{} {key} was {value:?}",
                    path.display()
                );
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn encode_m4a(wav: &std::path::Path, dest: &std::path::Path, codec: &[&str]) {
        let output = std::process::Command::new("ffmpeg")
            .args(["-y", "-i"])
            .arg(wav)
            .args(codec)
            .arg(dest)
            .output()
            .expect("ffmpeg");
        assert!(
            output.status.success(),
            "ffmpeg {} failed: {}",
            codec.join(" "),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn riff_chunk(id: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut chunk = Vec::with_capacity(8 + payload.len());
        chunk.extend_from_slice(id);
        chunk.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        chunk.extend_from_slice(payload);
        if payload.len() % 2 == 1 {
            chunk.push(0);
        }
        chunk
    }
}
