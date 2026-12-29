//! Microphone cleanup on every platform: DeepFilterNet3 noise suppression, a voice equaliser, then automatic
//! gain that only learns from speech. Runs after echo cancellation.
use df::tract::{DfParams, DfTract, RuntimeParams};
use ndarray::{ArrayView2, ArrayViewMut2};

/// DeepFilterNet's block: 10 ms at 48 kHz.
const HOP: usize = 480;
/// Local signal-to-noise ratio (dB, as estimated by the model) above which a block counts as speech.
const SPEECH_SNR_DB: f32 = -5.0;
/// Noise is turned down by at most this much (somewhat more once the gain is up, see `process`), so a syllable the model takes for noise is quieter, not gone.
const MAX_SUPPRESSION_DB: f32 = 30.0;
/// Below this local SNR the model discards the whole block, leaving only what the limit above lets through. Its estimate never goes under -15 dB, so this is never.
const MUTE_BELOW_SNR_DB: f32 = -15.0;
/// The model also zeroes blocks quieter than -70 dBFS, which cuts up a quiet microphone: it is fed 20 dB louder.
const MODEL_SCALE: f32 = 10.0;

/// Speech is brought towards this RMS (-20 dBFS).
const TARGET_RMS: f32 = 0.1;
/// Also lifts the noise left in pauses, so it stays well below `MAX_SUPPRESSION_DB` (8x is 18 dB).
const MAX_GAIN: f32 = 8.0;
/// Quieter than this (-66 dBFS) is not treated as the talker's voice.
const FLOOR_RMS: f32 = 0.0005;

/// Second-order filter; coefficients from the Audio EQ Cookbook, divided by a0.
struct Biquad { b: [f32; 3], a: [f32; 2], z: [f32; 2] }

impl Biquad {
    fn new(b: [f32; 3], a: [f32; 3]) -> Self { Self { b: b.map(|x| x / a[0]), a: [a[1] / a[0], a[2] / a[0]], z: [0.0; 2] } }

    /// (cos w, alpha) of the cookbook.
    fn angle(hz: f32, q: f32) -> (f32, f32) {
        let w = 2.0 * std::f32::consts::PI * hz / super::SAMPLE_RATE as f32;
        (w.cos(), w.sin() / (2.0 * q))
    }

    fn high_pass(hz: f32, q: f32) -> Self {
        let (c, al) = Self::angle(hz, q);
        Self::new([(1.0 + c) / 2.0, -(1.0 + c), (1.0 + c) / 2.0], [1.0 + al, -2.0 * c, 1.0 - al])
    }

    fn peak(hz: f32, q: f32, db: f32) -> Self {
        let ((c, al), a) = (Self::angle(hz, q), 10f32.powf(db / 40.0));
        Self::new([1.0 + al * a, -2.0 * c, 1.0 - al * a], [1.0 + al / a, -2.0 * c, 1.0 - al / a])
    }

    fn run(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.z[0];
        self.z = [self.b[1] * x - self.a[0] * y + self.z[1], self.b[2] * x - self.a[1] * y];
        y
    }
}

pub struct Cleanup { denoise: DfTract, eq: [Biquad; 2], gain: f32 }

impl Cleanup {
    /// Loads the model built into the binary; takes a moment, so not on an audio callback.
    pub fn new() -> Self {
        let defaults = RuntimeParams::default();
        let (erb, df) = (defaults.max_db_erb_thresh, defaults.max_db_df_thresh);
        let params = defaults.with_atten_lim(MAX_SUPPRESSION_DB).with_thresholds(MUTE_BELOW_SNR_DB, erb, df);
        let denoise = DfTract::new(DfParams::default(), &params).expect("built-in noise suppression model");
        assert_eq!(denoise.hop_size, HOP);
        Self { denoise, eq: Self::equaliser(), gain: 1.0 }
    }

    /// Voice enhancement: remove rumble below the voice, lift the range that carries consonants.
    fn equaliser() -> [Biquad; 2] { [Biquad::high_pass(80.0, 0.707), Biquad::peak(3_500.0, 0.8, 3.0)] }

