//! One of the recordings in a file, of which there are several if files were joined. Its packets
//! become sound, each in its place.

use super::formats::{careful, decoder, Failure, OPUS};
use super::packets::{steps, About, Event, Packets};
use symphonia::core::codecs::audio::well_known::{CODEC_ID_AAC, CODEC_ID_OPUS};
use symphonia::core::codecs::audio::{AudioCodecId, AudioDecoder};
use symphonia::core::formats::well_known::*;
use symphonia::core::packet::Packet;
use symphonia::core::units::Duration;

/// Seconds that packets may lie apart without anything being wrong. The time that a browser gives
/// to what it records is that unsteady.
const LOOSE: f64 = 0.1;
/// Seconds that they may lie apart behind a damage, and in files that count every frame.
const EXACT: f64 = 0.002;
/// The longest silence in seconds that is believed of a file that does not say where it ends.
const LONGEST: f64 = 600.0;
/// How many times as long as its sound a file may be, apart from that. While nobody speaks, some
/// programs keep only 20 ms of every 400.
const SPARSE: f64 = 20.0;
/// Seconds that may be missing at the end of a file before it is worth a word.
const SHORT: f64 = 0.25;
/// Louder than any sound. What comes out of a damaged packet may be anything, even no number.
const LOUDEST: f32 = 8.0;

pub struct Part {
    pub about: Box<About>,
    /// Nothing if it holds sound of a kind that cannot be decoded.
    decoder: Option<Box<dyn AudioDecoder>>,
    /// Why there is no decoder.
    pub failure: Option<Failure>,
    /// Seconds in a step of the stamps.
    unit: f64,
    /// From this stamp on, the packets are not to be believed about where the sound ends.
    limit: i64,
    /// Where the sound ends, in seconds, and whether that is more than a guess.
    end: Option<f64>,
    sure: bool,
    /// Frames that an encoder has put in front, as far as they are still to come.
    skip: usize,
    /// Seconds of the latest packet, and whether all of them have been as long as the file says.
    usual: f64,
    exact: bool,
    /// Where the sound begins.
    begin: Option<f64>,
    /// Where the next packet has to begin if nothing is missing, and the stamp that follows on
    /// that of the latest one.
    due: f64,
    next: i64,
    /// Seconds of small gaps that nothing was put into.
    pub behind: f64,
    /// Seconds of sound that there have been.
    sounded: f64,
    /// Whether something could not be read since the latest sound, and where that ends if it is
    /// known.
    hurt: bool,
    lost: Option<f64>,
    /// Whether that was behind the latest packet.
    gone: bool,
    /// The stamp of the packet that sounded last.
    last: Option<i64>,
    /// Rate and channels of the latest sound.
    form: Option<(u32, usize)>,
    /// The latest sound, interleaved.
    pub samples: Vec<f32>,
}

/// What has come out of a packet.
pub struct Sound {
    pub rate: u32,
    pub channels: usize,
    /// Seconds of silence before it.
    pub silence: f64,
    /// Whether that is so because of a damage.
    pub damaged: bool,
    /// Whether something is missing before it of which nobody knows how long it was.
    pub missing: bool,
}

/// What is left to say at the end of a part.
pub struct Rest {
    /// Seconds of silence, because nothing could be decoded any more.
    pub silence: f64,
    /// Whether something is missing there of which nobody knows how long it was.
    pub missing: bool,
    /// Whether the file says that it is longer.
    pub short: bool,
}

impl Part {
    pub fn new(about: Box<About>) -> Self {
        let track = about.track.as_ref();
        let (decoder, skip, failure) = match track.ok_or(Failure::Unknown).and_then(decoder) {
            Ok((decoder, skip)) => (Some(decoder), skip, None),
            Err(failure) => (None, 0, Some(failure)),
        };
        let unit = track.and_then(|track| track.time_base).map_or(0.0, |unit| {
            unit.numer.get() as f64 / unit.denom.get() as f64
        });
        let frames = track.and_then(|track| track.num_frames.or(track.duration.map(Duration::get)));
        let frames = frames.filter(|&frames| frames > 0);
        let mut part = Self {
            decoder,
            failure,
            unit,
            limit: i64::MAX,
            end: frames.map(|frames| frames as f64 * unit).or(about.end),
            sure: about.format != FORMAT_ID_ADTS,
            skip,
            usual: 0.0,
            exact: true,
            begin: None,
            due: 0.0,
            next: 0,
            behind: 0.0,
            sounded: 0.0,
            hurt: false,
            lost: None,
            gone: false,
            last: None,
            form: None,
            samples: Vec::new(),
            about,
        };
        if part.is_mpeg() {
            // Without a word from the encoder, the length is a guess, and so is the end.
            let track = part.about.track.as_ref();
            let padding = track.and_then(|track| track.padding).unwrap_or(0) as u64;
            part.sure = track.is_some_and(|track| track.delay.is_some());
            part.limit = match frames.filter(|_| part.sure) {
                Some(frames) => frames.saturating_add(padding) as i64,
                None => i64::MIN,
            };
        }
        part
    }

