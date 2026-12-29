//! Audio devices (cpal). The glue is thin; the sample-rate and channel conversion lives in `CaptureChunker` and
//! `PlayoutFeeder`, which are plain code and are tested without hardware.
//!
//! Capture: device callback -> mono -> 48 kHz -> 20 ms frames -> `SyncSender` (a full queue drops the frame).
//! Playout: 20 ms frames from the session -> queue -> 48 kHz to device rate with a small rate correction that
//! keeps the queue near 2 frames (absorbs the difference between the session's timer and the device clock).
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};

use super::aec::Aec;
use super::cleanup::Cleanup;
use super::resample::{DriftResampler, RateControl};
use super::{FRAME, SAMPLE_RATE};

/// Playback volume in percent; peaks above 0.8 of full scale are rounded off instead of clipped.
pub static VOLUME_PERCENT: AtomicU32 = AtomicU32::new(DEFAULT_VOLUME_PERCENT);
pub const DEFAULT_VOLUME_PERCENT: u32 = 200;
pub const MAX_VOLUME_PERCENT: u32 = 400;

pub(super) fn amplify(x: f32, gain: f32) -> f32 {
    const KNEE: f32 = 0.8;
    let y = x * gain;
    if y.abs() <= KNEE { return y; }
    y.signum() * (KNEE + (1.0 - KNEE) * ((y.abs() - KNEE) / (1.0 - KNEE)).tanh())
}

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
    /// Times the audio ran out after playing.
    pub gaps: u64,
    /// The last callback ran out of audio. True at first: waiting for the first frame is not a gap.
    starved: bool,
}

impl PlayoutFeeder {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self { rate, channels: channels.max(1), rs: DriftResampler::new(), rc: RateControl::new(2 * FRAME, 2e-6), queue: VecDeque::new(), carry: VecDeque::new(), scratch: vec![], aec: None, underruns: 0, gaps: 0, starved: true }
    }

    pub fn set_aec(&mut self, a: Option<Arc<Aec>>) { self.aec = a; }

    pub fn queued(&self) -> usize { self.queue.len() }

    /// Fill `out` (interleaved, device rate). `next_frame` returns the next 20 ms frame from the session, if any.
    pub fn fill(&mut self, out: &mut [f32], mut next_frame: impl FnMut() -> Option<Vec<f32>>) {
        let want = out.len() / self.channels;
        // Bring in whatever the session has produced; cap the backlog so a stalled device does not build delay.
        while let Some(f) = next_frame() { self.queue.extend(f); }
        while self.queue.len() > 6 * FRAME { self.queue.drain(..FRAME); SPEAKER_DROPS.fetch_add(1, Relaxed); }
        while self.carry.len() < want {
            // Input samples consumed per output sample: 48000/rate, corrected by the fill level.
            let r = (SAMPLE_RATE as f64 / self.rate as f64) * self.rc.ratio(self.queue.len());
            let need_out = want - self.carry.len();
            let take = ((need_out as f64 * r).ceil() as usize + 1).min(self.queue.len());
            if take == 0 { break; }
            self.scratch.clear();
            self.scratch.extend(self.queue.drain(..take));
            let g = VOLUME_PERCENT.load(Relaxed) as f32 / 100.0;
            self.scratch.iter_mut().for_each(|x| *x = amplify(*x, g));
            if let Some(a) = &self.aec { a.process_render(&self.scratch); }
            let mut produced = Vec::with_capacity(need_out + 2);
            self.rs.process(&self.scratch, r, &mut produced);
            self.carry.extend(produced);
        }
        let starved = self.carry.len() < want;
        // Some audio and then none is a new gap even if the last callback ran short too.
        if starved && (!self.starved || !self.carry.is_empty()) { self.gaps += 1; PLAYOUT_GAPS.fetch_add(1, Relaxed); }
        self.starved = starved;
        for (i, frame) in out.chunks_exact_mut(self.channels).enumerate() {
            let v = if i < want { self.carry.pop_front() } else { None };
            match v {
                Some(x) => frame.iter_mut().for_each(|s| *s = x),
                None => { frame.iter_mut().for_each(|s| *s = 0.0); self.underruns += 1; }
            }
        }
    }
}

/// What is plugged in. Comparing two of these tells whether anything changed, including the system default.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceList { pub inputs: Vec<String>, pub outputs: Vec<String>, pub default_input: Option<String>, pub default_output: Option<String> }

