//! Audio format conversion for downloaded YouTube tracks.
//!
//! Built-in, zero-external-tool encoders:
//! - **M4A**: original remuxed AAC stream (no re-encoding)
//! - **MP3**: bundled LAME encoder (`mp3lame-encoder`, 128–320 kbps CBR)
//! - **FLAC**: pure-Rust lossless FLAC encoder (`flacenc`)
//! - **WAV**: pure-Rust 16-bit PCM RIFF/WAVE writer
//!
//! Any other custom extension (e.g. `ogg`, `opus`, `aiff`, `aac`, `wma`) is
//! converted automatically via `ffmpeg` when available on `PATH`.

use std::path::Path;
use std::process::Command;

use rodio::Source;
use serde::{Deserialize, Serialize};

/// Preset target formats shown in Settings → YouTube → Downloads.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum DownloadFormat {
    #[default]
    Mp3,
    Flac,
    Wav,
    Custom,
}

impl DownloadFormat {
    pub const ALL: [DownloadFormat; 4] = [
        DownloadFormat::Mp3,
        DownloadFormat::Flac,
        DownloadFormat::Wav,
        DownloadFormat::Custom,
    ];
}

/// MP3 bitrates offered in Settings → YouTube → Downloads (kbit/s).
pub const MP3_BITRATES: [u32; 4] = [128, 192, 256, 320];

/// User preferences for YouTube download conversion.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadPrefs {
    /// When false, downloaded YouTube songs stay as original `.m4a`.
    pub auto_convert: bool,
    pub format: DownloadFormat,
    /// Target MP3 bitrate in kbit/s (`128`, `192`, `256`, `320`).
    pub mp3_bitrate: u32,
    /// User-entered extension when `format == DownloadFormat::Custom` (e.g. `"ogg"`, `"opus"`).
    pub custom_ext: String,
}

impl Default for DownloadPrefs {
    fn default() -> Self {
        Self {
            auto_convert: false,
            format: DownloadFormat::Mp3,
            mp3_bitrate: 320,
            custom_ext: "ogg".into(),
        }
    }
}

impl DownloadPrefs {
    /// Cleans a user-typed file extension into lowercase ASCII alphanumeric characters.
    pub fn clean_ext(raw: &str) -> String {
        raw.trim()
            .trim_start_matches('.')
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(12)
            .collect::<String>()
            .to_ascii_lowercase()
    }

    /// Effective lowercase file extension for saved YouTube downloads.
    pub fn target_ext(&self) -> String {
        if !self.auto_convert {
            return "m4a".into();
        }
        match self.format {
            DownloadFormat::Mp3 => "mp3".into(),
            DownloadFormat::Flac => "flac".into(),
            DownloadFormat::Wav => "wav".into(),
            DownloadFormat::Custom => {
                let c = Self::clean_ext(&self.custom_ext);
                if c.is_empty() { "mp3".into() } else { c }
            }
        }
    }

    /// True when the chosen extension is handled completely built-in without ffmpeg.
    pub fn is_builtin_ext(ext: &str) -> bool {
        matches!(ext, "m4a" | "mp3" | "flac" | "wav")
    }
}

/// Checks whether `ffmpeg` is available on the system `PATH`.
pub fn ffmpeg_available() -> bool {
    let mut cmd = Command::new("ffmpeg");
    cmd.arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.status().is_ok_and(|s| s.success())
}

/// Writes `m4a_bytes` into `dst`, converting into `ext` if needed, and embeds
/// metadata tags (title, artist, album, comment, cover art).
#[allow(clippy::too_many_arguments)]
pub fn save_converted(
    m4a_bytes: &[u8],
    dst: &Path,
    ext: &str,
    mp3_bitrate: u32,
    title: &str,
    artist: &str,
    album: Option<&str>,
    comment: Option<&str>,
    cover_bytes: Option<&[u8]>,
) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Couldn't create destination folder: {e}"))?;
    }

    match ext {
        "m4a" => {
            std::fs::write(dst, m4a_bytes).map_err(|e| format!("Couldn't save file: {e}"))?;
        }
        "mp3" => {
            let (samples, channels, sample_rate) = decode_m4a_pcm(m4a_bytes)?;
            let mp3 = encode_mp3(&samples, channels, sample_rate, mp3_bitrate)?;
            std::fs::write(dst, &mp3).map_err(|e| format!("Couldn't save MP3 file: {e}"))?;
        }
        "flac" => {
            let (samples, channels, sample_rate) = decode_m4a_pcm(m4a_bytes)?;
            let flac = encode_flac(&samples, channels, sample_rate)?;
            std::fs::write(dst, &flac).map_err(|e| format!("Couldn't save FLAC file: {e}"))?;
        }
        "wav" => {
            let (samples, channels, sample_rate) = decode_m4a_pcm(m4a_bytes)?;
            let wav = encode_wav(&samples, channels, sample_rate);
            std::fs::write(dst, &wav).map_err(|e| format!("Couldn't save WAV file: {e}"))?;
        }
        other => {
            convert_with_ffmpeg(m4a_bytes, dst, other, title, artist, album, comment)?;
        }
    }

    // Best-effort full metadata + front cover art via lofty (works on M4A, MP3,
    // FLAC, WAV, OGG, OPUS, AIFF, etc.; silently ignored for exotic containers).
    let _ = crate::meta::write_tags(dst, title, artist, album, comment, cover_bytes);
    Ok(())
}