    /// Clean one frame (a multiple of 10 ms at 48 kHz) in place.
    pub fn process(&mut self, frame: &mut [f32]) {
        // The gain also lifts the noise left in pauses: make up for half of it (in dB). Making up for all of it would
        // put a syllable the model takes for noise too far below its neighbours.
        self.denoise.set_atten_lim(MAX_SUPPRESSION_DB + 10.0 * self.gain.log10());
        for part in frame.chunks_exact_mut(HOP) {
            let mut out = [0.0f32; HOP];
            let mut scaled = [0.0f32; HOP];
            for (s, x) in scaled.iter_mut().zip(&*part) { *s = x * MODEL_SCALE; }
            let (Ok(noisy), Ok(enhanced)) = (ArrayView2::from_shape((1, HOP), &scaled[..]), ArrayViewMut2::from_shape((1, HOP), &mut out[..])) else { return };
            // On a model error the block passes through unfiltered: better noisy than silent.
            let Ok(snr) = self.denoise.process(noisy, enhanced) else { continue };
            for (x, o) in part.iter_mut().zip(&out) { *x = self.eq.iter_mut().fold(o / MODEL_SCALE, |v, f| f.run(v)); }
            let rms = (part.iter().map(|x| x * x).sum::<f32>() / HOP as f32).sqrt();
            let from = self.gain;
            self.adapt(rms, if snr > SPEECH_SNR_DB { 1.0 } else { 0.0 });
            // Glide to the new gain across the block; a jump at its edge would click.
            for (i, x) in part.iter_mut().enumerate() { *x = super::device::amplify(*x, from + (self.gain - from) * i as f32 / HOP as f32); }
        }
    }