pub fn list_devices() -> DeviceList {
    let host = cpal::default_host();
    let name = |d: &cpal::Device| d.description().ok().map(|x| x.name().to_string());
    DeviceList {
        inputs: host.input_devices().map(|i| i.filter_map(|d| name(&d)).collect()).unwrap_or_default(),
        outputs: host.output_devices().map(|i| i.filter_map(|d| name(&d)).collect()).unwrap_or_default(),
        default_input: host.default_input_device().and_then(|d| name(&d)),
        default_output: host.default_output_device().and_then(|d| name(&d)),
    }
}

fn find(devs: impl Iterator<Item = cpal::Device>, name: &str) -> Option<cpal::Device> {
    devs.into_iter().find(|d| d.description().ok().is_some_and(|x| x.name() == name))
}

/// Running capture and playout streams. Dropping it stops them.
pub struct Running {
    control: Sender<Control>,
    thread: Option<std::thread::JoinHandle<()>>,
    /// First error that ends the call (permission denied, a device that keeps failing).
    pub error: Arc<Mutex<Option<String>>>,
    status: Arc<Mutex<Status>>,
}

/// The devices in use now, and why there is no audio if reopening them failed.
#[derive(Clone, Debug, Default)]
pub struct Status { pub input_name: String, pub output_name: String, pub warning: Option<String> }

impl Running {
    pub fn status(&self) -> Status { self.status.lock().unwrap().clone() }