/// Decodes remuxed M4A bytes into interleaved 16-bit PCM samples.
fn decode_m4a_pcm(m4a_bytes: &[u8]) -> Result<(Vec<i16>, u16, u32), String> {
    let dec = crate::m4a::M4aDecoder::new(m4a_bytes.to_vec())?;
    let channels = dec.channels();
    let sample_rate = dec.sample_rate();
    let samples: Vec<i16> = dec.collect();
    if samples.is_empty() {
        return Err("Decoded audio stream was empty".into());
    }
    Ok((samples, channels, sample_rate))
}

/// Encodes interleaved 16-bit PCM samples to CBR MP3 using bundled LAME.
pub fn encode_mp3(samples: &[i16], channels: u16, sample_rate: u32, bitrate_kbps: u32) -> Result<Vec<u8>, String> {
    use mp3lame_encoder::{Bitrate, Builder, DualPcm, FlushNoGap, MonoPcm, Quality, VbrMode};

    let ch = channels.clamp(1, 2) as u8;
    let brate = match bitrate_kbps {
        0..=144 => Bitrate::Kbps128,
        145..=224 => Bitrate::Kbps192,
        225..=288 => Bitrate::Kbps256,
        _ => Bitrate::Kbps320,
    };

    let mut enc = Builder::new()
        .ok_or("Couldn't initialize MP3 encoder")?
        .with_num_channels(ch)
        .map_err(|e| format!("MP3 channels error: {e:?}"))?
        .with_sample_rate(sample_rate)
        .map_err(|e| format!("MP3 sample rate error: {e:?}"))?
        .with_brate(brate)
        .map_err(|e| format!("MP3 bitrate error: {e:?}"))?
        .with_vbr_mode(VbrMode::Off)
        .map_err(|e| format!("MP3 CBR mode error: {e:?}"))?
        .with_quality(Quality::Best)
        .map_err(|e| format!("MP3 quality error: {e:?}"))?
        .build()
        .map_err(|e| format!("Couldn't start MP3 encoder: {e:?}"))?;

    let mut out = Vec::new();
    const CHUNK_FRAMES: usize = 16_384;

    if ch == 1 {
        for chunk in samples.chunks(CHUNK_FRAMES) {
            out.reserve(mp3lame_encoder::max_required_buffer_size(chunk.len()));
            let n = enc
                .encode(MonoPcm(chunk), out.spare_capacity_mut())
                .map_err(|e| format!("MP3 encode failed: {e:?}"))?;
            // SAFETY: `enc.encode` wrote `n` initialized bytes into the spare capacity.
            unsafe {
                out.set_len(out.len() + n);
            }
        }
    } else {
        let mut left = Vec::with_capacity(CHUNK_FRAMES);
        let mut right = Vec::with_capacity(CHUNK_FRAMES);
        for chunk in samples.chunks(CHUNK_FRAMES * 2) {
            left.clear();
            right.clear();
            for pair in chunk.chunks_exact(2) {
                left.push(pair[0]);
                right.push(pair[1]);
            }
            if left.is_empty() {
                continue;
            }
            out.reserve(mp3lame_encoder::max_required_buffer_size(left.len()));
            let n = enc
                .encode(DualPcm { left: &left, right: &right }, out.spare_capacity_mut())
                .map_err(|e| format!("MP3 encode failed: {e:?}"))?;
            // SAFETY: `enc.encode` wrote `n` initialized bytes into the spare capacity.
            unsafe {
                out.set_len(out.len() + n);
            }
        }
    }

    out.reserve(7200);
    let flushed = enc
        .flush::<FlushNoGap>(out.spare_capacity_mut())
        .map_err(|e| format!("MP3 flush failed: {e:?}"))?;
    // SAFETY: `enc.flush` wrote `flushed` initialized bytes into the spare capacity.
    unsafe {
        out.set_len(out.len() + flushed);
    }

    if out.is_empty() {
        return Err("MP3 encoder produced no data".into());
    }
    Ok(out)
}

