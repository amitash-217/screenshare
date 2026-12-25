//! Audio devices (cpal). The glue is thin; the sample-rate and channel conversion lives in `CaptureChunker` and
//! `PlayoutFeeder`, which are plain code and are tested without hardware.
//!
//! Capture: device callback -> mono -> 48 kHz -> 20 ms frames -> `SyncSender` (a full queue drops the frame).
//! Playout: 20 ms frames from the session -> queue -> 48 kHz to device rate with a small rate correction that
//! keeps the queue near 2 frames (absorbs the difference between the session's timer and the device clock).
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};

use super::aec::Aec;
use super::resample::{DriftResampler, RateControl};
use super::{FRAME, SAMPLE_RATE};

/// Device input or output side to the 48 kHz mono frames the session uses.
pub struct CaptureChunker {
    rate: u32,
    channels: usize,
    rs: DriftResampler,
    mono: Vec<f32>,
    pend: Vec<f32>,
}

impl CaptureChunker {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self { rate, channels: channels.max(1), rs: DriftResampler::new(), mono: vec![], pend: vec![] }
    }

    /// Feed interleaved device samples; complete 20 ms frames go to `emit`.
    pub fn push(&mut self, interleaved: &[f32], mut emit: impl FnMut(Vec<f32>)) {
        self.mono.clear();
        self.mono.extend(interleaved.chunks_exact(self.channels).map(|c| c.iter().sum::<f32>() / self.channels as f32));
        self.rs.process(&self.mono, self.rate as f64 / SAMPLE_RATE as f64, &mut self.pend);
        while self.pend.len() >= FRAME {
            emit(self.pend.drain(..FRAME).collect());
        }
    }
}

pub struct PlayoutFeeder {
    rate: u32,
    channels: usize,
    rs: DriftResampler,
    rc: RateControl,
    /// 48 kHz mono samples waiting to be played.
    queue: VecDeque<f32>,
    /// Device-rate mono samples already converted.
    carry: VecDeque<f32>,
    scratch: Vec<f32>,
    /// Told about every sample as it is taken for playing.
    aec: Option<Arc<Aec>>,
    pub underruns: u64,
}