    /// Reopen the streams with these devices (None: the system default), keeping the call. Also call it with the
    /// current choice when the set of devices changes.
    pub fn switch(&self, input: Option<&str>, output: Option<&str>) {
        let _ = self.control.send(Control::Use(input.map(String::from), output.map(String::from)));
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.control.send(Control::Stop);
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}

enum Control { Stop, Reopen, Use(Option<String>, Option<String>) }

/// What the error callback of a stream needs.
#[derive(Clone)]
struct Errors { slot: Arc<Mutex<Option<String>>>, control: Sender<Control> }

/// The session's ends of the audio queues, kept so that reopened streams continue the same call.
struct Io { input: Option<String>, output: Option<String>, capture: SyncSender<Vec<f32>>, playout: Arc<Mutex<Receiver<Vec<f32>>>>, aec: Option<Arc<Aec>>, errors: Errors }

struct Open { _input: cpal::Stream, _output: cpal::Stream, input_name: String, output_name: String }

fn open(io: &Io) -> Result<Open, String> {
    let host = cpal::default_host();
    let in_dev = io.input.as_deref().and_then(|n| host.input_devices().ok().and_then(|d| find(d, n))).or_else(|| host.default_input_device()).ok_or("no microphone found")?;
    let ics = in_dev.default_input_config().map_err(|e| format!("microphone: {e}"))?;
    let (capture, aec, errors) = (io.capture.clone(), io.aec.clone(), io.errors.clone());
    let in_s = match ics.sample_format() {
        SampleFormat::F32 => input_stream::<f32>(&in_dev, &ics, capture, errors, aec),
        SampleFormat::I16 => input_stream::<i16>(&in_dev, &ics, capture, errors, aec),
        SampleFormat::U16 => input_stream::<u16>(&in_dev, &ics, capture, errors, aec),
        f => Err(format!("microphone sample format {f:?} not supported")),
    }?;
    in_s.play().map_err(|e| format!("microphone: {e}"))?;
    // The speaker is read after the microphone runs: a Bluetooth headset changes its output rate when its mic opens.
    let out_dev = io.output.as_deref().and_then(|n| host.output_devices().ok().and_then(|d| find(d, n))).or_else(|| host.default_output_device()).ok_or("no speaker found")?;
    let ocs = out_dev.default_output_config().map_err(|e| format!("speaker: {e}"))?;
    let (playout, aec, errors) = (io.playout.clone(), io.aec.clone(), io.errors.clone());
    let out_s = match ocs.sample_format() {
        SampleFormat::F32 => output_stream::<f32>(&out_dev, &ocs, playout, errors, aec),
        SampleFormat::I16 => output_stream::<i16>(&out_dev, &ocs, playout, errors, aec),
        SampleFormat::U16 => output_stream::<u16>(&out_dev, &ocs, playout, errors, aec),
        f => Err(format!("speaker sample format {f:?} not supported")),
    }?;
    out_s.play().map_err(|e| format!("speaker: {e}"))?;
    let name = |d: &cpal::Device| d.description().map(|x| x.name().to_string()).unwrap_or_default();
    Ok(Open { input_name: name(&in_dev), output_name: name(&out_dev), _input: in_s, _output: out_s })
}

/// Open the named devices (None or an unknown name: the system default) and start both streams. The streams live
/// on their own thread because `cpal::Stream` cannot move between threads. When the system invalidates a stream
/// (sample rate change), both are reopened.
pub fn start(input: Option<&str>, output: Option<&str>, capture: SyncSender<Vec<f32>>, playout: Receiver<Vec<f32>>, aec: Option<Arc<Aec>>) -> Result<Running, String> {
    // The counters are per call, not per connection: a reconnect must not wipe what led to it.
    for n in [&GLITCHES, &MIC_DROPS, &PLAYOUT_GAPS, &SPEAKER_DROPS, &RESTARTS] { n.store(0, Relaxed); }
    let error: Arc<Mutex<Option<String>>> = Default::default();
    let status: Arc<Mutex<Status>> = Default::default();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let (control_tx, control_rx) = std::sync::mpsc::channel::<Control>();
    let mut io = Io { input: input.map(String::from), output: output.map(String::from), capture, playout: Arc::new(Mutex::new(playout)), aec, errors: Errors { slot: error.clone(), control: control_tx.clone() } };
    let shown = status.clone();
    let thread = std::thread::spawn(move || {
        let show = |o: &Open| *shown.lock().unwrap() = Status { input_name: o.input_name.clone(), output_name: o.output_name.clone(), warning: None };
        let mut streams = match open_retrying(&io) {
            Ok(o) => { show(&o); let _ = ready_tx.send(Ok(())); Some(o) }
            Err(e) => { let _ = ready_tx.send(Err(e)); return; }
        };
        let mut recent: VecDeque<Instant> = VecDeque::new();
        let mut next = control_rx.recv().ok();
        while let Some(first) = next {
            drop(streams.take());
            // Let the devices settle, then treat everything that arrived meanwhile as one change.
            std::thread::sleep(Duration::from_millis(500));
            let mut chosen = false;
            let mut stop = false;
            for c in std::iter::once(first).chain(control_rx.try_iter()) {
                match c {
                    Control::Stop => stop = true,
                    Control::Use(input, output) => { io.input = input; io.output = output; chosen = true; }
                    Control::Reopen => {}
                }
            }
            if stop { break; }
            RESTARTS.fetch_add(1, Relaxed);
            // Only reopenings the system forces count towards the limit, not the user's choices.
            if chosen { recent.clear(); } else { recent.push_back(Instant::now()); }
            while recent.front().is_some_and(|t| t.elapsed() > Duration::from_secs(30)) { recent.pop_front(); }
            if recent.len() > 5 { io.errors.slot.lock().unwrap().get_or_insert("audio device keeps failing".into()); break; }
            match open_retrying(&io) {
                Ok(o) => { show(&o); streams = Some(o); }
                // Stay in the call: the next device change or choice tries again.
                Err(e) => *shown.lock().unwrap() = Status { warning: Some(e), ..Default::default() },
            }
            next = control_rx.recv().ok();
        }
    });
    match ready_rx.recv().map_err(|_| "audio thread died".to_string())? {
        Ok(()) => Ok(Running { control: control_tx, thread: Some(thread), error, status }),
        Err(e) => { let _ = thread.join(); Err(e) }
    }
}

/// A Bluetooth headset that is switching modes can refuse the first attempts.
fn open_retrying(io: &Io) -> Result<Open, String> {
    let mut result = open(io);
    for _ in 0..2 {
        if result.is_ok() { break; }
        std::thread::sleep(Duration::from_millis(700));
        result = open(io);
    }
    result
}

/// Audio glitches the system reported (buffer under/overruns); the call goes on.
pub static GLITCHES: AtomicU64 = AtomicU64::new(0);
/// Microphone frames thrown away because the next stage fell behind, while connected and not muted.
pub static MIC_DROPS: AtomicU64 = AtomicU64::new(0);
/// Times the speaker ran out of audio.
pub static PLAYOUT_GAPS: AtomicU64 = AtomicU64::new(0);
/// Speaker frames thrown away because the device fell behind.
pub static SPEAKER_DROPS: AtomicU64 = AtomicU64::new(0);
/// Times the devices were reopened during the call; each one is at least half a second without audio.
pub static RESTARTS: AtomicU64 = AtomicU64::new(0);
/// Set by the session while the microphone is being sent.
pub static MIC_LIVE: AtomicBool = AtomicBool::new(false);

/// A microphone frame was lost. While nobody is listening that is no fault.
fn mic_drop() { if MIC_LIVE.load(Relaxed) { MIC_DROPS.fetch_add(1, Relaxed); } }

/// A stream error. Glitches are counted and ignored, an invalidated or unplugged device is reopened, anything else
/// (permission) ends the call.
fn report(errors: &Errors, what: &str, e: cpal::Error) {
    use cpal::ErrorKind::{DeviceChanged, RealtimeDenied, StreamInvalidated, DeviceNotAvailable, Xrun};
    if matches!(e.kind(), Xrun | DeviceChanged | RealtimeDenied) {
        GLITCHES.fetch_add(1, Relaxed);
    } else if matches!(e.kind(), StreamInvalidated | DeviceNotAvailable) {
        let _ = errors.control.send(Control::Reopen);
    } else {
        errors.slot.lock().unwrap().get_or_insert(format!("{what}: {e}"));
    }
}

/// Noise suppression runs on its own thread: the model is not `Send` and is too slow to load on an audio callback.
/// The thread ends when the returned sender is dropped with its stream.
fn cleanup_thread(out: SyncSender<Vec<f32>>) -> SyncSender<Vec<f32>> {
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<f32>>(8);
    std::thread::spawn(move || {
        let mut cleanup = Cleanup::new();
        while rx.try_recv().is_ok() {} // drop what queued while the model loaded, so it adds no delay
        while let Ok(mut f) = rx.recv() {
            cleanup.process(&mut f);
            if out.try_send(f).is_err() { mic_drop(); }
        }
    });
    tx
}

fn input_stream<T>(dev: &cpal::Device, cfg: &cpal::SupportedStreamConfig, tx: SyncSender<Vec<f32>>, err: Errors, aec: Option<Arc<Aec>>) -> Result<cpal::Stream, String>
where T: SizedSample + Send + 'static, f32: FromSample<T> {
    let mut chunker = CaptureChunker::new(cfg.sample_rate(), cfg.channels() as usize);
    let mut buf: Vec<f32> = vec![];
    let clean = cleanup_thread(tx);
    dev.build_input_stream(
        cfg.config(),
        move |data: &[T], _| {
            buf.clear();
            buf.extend(data.iter().map(|s| f32::from_sample(*s)));
            // Cleaned here, on the device thread, right where the microphone samples arrive.
            chunker.push(&buf, |mut f| { if let Some(a) = &aec { a.process_capture(&mut f); } if clean.try_send(f).is_err() { mic_drop(); } });
        },
        move |e| report(&err, "microphone", e),
        None,
    ).map_err(|e| format!("microphone: {e}"))
}

