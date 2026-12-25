//! Microphone cleanup on every platform: RNNoise noise suppression (`nnnoiseless`), then automatic gain that only
//! learns from speech. Runs after echo cancellation.
use nnnoiseless::DenoiseState;

/// Speech is brought towards this RMS (-20 dBFS).
const TARGET_RMS: f32 = 0.1;
const MAX_GAIN: f32 = 8.0;
/// Quieter than this (-54 dBFS) is not treated as the talker's voice.
const FLOOR_RMS: f32 = 0.002;

pub struct Cleanup { denoise: Box<DenoiseState<'static>>, gain: f32 }

impl Cleanup {
    pub fn new() -> Self { Self { denoise: DenoiseState::new(), gain: 1.0 } }

    /// Clean one frame (a multiple of 10 ms at 48 kHz) in place. Adds 10 ms of delay.
    pub fn process(&mut self, frame: &mut [f32]) {
        const N: usize = DenoiseState::FRAME_SIZE;
        for part in frame.chunks_exact_mut(N) {
            // RNNoise works on 16-bit sample values.
            let mut input = [0.0f32; N];
            let mut out = [0.0f32; N];
            for (i, x) in input.iter_mut().zip(part.iter()) { *i = *x * 32767.0; }
            let speech = self.denoise.process_frame(&mut out, &input);
            for (x, o) in part.iter_mut().zip(&out) { *x = *o / 32767.0; }
            let rms = (part.iter().map(|x| x * x).sum::<f32>() / N as f32).sqrt();
            self.adapt(rms, speech);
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

impl Default for Cleanup {
    fn default() -> Self { Self::new() }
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
        assert!(rms(&after[half..]) < rms(&before[half..]) * 0.3, "{} -> {}", rms(&before[half..]), rms(&after[half..]));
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
    fn speech_file_is_kept_and_raised() {
        let bytes = std::fs::read(std::env::var("SPEECH_WAV").expect("SPEECH_WAV")).unwrap();
        let data = bytes.windows(4).position(|w| w == b"data").unwrap() + 8;
        // A quiet talker: the file turned down 26 dB.
        let pcm: Vec<f32> = bytes[data..].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0 * 0.05).collect();
        let mut c = Cleanup::new();
        let mut out = vec![];
        for f in pcm.chunks_exact(960) { let mut f = f.to_vec(); c.process(&mut f); out.extend(f); }
        let peak = out.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        eprintln!("rms in {:.4} out {:.4}, peak {peak:.2}, gain {:.1}", rms(&pcm), rms(&out), c.gain);
        assert!(rms(&out) > rms(&pcm) * 2.0);
    }
}
