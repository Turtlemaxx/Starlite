//! Pure-Rust DASH fragmented MP4 (`fMP4` / `moof`+`mdat`) to standard fast-start
//! `M4A` (`moov`+`mdat`) remuxer.
//!
//! YouTube's adaptive AAC streams (`itag 140` / `139`) arrive as fragmented DASH
//! MP4s. Remuxing the exact AAC frames into a standard non-fragmented M4A container
//! (without re-encoding) takes <5 ms and guarantees:
//! * instant playback & seeking in `rodio` / `symphonia`
//! * full MP4/iTunes metadata + embedded cover art writing via `lofty`
//! * universal compatibility with Navidrome, Jellyfin, and desktop/mobile players

const SAMPLES_PER_CHUNK: usize = 32;

fn u32_be(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

fn i32_be(b: &[u8], o: usize) -> Option<i32> {
    Some(i32::from_be_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

fn u64_be(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(o..o + 8)?.try_into().ok()?))
}

struct BoxRef {
    typ: [u8; 4],
    start: usize,
    payload: usize,
    end: usize,
}

fn iter_boxes(data: &[u8], start: usize, end: usize) -> Vec<BoxRef> {
    let mut out = Vec::new();
    let mut pos = start;
    while pos + 8 <= end {
        let Some(sz32) = u32_be(data, pos) else { break };
        let typ: [u8; 4] = [data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]];
        let (box_end, payload) = match sz32 {
            0 => (end, pos + 8),
            1 => {
                let Some(sz64) = u64_be(data, pos + 8) else { break };
                let Some(e) = pos.checked_add(sz64 as usize) else { break };
                (e.min(end), pos + 16)
            }
            n if (n as usize) >= 8 => {
                let Some(e) = pos.checked_add(n as usize) else { break };
                (e.min(end), pos + 8)
            }
            _ => break,
        };
        if box_end <= pos || payload > box_end {
            break;
        }
        out.push(BoxRef { typ, start: pos, payload, end: box_end });
        pos = box_end;
    }
    out
}

fn find_box_recursive(data: &[u8], start: usize, end: usize, want: &[u8; 4]) -> Option<BoxRef> {
    for b in iter_boxes(data, start, end) {
        if &b.typ == want {
            return Some(b);
        }
        if matches!(&b.typ, b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"mvex" | b"moof" | b"traf") {
            if let Some(found) = find_box_recursive(data, b.payload, b.end, want) {
                return Some(found);
            }
        }
    }
    None
}

fn write_box(typ: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let len = (8 + payload.len()) as u32;
    let mut out = Vec::with_capacity(len as usize);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(typ);
    out.extend_from_slice(payload);
    out
}