fn output_stream<T>(dev: &cpal::Device, cfg: &cpal::SupportedStreamConfig, rx: Arc<Mutex<Receiver<Vec<f32>>>>, err: Errors, aec: Option<Arc<Aec>>) -> Result<cpal::Stream, String>
where T: SizedSample + FromSample<f32> + Send + 'static {
    let mut feeder = PlayoutFeeder::new(cfg.sample_rate(), cfg.channels() as usize);
    feeder.set_aec(aec);
    let mut buf: Vec<f32> = vec![];
    dev.build_output_stream(
        cfg.config(),
        move |data: &mut [T], _| {
            buf.clear();
            buf.resize(data.len(), 0.0);
            let rx = rx.try_lock().ok(); // never contended: one output stream at a time
            feeder.fill(&mut buf, || rx.as_ref().and_then(|r| r.try_recv().ok()));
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
    fn running_out_of_audio_is_a_gap_but_waiting_for_the_first_frame_is_not() {
        let mut f = PlayoutFeeder::new(48_000, 1);
        let mut out = vec![0.0f32; FRAME / 2];
        f.fill(&mut out, || None);
        assert_eq!(f.gaps, 0);
        let mut one = Some(vec![0.1; FRAME]);
        f.fill(&mut out, || one.take());
        assert_eq!(f.gaps, 0);
        // The rest of the frame plays and runs out (one gap), then a long silence is still that gap.
        for _ in 0..10 { f.fill(&mut out, || None); }
        assert_eq!(f.gaps, 1);
        // A little audio that runs out again is another one.
        let mut bit = Some(vec![0.1; FRAME / 4]);
        f.fill(&mut out, || bit.take());
        assert_eq!(f.gaps, 2);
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
    fn amplify_is_louder_and_never_clips() {
        assert_eq!(amplify(0.5, 1.0), 0.5);
        assert_eq!(amplify(0.1, 3.0), 0.1 * 3.0);
        assert!(amplify(1.3, 1.0) <= 1.0);
        assert!(amplify(0.9, 4.0) <= 1.0 && amplify(-0.9, 4.0) >= -1.0);
        assert!(amplify(0.4, 3.0) > amplify(0.3, 3.0));
    }

    /// Needs real hardware: `cargo test -p client real_devices -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn real_devices_keep_running() {
        let (cap_tx, cap_rx) = std::sync::mpsc::sync_channel(8);
        let (_play_tx, play_rx) = std::sync::mpsc::sync_channel(4);
        let r = start(None, None, cap_tx, play_rx, None).unwrap();
        let until = Instant::now() + Duration::from_secs(8);
        let (mut frames, mut late) = (0, 0);
        while Instant::now() < until {
            if cap_rx.recv_timeout(Duration::from_millis(100)).is_ok() {
                frames += 1;
                if until - Instant::now() < Duration::from_secs(3) { late += 1; }
            }
        }
        eprintln!("mic {} speaker {} frames {frames}, in last 3 s {late}", r.status().input_name, r.status().output_name);
        assert_eq!(*r.error.lock().unwrap(), None);
        assert!(late > 100, "capture stopped");
    }

    /// Needs real hardware; plays a quiet tone. The speaker must keep taking frames from the queue.
    #[test]
    #[ignore]
    fn real_speaker_takes_audio() {
        let (cap_tx, _cap_rx) = std::sync::mpsc::sync_channel(8);
        let (play_tx, play_rx) = std::sync::mpsc::sync_channel(4);
        let out = std::env::var("OUT_DEVICE").ok();
        let inp = std::env::var("IN_DEVICE").ok();
        let r = start(inp.as_deref(), out.as_deref(), cap_tx, play_rx, None).unwrap();
        let began = Instant::now();
        let mut per_second = [0u32; 6];
        let mut n = 0;
        while began.elapsed() < Duration::from_secs(6) {
            let f: Vec<f32> = sine(440.0, 48_000, FRAME, n).iter().map(|x| x * 0.2).collect();
            if play_tx.try_send(f).is_ok() { n += FRAME; per_second[began.elapsed().as_secs().min(5) as usize] += 1; }
            std::thread::sleep(Duration::from_millis(2));
        }
        eprintln!("mic {} speaker {} frames taken per second {per_second:?}", r.status().input_name, r.status().output_name);
        assert_eq!(*r.error.lock().unwrap(), None);
        assert!(per_second[5] > 40, "speaker stopped taking audio");
    }

    /// Needs real hardware: every listed microphone in turn, within one call, must deliver audio.
    #[test]
    #[ignore]
    fn real_switching_keeps_capturing() {
        let (cap_tx, cap_rx) = std::sync::mpsc::sync_channel(8);
        let (_play_tx, play_rx) = std::sync::mpsc::sync_channel(4);
        let r = start(None, None, cap_tx, play_rx, None).unwrap();
        for mic in list_devices().inputs.iter().filter(|n| !n.contains("iPhone")) {
            r.switch(Some(mic), None);
            std::thread::sleep(Duration::from_secs(4));
            while cap_rx.try_recv().is_ok() {}
            let got = (0..50).filter(|_| cap_rx.recv_timeout(Duration::from_millis(100)).is_ok()).count();
            let st = r.status();
            eprintln!("asked {mic}: mic {} speaker {} frames {got}/50 {:?}", st.input_name, st.output_name, st.warning);
            assert_eq!(&st.input_name, mic);
            assert!(got > 40);
        }
        assert_eq!(*r.error.lock().unwrap(), None);
    }

    #[test]
    fn device_listing_does_not_panic() {
        let l = list_devices();
        eprintln!("inputs {:?} outputs {:?}", l.inputs, l.outputs);
    }
}
