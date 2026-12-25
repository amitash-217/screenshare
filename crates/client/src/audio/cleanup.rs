//! Microphone cleanup on every platform: DeepFilterNet3 noise suppression, then automatic gain that only learns
//! from speech. Runs after echo cancellation.
use df::tract::DfTract;
use ndarray::{ArrayView2, ArrayViewMut2};

/// DeepFilterNet's block: 10 ms at 48 kHz.
const HOP: usize = 480;
/// Local signal-to-noise ratio (dB, as estimated by the model) above which a block counts as speech.
const SPEECH_SNR_DB: f32 = 0.0;

/// Speech is brought towards this RMS (-20 dBFS).
const TARGET_RMS: f32 = 0.1;
const MAX_GAIN: f32 = 8.0;
/// Quieter than this (-54 dBFS) is not treated as the talker's voice.
const FLOOR_RMS: f32 = 0.002;

pub struct Cleanup { denoise: DfTract, gain: f32 }

impl Cleanup {
    /// Loads the model built into the binary; takes a moment, so not on an audio callback.
    pub fn new() -> Self {
        let denoise = DfTract::default();
        assert_eq!(denoise.hop_size, HOP);
        Self { denoise, gain: 1.0 }
    }

    /// Clean one frame (a multiple of 10 ms at 48 kHz) in place.
    pub fn process(&mut self, frame: &mut [f32]) {
        for part in frame.chunks_exact_mut(HOP) {
            let mut out = [0.0f32; HOP];
            let (Ok(noisy), Ok(enhanced)) = (ArrayView2::from_shape((1, HOP), &*part), ArrayViewMut2::from_shape((1, HOP), &mut out[..])) else { return };
            // On a model error the block passes through unfiltered: better noisy than silent.
            let Ok(snr) = self.denoise.process(noisy, enhanced) else { continue };
            part.copy_from_slice(&out);
            let rms = (part.iter().map(|x| x * x).sum::<f32>() / HOP as f32).sqrt();
            self.adapt(rms, if snr > SPEECH_SNR_DB { 1.0 } else { 0.0 });
            part.iter_mut().for_each(|x| *x = super::device::amplify(*x, self.gain));
        }
    }

    /// Move the gain towards what would put this block at the target: quickly down, slowly up (per 10 ms).
    fn adapt(&mut self, rms: f32, speech: f32) {
        if speech < 0.6 || rms < FLOOR_RMS { return; }
        let want = (TARGET_RMS / rms).clamp(1.0, MAX_GAIN);
        let step = if want < self.gain { 0.2 } else { 0.02 };
        self.gain += (want - self.gain) * step;
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    fn rms(x: &[f32]) -> f32 { (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt() }

    #[test]
    fn steady_noise_is_suppressed_and_not_amplified() {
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
        assert!(rms(&after[half..]) < rms(&before[half..]) * 0.05, "{} -> {}", rms(&before[half..]), rms(&after[half..]));
        assert!(c.gain < 1.5, "gain {}", c.gain);
    }

    #[test]
    fn gain_rises_for_quiet_speech_only_and_is_limited() {
        let mut c = Cleanup::new();
        for _ in 0..500 { c.adapt(0.01, 0.1); c.adapt(0.001, 0.9); }
        assert_eq!(c.gain, 1.0);
        for _ in 0..500 { c.adapt(0.005, 0.9); }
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
        // A quiet talker (file turned down 26 dB), with 1 s of lead-in and white noise about 10 dB below the voice.
        let speech: Vec<f32> = std::iter::repeat(0.0).take(48_000).chain(bytes[data..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0 * 0.05)).collect();
        let mut seed = 1u32;
        let noisy: Vec<f32> = speech.iter().map(|x| { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; x + (seed as f32 / u32::MAX as f32 - 0.5) * 0.007 }).collect();
        let mut c = Cleanup::new();
        let mut out = vec![];
        let started = std::time::Instant::now();
        for f in noisy.chunks_exact(960) { let mut f = f.to_vec(); c.process(&mut f); out.extend(f); }
        let cpu = started.elapsed().as_secs_f32() / (out.len() as f32 / 48_000.0);
        let (lead, voice) = (rms(&out[24_000..48_000]), rms(&out[48_000..]));
        eprintln!("noise only: in {:.5} out {lead:.5}; speech: in {:.4} out {voice:.4}; gain {:.1}; {:.0}% of one core", rms(&noisy[24_000..48_000]), rms(&speech[48_000..]), c.gain, cpu * 100.0);
        assert!(voice > rms(&speech[48_000..]) * 2.0);
        assert!(lead < rms(&noisy[24_000..48_000]) * 0.1);
    }
}