    /// The same, but without its beginning.
    pub fn within(about: Box<About>) -> Self {
        Self {
            skip: 0,
            ..Self::new(about)
        }
    }

    /// Length of the sound in seconds, if the file says it.
    pub fn length(&self) -> Option<f64> {
        let length = self.end? - self.begin.unwrap_or(0.0);
        Some(length).filter(|&length| length > 0.0)
    }

    /// Whether the samples have more than 16 bits. Those that were squeezed have fewer that matter.
    pub fn is_fine(&self) -> bool {
        let Some(decoder) = &self.decoder else {
            return false;
        };
        let parameters = decoder.codec_params();
        match decoder.codec_info().short_name {
            "flac" => parameters.bits_per_sample > Some(16),
            // The sixth byte of the settings that come with it.
            "alac" => parameters.extra_data.as_ref().and_then(|data| data.get(5)) > Some(&16),
            name => {
                name.starts_with("pcm") && ["24", "32", "64"].iter().any(|bits| name.contains(bits))
            }
        }
    }

    /// The stamp of the packet that sounded last.
    pub fn last(&self) -> Option<i64> {
        self.last
    }

    /// Something could not be read.
    pub fn hurt(&mut self) {
        (self.hurt, self.gone) = (true, true);
    }

    /// Count the time from the next packet on, when there have been so many seconds of small gaps.
    pub fn begin(&mut self, behind: f64) {
        (self.begin, self.hurt, self.lost) = (None, false, None);
        self.behind = behind;
    }

    /// Whether all is over that an encoder has put in front.
    pub fn is_begun(&self) -> bool {
        self.skip == 0
    }

    /// Whether `packet` comes later than an unsteady clock explains. The first one is due when the
    /// time begins.
    pub fn is_late(&self, packet: &Packet) -> bool {
        let due = self.begin.map_or(0.0, |_| self.due);
        self.place(packet) - due > LOOSE
    }

