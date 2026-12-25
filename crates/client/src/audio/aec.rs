//! Echo cancellation: removes what the speakers played from what the microphone heard.
//! WebRTC's AEC3 through `webrtc-audio-processing` (cargo feature `aec`). Without the feature `Aec::new()` returns
//! `None` and callers fall back to the "use headphones" warning.

#[cfg(feature = "aec")]
pub struct Aec {
    p: webrtc_audio_processing::Processor,
    /// 10 ms of samples: the canceller works on 10 ms blocks, our frames are 20 ms.
    half: usize,
    /// Played samples not yet a whole 10 ms block.
    render_rest: std::sync::Mutex<Vec<f32>>,
    /// Set SCREENSHARE_AEC_LOG=1 to print one line a second to stderr: ERLE, delay and levels in dBFS.
    log: Option<std::sync::Mutex<LogAcc>>,
}

/// Sums of squares over the current second: speaker, microphone before, microphone after cancellation.
#[cfg(feature = "aec")]
#[derive(Default)]
struct LogAcc { render: f64, render_n: u64, mic_in: f64, mic_out: f64, mic_n: u64, frames: u32 }

#[cfg(feature = "aec")]
fn db(sq: f64, n: u64) -> f64 { 10.0 * (sq / n.max(1) as f64 + 1e-12).log10() }

#[cfg(feature = "aec")]
impl Aec {
    pub fn new() -> Option<Self> {
        use webrtc_audio_processing::config::{Config, EchoCanceller};
        let p = webrtc_audio_processing::Processor::new(super::SAMPLE_RATE).ok()?;
        // No fixed delay: the canceller estimates the speaker-to-microphone delay itself.
        p.set_config(Config { echo_canceller: Some(EchoCanceller::Full { stream_delay_ms: None }), ..Default::default() });
        let half = p.num_samples_per_frame();
        assert_eq!(half * 2, super::FRAME);
        let log = std::env::var_os("SCREENSHARE_AEC_LOG").map(|_| Default::default());
        Some(Self { p, half, render_rest: Default::default(), log })
    }

    pub fn available() -> bool { true }

    /// Tell the canceller what is being played, any number of 48 kHz mono samples. Call it where the samples are
    /// handed to the device, so the delay it sees is only the device and the air. Does not change the audio.
    pub fn process_render(&self, samples: &[f32]) {
        if let Some(l) = &self.log {
            let mut l = l.lock().unwrap();
            l.render += samples.iter().map(|x| (*x as f64).powi(2)).sum::<f64>();
            l.render_n += samples.len() as u64;
        }
        let mut rest = self.render_rest.lock().unwrap();
        rest.extend_from_slice(samples);
        let whole = rest.len() / self.half * self.half;
        for h in rest[..whole].chunks(self.half) {
            let mut b = h.to_vec();
            let _ = self.p.analyze_render_frame([&mut b[..]]);
        }
        rest.drain(..whole);
    }

    /// Clean one microphone frame (a multiple of 10 ms) in place.
    pub fn process_capture(&self, frame: &mut [f32]) {
        let sq = |f: &[f32]| f.iter().map(|x| (*x as f64).powi(2)).sum::<f64>();
        let before = if self.log.is_some() { sq(frame) } else { 0.0 };
        for h in frame.chunks_mut(self.half) { let _ = self.p.process_capture_frame([h]); }
        if let Some(l) = &self.log {
            let mut l = l.lock().unwrap();
            l.mic_in += before;
            l.mic_out += sq(frame);
            l.mic_n += frame.len() as u64;
            l.frames += 1;
            if l.frames >= 50 {
                let (erle, delay) = self.stats();
                eprintln!("aec erle={:?} delay={:?} speaker={:.0}dB mic_in={:.0}dB mic_out={:.0}dB", erle.map(|e| e.round()), delay, db(l.render, l.render_n), db(l.mic_in, l.mic_n), db(l.mic_out, l.mic_n));
                *l = LogAcc::default();
            }
        }
    }

    /// (echo return loss enhancement in dB, estimated delay in ms), when the canceller has them.
    pub fn stats(&self) -> (Option<f64>, Option<u32>) {
        let s = self.p.get_stats();
        (s.echo_return_loss_enhancement, s.delay_ms)
    }
}

#[cfg(not(feature = "aec"))]
pub struct Aec;

#[cfg(not(feature = "aec"))]
impl Aec {
    pub fn new() -> Option<Self> { None }
    pub fn available() -> bool { false }
    pub fn process_render(&self, _frame: &[f32]) {}
    pub fn process_capture(&self, _frame: &mut [f32]) {}
    pub fn stats(&self) -> (Option<f64>, Option<u32>) { (None, None) }
}
