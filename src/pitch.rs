//! Voice pitch shifting that keeps the speaking speed: the audio is first stretched in time
//! without changing its pitch (WSOLA: overlapping 40 ms slices, each one placed where it lines
//! up best with the last, so the voice stays smooth instead of warbling), then played back
//! faster or slower by the same factor, which moves the pitch and restores the original length.
//! The same stretch also changes the speed on its own (`set_tempo`), for voices that have no
//! speed setting of their own (Gemini Live). It runs on the stream as it arrives, keeping only
//! ~70 ms back.

const N: usize = 1920; // 40 ms at 48 kHz
const HS: usize = N / 2; // output hop
const TOL: usize = 480; // how far (10 ms) a slice may move to line up

pub struct Shifter {
    ratio: f64,
    /// speaking speed, 1 = as it came in
    tempo: f64,
    hann: Vec<f32>,
    inp: Vec<f32>,
    /// where the next slice would naturally start, in `inp`
    pos: f64,
    /// the second half of the last slice, still to be overlapped
    tail: Vec<f32>,
    /// what would have followed the last slice, to line the next one up with
    natural: Option<Vec<f32>>,
    /// resampler state
    phase: f64,
    last: f32,
    res_in: Vec<f32>,
}

impl Shifter {
    pub fn new() -> Shifter {
        let hann = (0..N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()).collect();
        Shifter { ratio: 1.0, tempo: 1.0, hann, inp: vec![], pos: 0.0, tail: vec![0.0; HS], natural: None, phase: 0.0, last: 0.0, res_in: vec![] }
    }

    /// Semitones up (or down, if negative).
    pub fn set_semitones(&mut self, st: f32) {
        self.ratio = 2f64.powf(st as f64 / 12.0);
    }

    /// Speaking speed: 1.2 is 20% faster. Doesn't change the pitch.
    pub fn set_tempo(&mut self, t: f32) {
        self.tempo = (t as f64).clamp(0.5, 2.0);
    }

    pub fn active(&self) -> bool {
        (self.ratio - 1.0).abs() > 1e-3 || (self.tempo - 1.0).abs() > 1e-3
    }

    /// Audio still held back, waiting for more to arrive.
    pub fn holding(&self) -> bool {
        !self.inp.is_empty()
    }

    pub fn reset(&mut self) {
        let (ratio, tempo) = (self.ratio, self.tempo);
        *self = Shifter::new();
        self.ratio = ratio;
        self.tempo = tempo;
    }

    /// Feeds samples in, returns whatever is ready to play.
    pub fn process(&mut self, s: &[f32]) -> Vec<f32> {
        self.inp.extend_from_slice(s);
        let stretched = self.stretch();
        self.resample(&stretched)
    }

    /// The speech ended: let out what's still held back, and start fresh next time.
    pub fn flush(&mut self) -> Vec<f32> {
        if self.inp.is_empty() {
            return vec![];
        }
        let mut out = self.process(&vec![0.0; N + HS + TOL + 8]);
        let tail = std::mem::replace(&mut self.tail, vec![0.0; HS]);
        out.extend(self.resample(&tail));
        self.reset();
        out
    }

    fn stretch(&mut self) -> Vec<f32> {
        let ha = HS as f64 * self.tempo / self.ratio;
        let mut out = vec![];
        loop {
            let a = self.pos.round() as usize;
            if self.inp.len() < a + TOL + N + HS {
                break;
            }
            let k = match &self.natural {
                None => a,
                Some(nat) => best_offset(&self.inp, a.saturating_sub(TOL), a + TOL, nat),
            };
            let frame = &self.inp[k..k + N];
            for i in 0..HS {
                out.push(self.tail[i] + frame[i] * self.hann[i]);
            }
            for i in 0..HS {
                self.tail[i] = frame[HS + i] * self.hann[HS + i];
            }
            self.natural = Some(self.inp[k + HS..k + HS + N].to_vec());
            self.pos += ha;
            // drop what no slice can reach any more
            let keep_from = (self.pos.floor() as usize).saturating_sub(TOL);
            if keep_from > 0 {
                self.inp.drain(..keep_from);
                self.pos -= keep_from as f64;
            }
        }
        out
    }