    /// Decode the packet that `packets` have handed out last. Nothing comes out of one that is
    /// damaged.
    pub fn decode(&mut self, mut packet: Packet, packets: &Packets) -> Option<Sound> {
        self.gone = false;
        let stamp = packet.pts.get();
        if stamp >= self.limit {
            (packet.trim_start, packet.trim_end) = (Duration::ZERO, Duration::ZERO);
        }
        let next = match packets.ahead() {
            Some(Event::Packet(next)) => Some(next),
            _ => None,
        };
        if self.begin.is_none() && self.hurt {
            self.begin_before(stamp);
            self.hurt = self.place(&packet) - self.due > EXACT;
        }
        let place = self.place(&packet);
        // Nothing is missing between two packets of which one follows on the other, even if less
        // has come out of the first than the file says.
        let follows = !self.hurt && !self.is_loose() && stamp <= self.next;
        if self.begin.is_none() || follows {
            self.due = place;
        }
        self.begin.get_or_insert(place);
        let gap = place - self.due;

        let form = self
            .turn(&packet)
            .or_else(|| self.turn_anew(&packet, next?));
        // How long the packet is, if the file says so.
        let said = match (steps(&packet), next) {
            (0, next) => next.map(|next| self.place(next) - place),
            (steps, _) => Some(steps as f64 * self.unit),
        };
        // Of some packets, a part is left out.
        let is_whole = packet.trim_start == Duration::ZERO && packet.trim_end == Duration::ZERO;
        let is_other = |form: &_| is_whole && next.is_some() && self.is_other(*form, said);
        let Some((rate, channels)) = form.filter(|form| !is_other(form)) else {
            self.hurt = true;
            self.lost = Some(place + said.unwrap_or(0.0));
            return None;
        };
        if self.is_mpeg() {
            // The reader has counted frames, whatever their rate.
            self.unit = 1.0 / rate as f64;
            self.due = self.place(&packet) - gap;
        }
        let place = self.due + gap;

        let frames = self.samples.len() / channels;
        let front = self.skip.min(frames);
        self.skip -= front;
        self.usual = frames as f64 / rate as f64;
        let mut back = packets.padding();
        if self.about.format == FORMAT_ID_OGG && self.is_opus() {
            // The other decoders see to this themselves.
            back = packet.trim_end.get() as f64 * self.unit;
        }
        if self.about.format == FORMAT_ID_ISOMP4 {
            // Where the sound ends shows in how long the last packet is, unless all of them are as
            // long as a clock says.
            let more = said.map_or(0.0, |said| self.usual - said);
            let is_last = next.is_none() && !self.hurt;
            back = if is_last && self.exact { more } else { 0.0 };
            self.exact &= is_last || more.abs() < 1.5 * self.unit;
        }
        let back = (back.max(0.0) * rate as f64).round() as usize;
        let end = frames.saturating_sub(back).max(front);
        self.samples.truncate(end * channels);
        self.samples.drain(..front * channels);
        let length = (end - front) as f64 / rate as f64;

        let hurt = std::mem::take(&mut self.hurt);
        if hurt && end == front {
            // The first packet of Vorbis has no sound of its own. The next one tells how much is
            // missing.
            self.hurt = true;
            return None;
        }
        let least = if hurt || !self.is_loose() {
            EXACT
        } else {
            LOOSE
        };
        let is_believed = self.believes(place, length, hurt, next);
        let is_silent = gap >= least && is_believed;
        let begin = if is_silent || gap.abs() < LOOSE {
            place
        } else {
            self.due
        };
        let mut silence = begin - self.due;
        if !is_silent {
            // Many small gaps add up, until they are worth a silence.
            self.behind += silence;
            silence = if self.behind >= LOOSE && is_believed {
                std::mem::take(&mut self.behind)
            } else {
                0.0
            };
        }
        self.due = begin + length;
        self.sounded += length;
        self.next = stamp.saturating_add(steps(&packet));
        (self.last, self.lost) = (Some(stamp), None);
        Some(Sound {
            rate,
            channels,
            silence,
            damaged: is_silent && (hurt || self.is_strict()),
            missing: hurt && (!is_silent || self.is_timeless()),
        })
    }

    /// Something is damaged in front of the first packet that is there, which has the stamp
    /// `stamp`. The sound has begun when the time did.
    fn begin_before(&mut self, stamp: i64) {
        // In Matroska files, the reader has taken off what an encoder has put in front.
        let is_off = self.about.format == FORMAT_ID_MKV;
        let begin = if is_off { 0 } else { self.skip } as f64 / OPUS as f64;
        // With it, some of what the encoder has put there is missing.
        let missing = stamp as f64 * self.unit * OPUS as f64;
        self.skip = self.skip.saturating_sub(missing as usize);
        (self.begin, self.due) = (Some(begin), begin);
    }

    /// The part is over.
    pub fn rest(&self) -> Rest {
        let lost = self.lost.map_or(0.0, |lost| lost - self.due);
        let silence = if (EXACT..LONGEST).contains(&lost) {
            lost
        } else {
            0.0
        };
        let end = self.end.filter(|_| self.sure);
        let short = end.is_some_and(|end| end - self.due - silence > SHORT) || self.about.is_cut;
        let is_missing = self.gone || self.hurt && silence == 0.0;
        Rest {
            silence,
            missing: is_missing && !short || self.about.has_more,
            short,
        }
    }

    /// Whether something else has come out of a packet than the sound that was in it. Then what the
    /// file says of its length, about, is closer to that of the others. There is nothing else in
    /// some formats that shows a damage.
    fn is_other(&self, (rate, channels): (u32, usize), said: Option<f64>) -> bool {
        let Some(said) = said.filter(|_| !self.is_mpeg()) else {
            return false;
        };
        let length = (self.samples.len() / channels) as f64 / rate as f64;
        let far = (self.usual - said).abs();
        far < self.usual / 2.0 && (length - said).abs() > far + EXACT
    }