fn write_full_box(typ: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let len = (12 + body.len()) as u32;
    let mut out = Vec::with_capacity(len as usize);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(typ);
    let vf = ((version as u32) << 24) | (flags & 0x00ff_ffff);
    out.extend_from_slice(&vf.to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// If `data` is a fragmented MP4 (`moof`+`mdat`), remuxes it losslessly into a
/// standard fast-start `M4A` (`moov`+`mdat`). Otherwise returns `None`.
pub fn remux_if_fragmented(data: &[u8]) -> Option<Vec<u8>> {
    let top = iter_boxes(data, 0, data.len());
    if !top.iter().any(|b| &b.typ == b"moof") {
        return None;
    }
    let moov = top.iter().find(|b| &b.typ == b"moov")?;

    // 1. Read timescale from mdhd, codec config box `stsd` verbatim, and defaults from `trex`.
    let mdhd = find_box_recursive(data, moov.payload, moov.end, b"mdhd")?;
    let mdhd_ver = *data.get(mdhd.payload)?;
    let timescale = if mdhd_ver == 1 {
        u32_be(data, mdhd.payload + 20)?
    } else {
        u32_be(data, mdhd.payload + 12)?
    };
    if timescale == 0 {
        return None;
    }

    let stsd_box = find_box_recursive(data, moov.payload, moov.end, b"stsd")?;
    let stsd_raw = &data[stsd_box.start..stsd_box.end];

    let (trex_dur, trex_size) = find_box_recursive(data, moov.payload, moov.end, b"trex")
        .and_then(|t| Some((u32_be(data, t.payload + 12)?, u32_be(data, t.payload + 16)?)))
        .unwrap_or((1024, 0));

    // 2. Collect every sample's size, duration, and raw AAC payload across all moof/mdat pairs.
    let mut sample_sizes: Vec<u32> = Vec::new();
    let mut sample_durations: Vec<u32> = Vec::new();
    let mut mdat_bytes: Vec<u8> = Vec::with_capacity(data.len());

    let mut i = 0;
    while i < top.len() {
        if &top[i].typ != b"moof" {
            i += 1;
            continue;
        }
        let moof = &top[i];
        let next_mdat = top.get(i + 1).filter(|b| &b.typ == b"mdat");

        if let Some(traf) = find_box_recursive(data, moof.payload, moof.end, b"traf") {
            let mut tfhd_dur = trex_dur;
            let mut tfhd_size = trex_size;
            let mut base_offset = moof.start;

            if let Some(tfhd) = find_box_recursive(data, traf.payload, traf.end, b"tfhd") {
                if let Some(vf) = u32_be(data, tfhd.payload) {
                    let flags = vf & 0x00ff_ffff;
                    let mut p = tfhd.payload + 8; // vf (4) + track_id (4)
                    if flags & 0x000001 != 0 {
                        if let Some(bo) = u64_be(data, p) {
                            base_offset = bo as usize;
                        }
                        p += 8;
                    }
                    if flags & 0x000002 != 0 {
                        p += 4; // sample_description_index
                    }
                    if flags & 0x000008 != 0 {
                        if let Some(d) = u32_be(data, p) {
                            tfhd_dur = d;
                        }
                        p += 4;
                    }
                    if flags & 0x000010 != 0 {
                        if let Some(s) = u32_be(data, p) {
                            tfhd_size = s;
                        }
                    }
                }
            }

            // There can be one or more `trun` boxes in a `traf`.
            for tb in iter_boxes(data, traf.payload, traf.end) {
                if &tb.typ != b"trun" {
                    continue;
                }
                let Some(vf) = u32_be(data, tb.payload) else { continue };
                let flags = vf & 0x00ff_ffff;
                let Some(count) = u32_be(data, tb.payload + 4) else { continue };
                let mut p = tb.payload + 8;
                let data_offset = if flags & 0x000001 != 0 {
                    let d = i32_be(data, p);
                    p += 4;
                    d
                } else {
                    None
                };
                if flags & 0x000004 != 0 {
                    p += 4; // first_sample_flags
                }

                let mut run_bytes = 0usize;
                for _ in 0..count {
                    let dur = if flags & 0x000100 != 0 {
                        let d = u32_be(data, p).unwrap_or(tfhd_dur);
                        p += 4;
                        d
                    } else {
                        tfhd_dur
                    };
                    let sz = if flags & 0x000200 != 0 {
                        let s = u32_be(data, p).unwrap_or(tfhd_size);
                        p += 4;
                        s
                    } else {
                        tfhd_size
                    };
                    if flags & 0x000400 != 0 {
                        p += 4; // sample_flags
                    }
                    if flags & 0x000800 != 0 {
                        p += 4; // sample_composition_time_offset
                    }
                    sample_durations.push(dur.max(1));
                    sample_sizes.push(sz);
                    run_bytes += sz as usize;
                }

                let src_start = match data_offset {
                    Some(off) => (base_offset as isize + off as isize).max(0) as usize,
                    None => next_mdat.map(|m| m.payload).unwrap_or(0),
                };
                if let Some(slice) = data.get(src_start..src_start + run_bytes) {
                    mdat_bytes.extend_from_slice(slice);
                } else {
                    return None;
                }
            }
        }
        i += 1;
    }

    if sample_sizes.is_empty() || mdat_bytes.is_empty() {
        return None;
    }

    let total_duration: u64 = sample_durations.iter().map(|&d| d as u64).sum();
    let total_duration_u32 = total_duration.min(u32::MAX as u64) as u32;

    // 3. Build standard fast-start M4A boxes.
    let ftyp = write_box(b"ftyp", b"M4A \x00\x00\x00\x00M4A mp42isom");

    // stts: run-length encode sample durations.
    let mut stts_entries: Vec<(u32, u32)> = Vec::new();
    for &d in &sample_durations {
        if let Some(last) = stts_entries.last_mut().filter(|e| e.1 == d) {
            last.0 += 1;
        } else {
            stts_entries.push((1, d));
        }
    }
    let mut stts_body = Vec::with_capacity(4 + stts_entries.len() * 8);
    stts_body.extend_from_slice(&(stts_entries.len() as u32).to_be_bytes());
    for (c, d) in stts_entries {
        stts_body.extend_from_slice(&c.to_be_bytes());
        stts_body.extend_from_slice(&d.to_be_bytes());
    }
    let stts = write_full_box(b"stts", 0, 0, &stts_body);

    // stsc + relative chunk offsets (grouped in chunks of SAMPLES_PER_CHUNK).
    let n_samples = sample_sizes.len();
    let full_chunks = n_samples / SAMPLES_PER_CHUNK;
    let rem = n_samples % SAMPLES_PER_CHUNK;
    let mut stsc_entries: Vec<(u32, u32, u32)> = Vec::new();
    if full_chunks > 0 {
        stsc_entries.push((1, SAMPLES_PER_CHUNK as u32, 1));
    }
    if rem > 0 {
        stsc_entries.push(((full_chunks + 1) as u32, rem as u32, 1));
    }
    let mut stsc_body = Vec::with_capacity(4 + stsc_entries.len() * 12);
    stsc_body.extend_from_slice(&(stsc_entries.len() as u32).to_be_bytes());
    for (fc, spc, sdi) in stsc_entries {
        stsc_body.extend_from_slice(&fc.to_be_bytes());
        stsc_body.extend_from_slice(&spc.to_be_bytes());
        stsc_body.extend_from_slice(&sdi.to_be_bytes());
    }
    let stsc = write_full_box(b"stsc", 0, 0, &stsc_body);

    // stsz: exact size per sample.
    let mut stsz_body = Vec::with_capacity(8 + n_samples * 4);
    stsz_body.extend_from_slice(&0u32.to_be_bytes()); // variable sample size
    stsz_body.extend_from_slice(&(n_samples as u32).to_be_bytes());
    for &s in &sample_sizes {
        stsz_body.extend_from_slice(&s.to_be_bytes());
    }
    let stsz = write_full_box(b"stsz", 0, 0, &stsz_body);

    // Compute relative offsets of each chunk within mdat payload.
    let mut rel_offsets: Vec<u32> = Vec::with_capacity(full_chunks + usize::from(rem > 0));
    let mut cur = 0u32;
    for chunk in sample_sizes.chunks(SAMPLES_PER_CHUNK) {
        rel_offsets.push(cur);
        for &s in chunk {
            cur = cur.saturating_add(s);
        }
    }

    let build_moov = |mdat_data_offset: u32| -> Vec<u8> {
        let mut stco_body = Vec::with_capacity(4 + rel_offsets.len() * 4);
        stco_body.extend_from_slice(&(rel_offsets.len() as u32).to_be_bytes());
        for &rel in &rel_offsets {
            stco_body.extend_from_slice(&(mdat_data_offset + rel).to_be_bytes());
        }
        let stco = write_full_box(b"stco", 0, 0, &stco_body);

        let mut stbl_p = Vec::with_capacity(stsd_raw.len() + stts.len() + stsc.len() + stsz.len() + stco.len());
        stbl_p.extend_from_slice(stsd_raw);
        stbl_p.extend_from_slice(&stts);
        stbl_p.extend_from_slice(&stsc);
        stbl_p.extend_from_slice(&stsz);
        stbl_p.extend_from_slice(&stco);
        let stbl = write_box(b"stbl", &stbl_p);

        let url_box = write_full_box(b"url ", 0, 1, &[]);
        let mut dref_body = Vec::with_capacity(4 + url_box.len());
        dref_body.extend_from_slice(&1u32.to_be_bytes());
        dref_body.extend_from_slice(&url_box);
        let dref = write_full_box(b"dref", 0, 0, &dref_body);
        let dinf = write_box(b"dinf", &dref);
        let smhd = write_full_box(b"smhd", 0, 0, &[0u8; 4]);

        let mut minf_p = Vec::with_capacity(smhd.len() + dinf.len() + stbl.len());
        minf_p.extend_from_slice(&smhd);
        minf_p.extend_from_slice(&dinf);
        minf_p.extend_from_slice(&stbl);
        let minf = write_box(b"minf", &minf_p);

        // hdlr: sound track.
        let mut hdlr_body = Vec::with_capacity(32);
        hdlr_body.extend_from_slice(&0u32.to_be_bytes()); // pre_defined
        hdlr_body.extend_from_slice(b"soun");
        hdlr_body.extend_from_slice(&[0u8; 12]); // reserved
        hdlr_body.extend_from_slice(b"SoundHandler\0");
        let hdlr = write_full_box(b"hdlr", 0, 0, &hdlr_body);

        // mdhd (v0).
        let mut mdhd_body = Vec::with_capacity(20);
        mdhd_body.extend_from_slice(&0u32.to_be_bytes()); // creation_time
        mdhd_body.extend_from_slice(&0u32.to_be_bytes()); // modification_time
        mdhd_body.extend_from_slice(&timescale.to_be_bytes());
        mdhd_body.extend_from_slice(&total_duration_u32.to_be_bytes());
        mdhd_body.extend_from_slice(&0x55c4u16.to_be_bytes()); // language: und
        mdhd_body.extend_from_slice(&0u16.to_be_bytes());
        let mdhd = write_full_box(b"mdhd", 0, 0, &mdhd_body);

        let mut mdia_p = Vec::with_capacity(mdhd.len() + hdlr.len() + minf.len());
        mdia_p.extend_from_slice(&mdhd);
        mdia_p.extend_from_slice(&hdlr);
        mdia_p.extend_from_slice(&minf);
        let mdia = write_box(b"mdia", &mdia_p);

        // tkhd (v0, flags=3: enabled | in_movie).
        let mut tkhd_body = vec![0u8; 80];
        tkhd_body[8..12].copy_from_slice(&1u32.to_be_bytes()); // track_id = 1
        tkhd_body[16..20].copy_from_slice(&total_duration_u32.to_be_bytes());
        tkhd_body[32..34].copy_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
        // Identity matrix
        tkhd_body[36..40].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        tkhd_body[52..56].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        tkhd_body[68..72].copy_from_slice(&0x4000_0000u32.to_be_bytes());
        let tkhd = write_full_box(b"tkhd", 0, 3, &tkhd_body);

        let mut trak_p = Vec::with_capacity(tkhd.len() + mdia.len());
        trak_p.extend_from_slice(&tkhd);
        trak_p.extend_from_slice(&mdia);
        let trak = write_box(b"trak", &trak_p);

        // mvhd (v0).
        let mut mvhd_body = vec![0u8; 96];
        mvhd_body[8..12].copy_from_slice(&timescale.to_be_bytes());
        mvhd_body[12..16].copy_from_slice(&total_duration_u32.to_be_bytes());
        mvhd_body[16..20].copy_from_slice(&0x0001_0000u32.to_be_bytes()); // rate 1.0
        mvhd_body[20..22].copy_from_slice(&0x0100u16.to_be_bytes()); // volume 1.0
        mvhd_body[32..36].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        mvhd_body[48..52].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        mvhd_body[64..68].copy_from_slice(&0x4000_0000u32.to_be_bytes());
        mvhd_body[92..96].copy_from_slice(&2u32.to_be_bytes()); // next_track_id = 2
        let mvhd = write_full_box(b"mvhd", 0, 0, &mvhd_body);

        let mut moov_p = Vec::with_capacity(mvhd.len() + trak.len());
        moov_p.extend_from_slice(&mvhd);
        moov_p.extend_from_slice(&trak);
        write_box(b"moov", &moov_p)
    };

    // First pass measures exact moov size; second pass patches exact stco offsets.
    let moov_len = build_moov(0).len();
    let mdat_data_offset = (ftyp.len() + moov_len + 8) as u32;
    let moov = build_moov(mdat_data_offset);

    let mut out = Vec::with_capacity(ftyp.len() + moov.len() + 8 + mdat_bytes.len());
    out.extend_from_slice(&ftyp);
    out.extend_from_slice(&moov);
    out.extend_from_slice(&((8 + mdat_bytes.len()) as u32).to_be_bytes());
    out.extend_from_slice(b"mdat");
    out.extend_from_slice(&mdat_bytes);
    Some(out)
}

/// True when `bytes` starts with an ISO BMFF / MP4 / M4A `ftyp` header.
pub fn is_mp4(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[4..8] == b"ftyp"
}

/// Symphonia-backed M4A/MP4 `rodio::Source` that passes `Cursor<Vec<u8>>`
/// directly as a `MediaSource` (with real `byte_len()`), avoiding `rodio 0.20`'s
/// `ReadSeekSource::byte_len() -> None` panic on ISO MP4 files.
pub struct M4aDecoder {
    format: Box<dyn symphonia::core::formats::FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::Decoder>,
    track_id: u32,
    sample_rate: u32,
    channels: u16,
    total_duration: Option<std::time::Duration>,
    buf: Vec<i16>,
    pos: usize,
}

impl M4aDecoder {
    pub fn new(bytes: Vec<u8>) -> Result<Self, String> {
        use std::io::Cursor;
        use symphonia::core::audio::SampleBuffer;
        use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
        use symphonia::core::formats::FormatOptions;
        use symphonia::core::io::MediaSourceStream;
        use symphonia::core::meta::MetadataOptions;
        use symphonia::core::probe::Hint;

        let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
        let mut hint = Hint::new();
        hint.with_extension("m4a");
        let probed = symphonia::default::get_probe()
            .format(&hint, mss, &FormatOptions { enable_gapless: true, ..Default::default() }, &MetadataOptions::default())
            .map_err(|e| format!("Can't probe M4A: {e}"))?;

        let format = probed.format;
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| "No audio stream in M4A".to_string())?;
        let track_id = track.id;
        let sample_rate = track.codec_params.sample_rate.unwrap_or(44_100);
        let channels = track.codec_params.channels.map(|c| c.count() as u16).unwrap_or(2);
        let total_duration = track.codec_params.time_base.zip(track.codec_params.n_frames).map(|(tb, n)| {
            let t = tb.calc_time(n);
            std::time::Duration::from_secs(t.seconds) + std::time::Duration::from_secs_f64(t.frac)
        });
        let decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(|e| format!("Can't initialize AAC decoder: {e}"))?;

        let mut s = M4aDecoder {
            format,
            decoder,
            track_id,
            sample_rate,
            channels,
            total_duration,
            buf: Vec::new(),
            pos: 0,
        };
        // Prime first packet so sample_rate and channels match the decoded spec.
        s.fill_buf();
        if s.buf.is_empty() {
            return Err("M4A contained no decodable audio frames".into());
        }
        // Keep a SampleBuffer import live.
        let _ = std::mem::size_of::<SampleBuffer<i16>>();
        Ok(s)
    }

    fn fill_buf(&mut self) -> bool {
        use symphonia::core::audio::SampleBuffer;
        use symphonia::core::errors::Error;

        self.buf.clear();
        self.pos = 0;
        let mut errors = 0;
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(_) => return false,
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let spec = *decoded.spec();
                    self.sample_rate = spec.rate;
                    self.channels = spec.channels.count() as u16;
                    let mut sb = SampleBuffer::<i16>::new(decoded.capacity() as u64, spec);
                    sb.copy_interleaved_ref(decoded);
                    self.buf.extend_from_slice(sb.samples());
                    if !self.buf.is_empty() {
                        return true;
                    }
                }
                Err(Error::DecodeError(_)) => {
                    errors += 1;
                    if errors > 5 {
                        return false;
                    }
                }
                Err(_) => return false,
            }
        }
    }
}

impl Iterator for M4aDecoder {
    type Item = i16;

    #[inline]
    fn next(&mut self) -> Option<i16> {
        if self.pos >= self.buf.len() && !self.fill_buf() {
            return None;
        }
        let s = self.buf[self.pos];
        self.pos += 1;
        Some(s)
    }
}

impl rodio::Source for M4aDecoder {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<std::time::Duration> {
        self.total_duration
    }

    fn try_seek(&mut self, pos: std::time::Duration) -> Result<(), rodio::source::SeekError> {
        use symphonia::core::formats::{SeekMode, SeekTo};
        use symphonia::core::units::Time;

        let target = Time::new(pos.as_secs(), pos.subsec_nanos() as f64 / 1e9);
        match self.format.seek(SeekMode::Accurate, SeekTo::Time { time: target, track_id: Some(self.track_id) }) {
            Ok(_) => {
                self.decoder.reset();
                self.buf.clear();
                self.pos = 0;
                Ok(())
            }
            Err(_) => Err(rodio::source::SeekError::NotSupported { underlying_source: "M4aDecoder" }),
        }
    }
}