    /// Plays the stretched audio `ratio` times faster (linear interpolation).
    fn resample(&mut self, s: &[f32]) -> Vec<f32> {
        self.res_in.extend_from_slice(s);
        let mut out = Vec::with_capacity((s.len() as f64 / self.ratio) as usize + 2);
        loop {
            let idx = self.phase.floor() as usize;
            if idx >= self.res_in.len() {
                break;
            }
            let a = if idx == 0 { self.last } else { self.res_in[idx - 1] };
            let b = self.res_in[idx];
            let f = (self.phase - idx as f64) as f32;
            out.push(a + (b - a) * f);
            self.phase += self.ratio;
        }
        let used = (self.phase.floor() as usize).min(self.res_in.len());
        if used > 0 {
            self.last = self.res_in[used - 1];
            self.res_in.drain(..used);
            self.phase -= used as f64;
        }
        out
    }
}

/// The start in `lo..=hi` whose slice best matches `nat` (coarse search, then refined).
fn best_offset(inp: &[f32], lo: usize, hi: usize, nat: &[f32]) -> usize {
    let score = |k: usize, step: usize| -> f32 {
        let mut s = 0.0f32;
        let mut j = 0;
        while j < N {
            s += inp[k + j] * nat[j];
            j += step;
        }
        s
    };
    let mut best = (lo, f32::MIN);
    let mut k = lo;
    while k <= hi {
        let s = score(k, 4);
        if s > best.1 {
            best = (k, s);
        }
        k += 4;
    }
    let (from, to) = (best.0.saturating_sub(4).max(lo), (best.0 + 4).min(hi));
    let mut fine = (best.0, f32::MIN);
    for k in from..=to {
        let s = score(k, 2);
        if s > fine.1 {
            fine = (k, s);
        }
    }
    fine.0
}

#[cfg(test)]
mod tests {
    use super::Shifter;

    fn tone(hz: f32, secs: f32) -> Vec<f32> {
        (0..(48000.0 * secs) as usize).map(|i| (std::f32::consts::TAU * hz * i as f32 / 48000.0).sin() * 0.5).collect()
    }
    /// frequency from upward zero crossings, skipping the edges
    fn freq(s: &[f32]) -> f32 {
        let s = &s[s.len() / 5..s.len() * 4 / 5];
        let ups = s.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        ups as f32 / (s.len() as f32 / 48000.0)
    }

    #[test]
    fn shifts_pitch_keeps_length() {
        for st in [4.0f32, -4.0, 2.0] {
            let mut sh = Shifter::new();
            sh.set_semitones(st);
            let input = tone(200.0, 2.0);
            let mut out = vec![];
            // arrives in small network-sized chunks
            for c in input.chunks(1000) {
                out.extend(sh.process(c));
            }
            out.extend(sh.flush());
            let want = 200.0 * 2f32.powf(st / 12.0);
            let got = freq(&out);
            assert!((got - want).abs() / want < 0.03, "{st} st: wanted {want} Hz, got {got}");
            let len = out.len() as f32 / input.len() as f32;
            assert!((0.97..1.15).contains(&len), "{st} st: length ratio {len}");
            assert!(!sh.holding());
        }
    }

    #[test]
    fn tempo_keeps_pitch() {
        for t in [1.25f32, 0.8] {
            let mut sh = Shifter::new();
            sh.set_tempo(t);
            let input = tone(200.0, 2.0);
            let mut out = vec![];
            for c in input.chunks(1000) {
                out.extend(sh.process(c));
            }
            out.extend(sh.flush());
            let got = freq(&out);
            assert!((got - 200.0).abs() / 200.0 < 0.03, "tempo {t}: pitch moved to {got}");
            let len = out.len() as f32 / input.len() as f32;
            let want = 1.0 / t;
            assert!((len - want).abs() / want < 0.12, "tempo {t}: length ratio {len}, wanted {want}");
        }
    }

    /// `cargo test --release pitch_samples -- --ignored`: shifts %TEMP%\companion-livetest.wav
    /// (from --livetest) to companion-pitch-{-3,-1.5,+1.5,+3}.wav, for listening.
    #[test]
    #[ignore]
    fn pitch_samples() {
        let dir = std::env::temp_dir();
        let b = std::fs::read(dir.join("companion-livetest.wav")).unwrap();
        let rate = u32::from_le_bytes([b[24], b[25], b[26], b[27]]);
        let raw: Vec<f32> = b[44..].chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
        // the player works at 48 kHz
        let s: Vec<f32> = if rate == 24000 { raw.iter().flat_map(|&x| [x, x]).collect() } else { raw };
        for st in [-3.0f32, -1.5, 1.5, 3.0] {
            let mut sh = Shifter::new();
            sh.set_semitones(st);
            let mut out = vec![];
            for c in s.chunks(1920) {
                out.extend(sh.process(c));
            }
            out.extend(sh.flush());
            std::fs::write(dir.join(format!("companion-pitch-{st:+}.wav")), crate::voice::wav_bytes(&out, 48000)).unwrap();
        }
    }
}