    /// Whether the time of a sound can be right that comes later than it has to.
    fn believes(&self, place: f64, length: f64, hurt: bool, next: Option<&Packet>) -> bool {
        let has_room = match self.end.filter(|&end| self.sure && self.due <= end) {
            Some(end) => place < end + 1.0,
            None => place - self.due < LONGEST,
        };
        let most = LONGEST + SPARSE * self.sounded;
        let is_likely = place - self.begin.unwrap_or(place) < most;
        // If it is wrong, the next one comes before it.
        let goes_on = match next {
            _ if !self.is_loose() || place - self.due < LOOSE => true,
            Some(next) => self.place(next) > place + length - LOOSE / 2.0,
            None => hurt,
        };
        has_room && is_likely && goes_on
    }

    /// Where the sound of a packet begins, in seconds.
    fn place(&self, packet: &Packet) -> f64 {
        let stamp = packet.pts.get() + packet.trim_start.get() as i64;
        stamp as f64 * self.unit + self.skip as f64 / OPUS as f64
    }

    /// Decode a packet into `samples`. Returns the rate and the number of channels.
    fn turn(&mut self, packet: &Packet) -> Option<(u32, usize)> {
        // Some decoders take a packet without bytes for silence.
        let decoder = self.decoder.as_mut().filter(|_| !packet.data.is_empty())?;
        let sound = careful(|| decoder.decode(packet)).ok()?;
        let form = (sound.spec().rate(), sound.spec().channels().count());
        sound.copy_to_vec_interleaved(&mut self.samples);
        if !self.samples.iter().all(|sample| sample.abs() <= LOUDEST) {
            if !decoder.codec_info().short_name.starts_with("pcm") {
                return None;
            }
            // Here, every sample is on its own.
            for sample in &mut self.samples {
                let there = Some(*sample).filter(|sample| !sample.is_nan());
                *sample = there.unwrap_or(0.0).clamp(-LOUDEST, LOUDEST);
            }
        }
        self.form = Some(form).filter(|(rate, channels)| *rate > 0 && *channels > 0);
        self.form
    }

    /// The decoders of MP3 and AAC learn from their first packet what the others have to be like.
    /// If that one was damaged, or if files were joined that differ, they take all others for
    /// damaged. It takes two packets to tell whether it is the decoder that is wrong.
    fn turn_anew(&mut self, packet: &Packet, next: &Packet) -> Option<(u32, usize)> {
        let learns = self.is_mpeg() || self.codec() == Some(CODEC_ID_AAC);
        let track = self.about.track.clone().filter(|_| learns)?;
        let new = || Some(decoder(&track).ok()?.0);
        let (old, form) = (std::mem::replace(&mut self.decoder, new()), self.form);
        let (first, second) = (self.turn(packet), self.turn(next));
        // The first packet of another file may need something from before it.
        let is_wrong = second.is_some() && (first == second || first.is_none() && second != form);
        if !is_wrong {
            (self.decoder, self.form) = (old, form);
            return None;
        }
        self.decoder = new();
        self.turn(packet)
    }

    /// Whether the time of the packets is not exact.
    fn is_loose(&self) -> bool {
        matches!(self.about.format, FORMAT_ID_MKV | FORMAT_ID_ISOMP4)
    }

    /// Whether the packets lie apart only if some are missing. Whoever has written an Ogg file may
    /// have left out what was silent.
    fn is_strict(&self) -> bool {
        !self.is_loose() && self.about.format != FORMAT_ID_OGG
    }

    /// Whether the time of a packet is only known from those before it. How much is missing between
    /// two of them is a guess then.
    fn is_timeless(&self) -> bool {
        self.is_mpeg() || self.about.format == FORMAT_ID_ADTS
    }

    fn is_mpeg(&self) -> bool {
        matches!(
            self.about.format,
            FORMAT_ID_MP1 | FORMAT_ID_MP2 | FORMAT_ID_MP3
        )
    }

    fn is_opus(&self) -> bool {
        self.codec() == Some(CODEC_ID_OPUS)
    }

    fn codec(&self) -> Option<AudioCodecId> {
        let decoder = self.decoder.as_ref()?;
        Some(decoder.codec_params().codec)
    }
}