    /// Move the gain towards what would put this block at the target: quickly down, slowly up (per 10 ms), so
    /// that it does not swing between loud and quiet syllables.
    fn adapt(&mut self, rms: f32, speech: f32) {
        if speech < 0.6 || rms < FLOOR_RMS { return; }
        let want = (TARGET_RMS / rms).clamp(1.0, MAX_GAIN);
        let step = if want < self.gain { 0.2 } else { 0.005 };
        self.gain += (want - self.gain) * step;
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn rms(x: &[f32]) -> f32 { (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt() }

    #[test]
    fn steady_noise_is_turned_down_but_never_muted() {
        let mut seed = 1u32;
        let mut noise = || { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; (seed as f32 / u32::MAX as f32 - 0.5) * 0.1 };
        let mut c = Cleanup::new();
        let (mut before, mut after) = (vec![], vec![]);
        for _ in 0..200 {
            let mut f: Vec<f32> = (0..960).map(|_| noise()).collect();
            before.extend_from_slice(&f);
            c.process(&mut f);
            after.extend_from_slice(&f);
        }
        let half = before.len() / 2;
        let left = rms(&after[half..]) / rms(&before[half..]);
        assert!((0.015..0.05).contains(&left), "{left}");
        assert!(c.gain < 1.5, "gain {}", c.gain);
        assert!(c.denoise.min_db_thresh <= -15.0, "the model may discard blocks");
    }

    #[test]
    fn a_very_quiet_microphone_is_not_zeroed() {
        let mut seed = 1u32;
        let mut c = Cleanup::new();
        let mut out = vec![];
        for _ in 0..50 {
            // About -80 dBFS, under the level at which the model zeroes its input.
            let mut f: Vec<f32> = (0..960).map(|_| { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; (seed as f32 / u32::MAX as f32 - 0.5) * 0.00035 }).collect();
            c.process(&mut f);
            out.extend(f);
        }
        assert!(out[10 * HOP..].chunks_exact(HOP).all(|b| rms(b) > 0.0));
    }

    #[test]
    fn equaliser_cuts_rumble_and_lifts_consonants_only() {
        let level_db = |hz: f32| {
            let mut eq = Cleanup::equaliser();
            let tone: Vec<f32> = (0..48_000).map(|i| (2.0 * std::f32::consts::PI * hz * i as f32 / 48_000.0).sin()).collect();
            let out: Vec<f32> = tone.iter().map(|x| eq.iter_mut().fold(*x, |v, f| f.run(v))).collect();
            20.0 * (rms(&out[24_000..]) / rms(&tone[24_000..])).log10()
        };
        assert!(level_db(30.0) < -12.0);
        assert!((level_db(80.0) + 3.0).abs() < 0.5);
        assert!(level_db(300.0).abs() < 0.5);
        assert!((level_db(3_500.0) - 3.0).abs() < 0.5);
    }

    #[test]
    fn gain_rises_for_quiet_speech_only_and_is_limited() {
        let mut c = Cleanup::new();
        for _ in 0..500 { c.adapt(0.01, 0.1); c.adapt(0.0004, 0.9); }
        assert_eq!(c.gain, 1.0);
        for _ in 0..2000 { c.adapt(0.005, 0.9); }
        assert!((c.gain - MAX_GAIN).abs() < 0.1, "{}", c.gain);
        for _ in 0..50 { c.adapt(0.5, 0.9); }
        assert!(c.gain < 1.1, "{}", c.gain);
    }

    /// Real speech: `SPEECH_WAV=<48 kHz mono 16-bit wav> cargo test -p client speech_file -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn speech_file_is_kept_and_noise_removed() {
        let bytes = std::fs::read(std::env::var("SPEECH_WAV").expect("SPEECH_WAV")).unwrap();
        let data = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
        let pcm: Vec<f32> = bytes[data..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
        // From a normal to a very quiet talker, white noise well below the voice, 1 s of it before and 3 s after.
        for level in [1.0, 0.2, 0.05, 0.005] {
            let speech: Vec<f32> = std::iter::repeat(0.0).take(48_000).chain(pcm.iter().map(|x| x * level)).chain(std::iter::repeat(0.0).take(144_000)).collect();
            let end = 48_000 + pcm.len();
            let mut seed = 1u32;
            let noisy: Vec<f32> = speech.iter().map(|x| { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; x + (seed as f32 / u32::MAX as f32 - 0.5) * 0.14 * level }).collect();
            let mut c = Cleanup::new();
            let mut out = vec![];
            let started = std::time::Instant::now();
            for f in noisy.chunks_exact(960) { let mut f = f.to_vec(); c.process(&mut f); out.extend(f); }
            let cpu = started.elapsed().as_secs_f32() / (out.len() as f32 / 48_000.0);
            let (noise_in, lead) = (rms(&noisy[24_000..48_000]), rms(&out[24_000..48_000]));
            // After speech, when the gain has risen: the noise heard in pauses.
            let tail = rms(&out[end + 48_000..]);
            let (voice_in, voice) = (rms(&speech[48_000..end]), rms(&out[48_000..end]));
            // Dropouts: voiced blocks that come out 15 dB or more below the usual level. The model delays by 3 blocks.
            let mut ratio: Vec<f32> = speech.chunks_exact(HOP).zip(out[3 * HOP..].chunks_exact(HOP)).skip(150)
                .filter(|(i, _)| rms(i) > voice_in * 0.1).map(|(i, o)| rms(o) / rms(i)).collect();
            ratio.sort_by(f32::total_cmp);
            let usual = ratio[ratio.len() / 2];
            let dropped = ratio.iter().filter(|r| **r < usual * 0.178).count() as f32 / ratio.len() as f32;
            eprintln!("level {level}: noise {noise_in:.5} -> before {lead:.5}, after {tail:.5}; speech {voice_in:.5} -> {voice:.4}; dropouts {:.1}%; gain {:.1}; {:.0}% of one core", dropped * 100.0, c.gain, cpu * 100.0);
            assert!(voice > voice_in * if level < 1.0 { 2.0 } else { 0.8 });
            assert!(lead < noise_in * 0.1);
            assert!(tail < noise_in * 0.2);
            assert!(dropped < 0.01);
        }
    }
}