impl PlayoutFeeder {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self { rate, channels: channels.max(1), rs: DriftResampler::new(), rc: RateControl::new(2 * FRAME, 2e-6), queue: VecDeque::new(), carry: VecDeque::new(), scratch: vec![], aec: None, underruns: 0 }
    }

    pub fn set_aec(&mut self, a: Option<Arc<Aec>>) { self.aec = a; }

    pub fn queued(&self) -> usize { self.queue.len() }

    /// Fill `out` (interleaved, device rate). `next_frame` returns the next 20 ms frame from the session, if any.
    pub fn fill(&mut self, out: &mut [f32], mut next_frame: impl FnMut() -> Option<Vec<f32>>) {
        let want = out.len() / self.channels;
        // Bring in whatever the session has produced; cap the backlog so a stalled device does not build delay.
        while let Some(f) = next_frame() { self.queue.extend(f); }
        while self.queue.len() > 6 * FRAME { self.queue.drain(..FRAME); }
        while self.carry.len() < want {
            // Input samples consumed per output sample: 48000/rate, corrected by the fill level.
            let r = (SAMPLE_RATE as f64 / self.rate as f64) * self.rc.ratio(self.queue.len());
            let need_out = want - self.carry.len();
            let take = ((need_out as f64 * r).ceil() as usize + 1).min(self.queue.len());
            if take == 0 { break; }
            self.scratch.clear();
            self.scratch.extend(self.queue.drain(..take));
            if let Some(a) = &self.aec { a.process_render(&self.scratch); }
            let mut produced = Vec::with_capacity(need_out + 2);
            self.rs.process(&self.scratch, r, &mut produced);
            self.carry.extend(produced);
        }
        for (i, frame) in out.chunks_exact_mut(self.channels).enumerate() {
            let v = if i < want { self.carry.pop_front() } else { None };
            match v {
                Some(x) => frame.iter_mut().for_each(|s| *s = x),
                None => { frame.iter_mut().for_each(|s| *s = 0.0); self.underruns += 1; }
            }
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DeviceList { pub inputs: Vec<String>, pub outputs: Vec<String> }

pub fn list_devices() -> DeviceList {
    let host = cpal::default_host();
    let name = |d: &cpal::Device| d.description().ok().map(|x| x.name().to_string());
    DeviceList {
        inputs: host.input_devices().map(|i| i.filter_map(|d| name(&d)).collect()).unwrap_or_default(),
        outputs: host.output_devices().map(|i| i.filter_map(|d| name(&d)).collect()).unwrap_or_default(),
    }
}

fn find(devs: impl Iterator<Item = cpal::Device>, name: &str) -> Option<cpal::Device> {
    devs.into_iter().find(|d| d.description().ok().is_some_and(|x| x.name() == name))
}

/// Running capture and playout streams. Dropping it stops them.
pub struct Running {
    stop: Option<std::sync::mpsc::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// First error reported by either stream (device unplugged, permission denied).
    pub error: Arc<Mutex<Option<String>>>,
    pub input_name: String,
    pub output_name: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}

/// Open the named devices (None or an unknown name: the system default) and start both streams. The streams live
/// on their own thread because `cpal::Stream` cannot move between threads.
pub fn start(input: Option<&str>, output: Option<&str>, capture: SyncSender<Vec<f32>>, playout: Receiver<Vec<f32>>, aec: Option<Arc<Aec>>) -> Result<Running, String> {
    let (input, output) = (input.map(String::from), output.map(String::from));
    let error: Arc<Mutex<Option<String>>> = Default::default();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(String, String), String>>();
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    let err2 = error.clone();
    let thread = std::thread::spawn(move || {
        let host = cpal::default_host();
        let built = (|| -> Result<(cpal::Stream, cpal::Stream, String, String), String> {
            let in_dev = input.as_deref().and_then(|n| host.input_devices().ok().and_then(|d| find(d, n))).or_else(|| host.default_input_device()).ok_or("no microphone found")?;
            let out_dev = output.as_deref().and_then(|n| host.output_devices().ok().and_then(|d| find(d, n))).or_else(|| host.default_output_device()).ok_or("no speaker found")?;
            let in_name = in_dev.description().map(|d| d.name().to_string()).unwrap_or_default();
            let out_name = out_dev.description().map(|d| d.name().to_string()).unwrap_or_default();
            let ics = in_dev.default_input_config().map_err(|e| format!("microphone: {e}"))?;
            let ocs = out_dev.default_output_config().map_err(|e| format!("speaker: {e}"))?;
            let e1 = err2.clone();
            let e2 = err2.clone();
            let in_s = match ics.sample_format() {
                SampleFormat::F32 => input_stream::<f32>(&in_dev, &ics, capture, e1, aec.clone()),
                SampleFormat::I16 => input_stream::<i16>(&in_dev, &ics, capture, e1, aec.clone()),
                SampleFormat::U16 => input_stream::<u16>(&in_dev, &ics, capture, e1, aec.clone()),
                f => Err(format!("microphone sample format {f:?} not supported")),
            }?;
            let out_s = match ocs.sample_format() {
                SampleFormat::F32 => output_stream::<f32>(&out_dev, &ocs, playout, e2, aec.clone()),
                SampleFormat::I16 => output_stream::<i16>(&out_dev, &ocs, playout, e2, aec.clone()),
                SampleFormat::U16 => output_stream::<u16>(&out_dev, &ocs, playout, e2, aec.clone()),
                f => Err(format!("speaker sample format {f:?} not supported")),
            }?;
            in_s.play().map_err(|e| format!("microphone: {e}"))?;
            out_s.play().map_err(|e| format!("speaker: {e}"))?;
            Ok((in_s, out_s, in_name, out_name))
        })();
        match built {
            Ok((i, o, in_name, out_name)) => {
                let _ = ready_tx.send(Ok((in_name, out_name)));
                let _ = stop_rx.recv(); // returns when `Running` is dropped
                drop((i, o));
            }
            Err(e) => { let _ = ready_tx.send(Err(e)); }
        }
    });
    match ready_rx.recv().map_err(|_| "audio thread died".to_string())? {
        Ok((input_name, output_name)) => Ok(Running { stop: Some(stop_tx), thread: Some(thread), error, input_name, output_name }),
        Err(e) => { let _ = thread.join(); Err(e) }
    }
}

/// Audio glitches the system reported (buffer under/overruns); the call goes on.
pub static GLITCHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A stream error. Glitches are counted and ignored; anything else (device gone, permission) ends the call.
fn report(slot: &Mutex<Option<String>>, what: &str, e: cpal::Error) {
    use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, Xrun};
    if matches!(e.kind(), Xrun | DeviceChanged | RealtimeDenied) {
        GLITCHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    } else {
        slot.lock().unwrap().get_or_insert(format!("{what}: {e}"));
    }
}

fn input_stream<T>(dev: &cpal::Device, cfg: &cpal::SupportedStreamConfig, tx: SyncSender<Vec<f32>>, err: Arc<Mutex<Option<String>>>, aec: Option<Arc<Aec>>) -> Result<cpal::Stream, String>
where T: SizedSample + Send + 'static, f32: FromSample<T> {
    let mut chunker = CaptureChunker::new(cfg.sample_rate(), cfg.channels() as usize);
    let mut buf: Vec<f32> = vec![];
    dev.build_input_stream(
        cfg.config(),
        move |data: &[T], _| {
            buf.clear();
            buf.extend(data.iter().map(|s| f32::from_sample(*s)));
            // Cleaned here, on the device thread, right where the microphone samples arrive.
            chunker.push(&buf, |mut f| { if let Some(a) = &aec { a.process_capture(&mut f); } let _ = tx.try_send(f); });
        },
        move |e| report(&err, "microphone", e),
        None,
    ).map_err(|e| format!("microphone: {e}"))
}