/// Encodes interleaved 16-bit PCM samples to lossless FLAC in pure Rust.
pub fn encode_flac(samples: &[i16], channels: u16, sample_rate: u32) -> Result<Vec<u8>, String> {
    use flacenc::bitsink::ByteSink;
    use flacenc::component::BitRepr;
    use flacenc::error::Verify;

    let ch = (channels as usize).clamp(1, 2);
    let i32_samples: Vec<i32> = samples.iter().map(|&s| s as i32).collect();
    let cfg = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, e)| format!("FLAC config error: {e:?}"))?;
    let source = flacenc::source::MemSource::from_samples(&i32_samples, ch, 16, sample_rate as usize);
    let mut stream = flacenc::encode_with_fixed_block_size(&cfg, source, cfg.block_size)
        .map_err(|e| format!("FLAC encode failed: {e:?}"))?;
    // RFC 9639: fixed-blocksize FLAC streams must report min_block_size == max_block_size
    // in STREAMINFO (even when the trailing final frame is shorter); symphonia enforces this.
    let _ = stream.stream_info_mut().set_block_sizes(cfg.block_size, cfg.block_size);
    let mut sink = ByteSink::new();
    stream
        .write(&mut sink)
        .map_err(|e| format!("FLAC write failed: {e:?}"))?;
    Ok(sink.into_inner())
}

