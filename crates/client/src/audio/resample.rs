//! Linear resampler with an adjustable ratio, for absorbing the small clock difference between an audio device
//! and the 48 kHz stream. The ratio changes by a few hundred ppm at most, so linear interpolation is enough for voice.

pub struct DriftResampler {
    pos: f64,      // fractional read position into `prev + input`
    prev: f32,     // last input sample of the previous call
}

impl Default for DriftResampler { fn default() -> Self { Self::new() } }

impl DriftResampler {
    pub fn new() -> Self { Self { pos: 0.0, prev: 0.0 } }

    /// Consume `input`, append resampled samples to `out`. `ratio` = input samples consumed per output sample
    /// (1.0 = pass-through; 1.0001 = device runs 100 ppm slow relative to the stream).
    pub fn process(&mut self, input: &[f32], ratio: f64, out: &mut Vec<f32>) {
        // Virtual signal: index 0 = self.prev, index k = input[k-1].
        let at = |i: usize| if i == 0 { self.prev } else { input[i - 1] };
        while self.pos + 1.0 <= input.len() as f64 {
            let i = self.pos.floor() as usize;
            let f = (self.pos - i as f64) as f32;
            out.push(at(i) * (1.0 - f) + at(i + 1) * f);
            self.pos += ratio;
        }
        if let Some(&last) = input.last() { self.prev = last; }
        self.pos -= input.len() as f64;
    }
}

/// Turns a buffer fill level into a resampling ratio: a slow proportional controller, clamped to +-0.5 %.
pub struct RateControl { target: f64, gain: f64 }

impl RateControl {
    /// `target` is the wanted fill in samples. `gain` ~ 1e-6 per sample of error keeps the correction inaudible.
    pub fn new(target: usize, gain: f64) -> Self { Self { target: target as f64, gain } }

    /// Fill above target means the producer is ahead: consume faster (ratio > 1).
    pub fn ratio(&self, fill: usize) -> f64 {
        (1.0 + (fill as f64 - self.target) * self.gain).clamp(0.995, 1.005)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(n: usize, hz: f64, start: usize) -> Vec<f32> { (0..n).map(|i| (2.0 * std::f64::consts::PI * hz * (start + i) as f64 / 48000.0).sin() as f32).collect() }

    #[test]
    fn unity_ratio_passes_through() {
        let mut r = DriftResampler::new();
        let x = sine(960, 440.0, 0);
        let mut out = vec![];
        r.process(&x, 1.0, &mut out);
        let y = &out[..out.len().min(x.len())];
        // One sample of latency from the interpolator.
        let err: f32 = y.iter().skip(1).zip(&x).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(err < 0.1, "max error {err}");
        assert!(out.len() >= 958);
    }

    #[test]
    fn output_length_follows_ratio_and_tone_survives() {
        let mut r = DriftResampler::new();
        let mut out = vec![];
        let mut i = 0;
        for _ in 0..100 { r.process(&sine(960, 440.0, i), 1.001, &mut out); i += 960; }
        let expect = 96000.0 / 1.001;
        assert!((out.len() as f64 - expect).abs() < 3.0, "{} vs {expect}", out.len());
        let crossings = out.windows(2).filter(|w| (w[0] >= 0.0) != (w[1] >= 0.0)).count() as f64;
        let hz = crossings / 2.0 / (out.len() as f64 / 48000.0);
        assert!((hz - 440.0 * 1.001).abs() < 2.0, "{hz}");
    }

    #[test]
    fn controller_keeps_a_fill_level_bounded_against_a_fast_producer() {
        // Producer delivers 48_048 samples/s (+1000 ppm); consumer wants 48_000/s. Fill must not run away.
        let rc = RateControl::new(960, 2e-6);
        let mut r = DriftResampler::new();
        let (mut fill, mut max_fill) = (960.0f64, 0.0f64);
        let mut sink = vec![];
        for _ in 0..(60 * 50) {            // 60 s in 20 ms steps
            let ratio = rc.ratio(fill as usize);
            let want = 960usize;           // device consumes 960 output samples per tick
            let need_in = (want as f64 * ratio) as usize;
            fill += 960.0 * 1.001;         // producer
            fill -= need_in as f64;
            sink.clear();
            r.process(&vec![0.0; need_in + 1], ratio, &mut sink);
            max_fill = max_fill.max(fill);
        }
        assert!(max_fill < 3000.0, "fill ran away to {max_fill}");
        assert!(fill > 0.0);
    }
}