fn output_stream<T>(dev: &cpal::Device, cfg: &cpal::SupportedStreamConfig, rx: Receiver<Vec<f32>>, err: Arc<Mutex<Option<String>>>, aec: Option<Arc<Aec>>) -> Result<cpal::Stream, String>
where T: SizedSample + FromSample<f32> + Send + 'static {
    let mut feeder = PlayoutFeeder::new(cfg.sample_rate(), cfg.channels() as usize);
    feeder.set_aec(aec);
    let mut buf: Vec<f32> = vec![];
    dev.build_output_stream(
        cfg.config(),
        move |data: &mut [T], _| {
            buf.clear();
            buf.resize(data.len(), 0.0);
            feeder.fill(&mut buf, || rx.try_recv().ok());
            for (o, s) in data.iter_mut().zip(&buf) { *o = T::from_sample(*s); }
        },
        move |e| report(&err, "speaker", e),
        None,
    ).map_err(|e| format!("speaker: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f64, rate: u32, n: usize, start: usize) -> Vec<f32> { (0..n).map(|i| (0.5 * (2.0 * std::f64::consts::PI * hz * (start + i) as f64 / rate as f64).sin()) as f32).collect() }
    fn hz(pcm: &[f32], rate: u32) -> f64 { pcm.windows(2).filter(|w| (w[0] >= 0.0) != (w[1] >= 0.0)).count() as f64 / 2.0 / (pcm.len() as f64 / rate as f64) }

    #[test]
    fn capture_converts_stereo_44k1_to_mono_48k_frames() {
        let mut c = CaptureChunker::new(44_100, 2);
        let mut frames: Vec<Vec<f32>> = vec![];
        let mut at = 0;
        for _ in 0..200 {
            // 441 stereo frames per callback (10 ms); the same tone on both channels.
            let m = sine(440.0, 44_100, 441, at);
            at += 441;
            let st: Vec<f32> = m.iter().flat_map(|x| [*x, *x]).collect();
            c.push(&st, |f| frames.push(f));
        }
        // 2 s of audio gives 100 frames (one may still be pending).
        assert!((98..=100).contains(&frames.len()), "{}", frames.len());
        assert!(frames.iter().all(|f| f.len() == FRAME));
        let pcm: Vec<f32> = frames[5..].iter().flatten().copied().collect();
        assert!((hz(&pcm, 48_000) - 440.0).abs() < 5.0);
    }

    fn run_playout(rate: u32, channels: usize, producer_ppm: f64, seconds: usize) -> (PlayoutFeeder, Vec<f32>, u64) {
        let mut f = PlayoutFeeder::new(rate, channels);
        let cb = (rate as usize / 100) * channels; // 10 ms callbacks
        let mut produced = 0.0f64; // 48 kHz samples the session has made so far
        let mut made = 0usize;
        let mut pending: VecDeque<Vec<f32>> = VecDeque::new();
        let mut heard = vec![];
        let mut warm = 0u64;
        let steps = seconds * 100;
        for s in 0..steps {
            produced += 480.0 * (1.0 + producer_ppm * 1e-6);
            while (made + FRAME) as f64 <= produced { pending.push_back(sine(440.0, 48_000, FRAME, made)); made += FRAME; }
            let mut out = vec![0.0f32; cb];
            f.fill(&mut out, || pending.pop_front());
            if s == 100 { warm = f.underruns; }
            if s >= 100 { heard.extend(out.chunks_exact(channels).map(|c| c[0])); }
        }
        let steady = f.underruns - warm;
        (f, heard, steady)
    }

    #[test]
    fn playout_to_44k1_stereo_plays_the_right_pitch_with_no_gaps() {
        let (_f, heard, steady) = run_playout(44_100, 2, 0.0, 10);
        assert!((hz(&heard, 44_100) - 440.0).abs() < 5.0, "{}", hz(&heard, 44_100));
        assert_eq!(steady, 0, "output frames with no data after start-up");
    }

    #[test]
    fn a_fast_session_clock_does_not_pile_up_delay() {
        // The session makes audio 500 ppm faster than the device plays it for 3 minutes.
        let (f, _, steady) = run_playout(48_000, 1, 500.0, 180);
        assert!(f.queued() < 5 * FRAME, "queue grew to {} samples", f.queued());
        assert_eq!(steady, 0, "output frames with no data after start-up");
    }

    #[test]
    fn a_slow_session_clock_does_not_starve_the_device() {
        let (_f, _, steady) = run_playout(48_000, 1, -500.0, 180);
        assert_eq!(steady, 0, "output frames with no data after start-up");
    }

    #[test]
    fn device_listing_does_not_panic() {
        let l = list_devices();
        eprintln!("inputs {:?} outputs {:?}", l.inputs, l.outputs);
    }
}