/// Encodes interleaved 16-bit PCM samples to a standard RIFF/WAVE file.
pub fn encode_wav(samples: &[i16], channels: u16, sample_rate: u32) -> Vec<u8> {
    let ch = channels.max(1);
    let data_bytes = (samples.len() as u64 * 2).min(u32::MAX as u64 - 36) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let byte_rate = sample_rate.saturating_mul(ch as u32).saturating_mul(2);
    let block_align = ch.saturating_mul(2);

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // AudioFormat = PCM
    out.extend_from_slice(&ch.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes()); // BitsPerSample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples.iter().take((data_bytes / 2) as usize) {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Converts via `ffmpeg` on `PATH` for custom extensions beyond M4A/MP3/FLAC/WAV.
fn convert_with_ffmpeg(
    m4a_bytes: &[u8],
    dst: &Path,
    ext: &str,
    title: &str,
    artist: &str,
    album: Option<&str>,
    comment: Option<&str>,
) -> Result<(), String> {
    let tmp = dst.with_extension("starlite_src.m4a");
    std::fs::write(&tmp, m4a_bytes).map_err(|e| format!("Couldn't write temporary source file: {e}"))?;

    let mut cmd = Command::new("ffmpeg");
    cmd.arg("-y")
        .arg("-v")
        .arg("error")
        .arg("-i")
        .arg(&tmp)
        .arg("-vn");
    if !title.trim().is_empty() {
        cmd.arg("-metadata").arg(format!("title={}", title.trim()));
    }
    if !artist.trim().is_empty() {
        cmd.arg("-metadata").arg(format!("artist={}", artist.trim()));
        cmd.arg("-metadata").arg(format!("album_artist={}", artist.trim()));
    }
    if let Some(al) = album.map(str::trim).filter(|a| !a.is_empty()) {
        cmd.arg("-metadata").arg(format!("album={al}"));
    }
    if let Some(c) = comment.map(str::trim).filter(|c| !c.is_empty()) {
        cmd.arg("-metadata").arg(format!("comment={c}"));
    }
    cmd.arg(dst);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = cmd.output();
    let _ = std::fs::remove_file(&tmp);

    match output {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if err.is_empty() {
                Err(format!("ffmpeg failed to convert to .{ext}"))
            } else {
                Err(format!("ffmpeg conversion to .{ext} failed: {err}"))
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(format!(
            "Converting to .{ext} needs ffmpeg on your PATH (or choose MP3, FLAC, WAV or M4A)"
        )),
        Err(e) => Err(format!("Couldn't run ffmpeg: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_sine(secs: f32, rate: u32) -> Vec<i16> {
        let frames = (secs * rate as f32) as usize;
        let mut out = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / rate as f32;
            let v = ((t * 440.0 * std::f32::consts::TAU).sin() * 16000.0) as i16;
            out.push(v);
            out.push(v);
        }
        out
    }

    fn tiny_png() -> Vec<u8> {
        // Minimal valid 1x1 red PNG for cover art round-trip verification.
        let mut buf = Vec::new();
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([220, 40, 80, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
            .unwrap();
        buf
    }

    #[test]
    fn encodes_and_tags_mp3_flac_wav() {
        let pcm = test_sine(0.3, 44_100);
        let cover = tiny_png();
        let dir = std::env::temp_dir().join("starlite_convert_test");
        let _ = std::fs::create_dir_all(&dir);

        // MP3
        let mp3_bytes = encode_mp3(&pcm, 2, 44_100, 320).expect("mp3 encode");
        assert!(mp3_bytes.len() > 500);
        let mp3_path = dir.join("test.mp3");
        std::fs::write(&mp3_path, &mp3_bytes).unwrap();
        crate::meta::write_tags(&mp3_path, "Starlight", "Test Artist", Some("Test Album"), None, Some(&cover))
            .expect("mp3 tags");
        let m = crate::meta::read(&mp3_path);
        assert_eq!(m.title.as_deref(), Some("Starlight"));
        assert_eq!(m.artist.as_deref(), Some("Test Artist"));
        assert_eq!(m.album.as_deref(), Some("Test Album"));
        assert!(m.cover.is_some());
        let dec = rodio::Decoder::new(std::io::Cursor::new(std::fs::read(&mp3_path).unwrap())).expect("mp3 decode");
        assert_eq!(dec.channels(), 2);
        assert_eq!(dec.sample_rate(), 44_100);

        // FLAC
        let flac_bytes = encode_flac(&pcm, 2, 44_100).expect("flac encode");
        assert!(flac_bytes.starts_with(b"fLaC"));
        let raw_dec = rodio::Decoder::new(std::io::Cursor::new(flac_bytes.clone())).expect("raw flac decode");
        assert_eq!(raw_dec.channels(), 2);
        let flac_path = dir.join("test.flac");
        std::fs::write(&flac_path, &flac_bytes).unwrap();
        crate::meta::write_tags(&flac_path, "Starlight", "Test Artist", Some("Test Album"), None, Some(&cover))
            .expect("flac tags");
        let m = crate::meta::read(&flac_path);
        assert_eq!(m.title.as_deref(), Some("Starlight"));
        assert_eq!(m.artist.as_deref(), Some("Test Artist"));
        assert_eq!(m.album.as_deref(), Some("Test Album"));
        assert!(m.cover.is_some());
        let dec = rodio::Decoder::new(std::io::Cursor::new(std::fs::read(&flac_path).unwrap())).expect("tagged flac decode");
        assert_eq!(dec.channels(), 2);
        assert_eq!(dec.sample_rate(), 44_100);

        // WAV
        let wav_bytes = encode_wav(&pcm, 2, 44_100);
        assert!(wav_bytes.starts_with(b"RIFF"));
        let wav_path = dir.join("test.wav");
        std::fs::write(&wav_path, &wav_bytes).unwrap();
        crate::meta::write_tags(&wav_path, "Starlight", "Test Artist", Some("Test Album"), None, Some(&cover))
            .expect("wav tags");
        let m = crate::meta::read(&wav_path);
        assert_eq!(m.title.as_deref(), Some("Starlight"));
        assert_eq!(m.artist.as_deref(), Some("Test Artist"));
        let dec = rodio::Decoder::new(std::io::Cursor::new(std::fs::read(&wav_path).unwrap())).expect("wav decode");
        assert_eq!(dec.channels(), 2);
        assert_eq!(dec.sample_rate(), 44_100);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clean_ext_sanitizes_input() {
        assert_eq!(DownloadPrefs::clean_ext(".MP3 "), "mp3");
        assert_eq!(DownloadPrefs::clean_ext("..oGg!!"), "ogg");
        let mut p = DownloadPrefs::default();
        assert_eq!(p.target_ext(), "m4a");
        p.auto_convert = true;
        assert_eq!(p.target_ext(), "mp3");
        p.format = DownloadFormat::Custom;
        p.custom_ext = ".OPUS".into();
        assert_eq!(p.target_ext(), "opus");
    }
}
