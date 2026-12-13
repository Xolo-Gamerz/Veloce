//! Indexed AAC/fMP4 playback using the existing Symphonia demuxer.
//! Probe incrementally, then enable cached random access without a fake length.
use super::seek_cache::DiskReplay;
use crate::queue::MediaInput;
use std::io;
use std::sync::atomic::Ordering;
use std::time::Duration;
use symphonia::core::{
    audio::{SampleBuffer, SignalSpec},
    codecs::{Decoder, DecoderOptions},
    errors::Error,
    formats::{FormatOptions, FormatReader, SeekMode, SeekTo},
    io::{MediaSourceStream, MediaSourceStreamOptions},
    meta::MetadataOptions,
    probe::Hint,
    units::{Time, TimeBase},
};

pub(super) struct IndexedAudio {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track: u32,
    time_base: TimeBase,
    buffer: SampleBuffer<f32>,
    spec: SignalSpec,
    offset: usize,
    duration: Option<Duration>,
    failure: Option<String>,
}

impl IndexedAudio {
    pub(super) fn new(input: Box<dyn MediaInput>) -> crate::Result<Self> {
        let replay = DiskReplay::new(input)?;
        let ready = replay.index_switch();
        let stream = MediaSourceStream::new(
            Box::new(replay),
            MediaSourceStreamOptions::default(),
        );
        let mut hint = Hint::new();
        hint.with_extension("m4a");
        let format = symphonia::default::get_probe()
            .format(
                &hint,
                stream,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )?
            .format;
        let track = format.default_track().ok_or("missing audio track")?;
        let id = track.id;
        let params = &track.codec_params;
        let time_base = params.time_base.ok_or("missing audio time base")?;
        let duration = params.n_frames.filter(|n| *n > 0).map(|n| {
            let t = time_base.calc_time(n);
            Duration::from_secs_f64(t.seconds as f64 + t.frac)
        });
        let decoder =
            symphonia::default::get_codecs().make(params, &DecoderOptions::default())?;
        // Symphonia 0.5.5 probes non-seekable MP4 progressively. Its packet
        // reader subsequently consults MediaSource::is_seekable on each seek.
        ready.store(true, Ordering::Release);
        let mut audio = Self {
            format,
            decoder,
            track: id,
            time_base,
            buffer: SampleBuffer::new(
                0,
                SignalSpec::new(44100, symphonia::core::audio::Channels::FRONT_LEFT),
            ),
            spec: SignalSpec::new(44100, symphonia::core::audio::Channels::FRONT_LEFT),
            offset: 0,
            duration,
            failure: None,
        };
        if !audio.packet()? {
            return Err("empty audio stream".into());
        }
        Ok(audio)
    }

    fn packet(&mut self) -> crate::Result<bool> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(packet) => packet,
                Err(Error::IoError(error)) if error.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(false);
                }
                Err(error) => return Err(error.into()),
            };
            if packet.track_id() != self.track {
                continue;
            }
            let decoded = self.decoder.decode(&packet)?;
            let spec = *decoded.spec();
            if self.buffer.capacity() < decoded.capacity() * spec.channels.count()
                || spec != self.spec
            {
                self.buffer = SampleBuffer::new(decoded.capacity() as u64, spec);
                self.spec = spec;
            }
            self.buffer.copy_interleaved_ref(decoded);
            self.offset = 0;
            if !self.buffer.samples().is_empty() {
                return Ok(true);
            }
        }
    }

    pub(super) fn rate(&self) -> u32 {
        self.spec.rate
    }

    pub(super) fn channels(&self) -> u16 {
        self.spec.channels.count() as u16
    }

    pub(super) fn duration(&self) -> Option<Duration> {
        self.duration
    }

    pub(super) fn take_failure(&mut self) -> Option<String> {
        self.failure.take()
    }

    pub(super) fn seek(&mut self, ms: u64) -> crate::Result<u64> {
        let time = Time::new(ms / 1000, (ms % 1000) as f64 / 1000.0);
        let found = self.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time,
                track_id: Some(self.track),
            },
        )?;
        self.decoder.reset();
        self.offset = self.buffer.samples().len();
        self.failure = None;
        if !self.packet()? {
            return Err("seek target contains no audio".into());
        }
        let actual = self.time_base.calc_time(found.actual_ts);
        let actual_secs = actual.seconds as f64 + actual.frac;
        let requested_secs = ms as f64 / 1000.0;
        let skip = ((requested_secs - actual_secs).max(0.0) * f64::from(self.rate())) as usize;
        let channels = usize::from(self.channels());
        let frames = skip.min(self.buffer.samples().len() / channels);
        self.offset = frames * channels;
        Ok(((actual_secs + frames as f64 / f64::from(self.rate())) * 1000.0).round() as u64)
    }
}

impl Iterator for IndexedAudio {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.offset >= self.buffer.samples().len() {
            match self.packet() {
                Ok(true) => {}
                Ok(false) => return None,
                Err(error) => {
                    self.failure = Some(error.to_string());
                    return None;
                }
            }
        }
        let sample = self.buffer.samples()[self.offset];
        self.offset += 1;
        Some(sample)
    }
}
