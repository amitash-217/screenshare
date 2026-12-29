//! Voice path without devices: Opus encode, per-sender decode + jitter buffer, mixing. Devices (3d) and the
//! network session plug in at the edges: 20 ms frames of mono f32 at 48 kHz in, the same out.
pub mod aec;
pub mod cleanup;
pub mod device;
pub mod jitter;
pub mod resample;

use std::collections::HashMap;
use std::hash::Hash;

use jitter::{JbStats, JitterBuffer, Pop};

pub const SAMPLE_RATE: u32 = 48_000;
/// Samples in one 20 ms frame.
pub const FRAME: usize = 960;

pub struct VoiceEncoder { enc: opus::Encoder, out: Vec<u8> }

impl VoiceEncoder {
    pub fn new() -> Result<Self, String> {
        let mut enc = opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip).map_err(|e| e.to_string())?;
        enc.set_bitrate(opus::Bitrate::Bits(32_000)).map_err(|e| e.to_string())?;
        // In-band FEC lets the receiver rebuild a single lost frame from the next packet.
        enc.set_inband_fec(true).map_err(|e| e.to_string())?;
        enc.set_packet_loss_perc(10).map_err(|e| e.to_string())?;
        Ok(Self { enc, out: vec![0u8; 400] })
    }

    pub fn encode(&mut self, pcm: &[f32]) -> Result<Vec<u8>, String> {
        assert_eq!(pcm.len(), FRAME);
        let n = self.enc.encode_float(pcm, &mut self.out).map_err(|e| e.to_string())?;
        Ok(self.out[..n].to_vec())
    }
}

struct Source { dec: opus::Decoder, jb: JitterBuffer }

/// Incoming voice: one decoder and jitter buffer per sender (`K` identifies the sender, e.g. the media id).
pub struct VoiceReceiver<K> { sources: HashMap<K, Source>, pcm: Vec<f32> }

impl<K: Hash + Eq + Copy> Default for VoiceReceiver<K> { fn default() -> Self { Self::new() } }

impl<K: Hash + Eq + Copy> VoiceReceiver<K> {
    pub fn new() -> Self { Self { sources: HashMap::new(), pcm: vec![0.0; FRAME] } }

    pub fn push(&mut self, key: K, seq: u64, payload: Vec<u8>) {
        let s = self.sources.entry(key).or_insert_with(|| Source {
            dec: opus::Decoder::new(SAMPLE_RATE, opus::Channels::Mono).expect("opus decoder"),
            jb: JitterBuffer::new(),
        });
        s.jb.push(seq, payload);
    }

    /// The next 20 ms of everyone mixed. Call exactly once per playout tick. Silence when nobody is talking.
    /// Several voices can add up to more than 1.0; the playout volume stage rounds that off.
    pub fn next_frame(&mut self) -> Vec<f32> {
        let mut mix = vec![0.0f32; FRAME];
        for s in self.sources.values_mut() {
            let r = match s.jb.pop() {
                Pop::Buffering => continue,
                Pop::Frame(p) => s.dec.decode_float(&p, &mut self.pcm, false),
                Pop::Recover(next) => s.dec.decode_float(&next, &mut self.pcm, true),
                Pop::Conceal => s.dec.decode_float(&[], &mut self.pcm, false),
            };
            if r.is_ok() { for (m, x) in mix.iter_mut().zip(&self.pcm) { *m += x; } }
        }
        mix
    }

    /// Counters summed over all senders; `target` is the largest current target.
    pub fn stats(&self) -> JbStats {
        let mut t = JbStats::default();
        for s in self.sources.values() {
            let x = s.jb.stats;
            t.received += x.received; t.late += x.late; t.dropped_overflow += x.dropped_overflow;
            t.concealed += x.concealed; t.recovered += x.recovered; t.rebuffers += x.rebuffers;
            t.target = t.target.max(x.target);
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn tone(hz: f32, start: usize) -> Vec<f32> {
        (0..FRAME).map(|i| 0.3 * (2.0 * std::f32::consts::PI * hz * (start + i) as f32 / SAMPLE_RATE as f32).sin()).collect()
    }

    pub fn freq(pcm: &[f32]) -> f32 {
        let c = pcm.windows(2).filter(|w| (w[0] >= 0.0) != (w[1] >= 0.0)).count() as f32;
        c / 2.0 / (pcm.len() as f32 / SAMPLE_RATE as f32)
    }

    #[test]
    fn tone_survives_encode_jitter_buffer_decode_and_two_senders_mix() {
        let (mut e1, mut e2) = (VoiceEncoder::new().unwrap(), VoiceEncoder::new().unwrap());
        let mut rx = VoiceReceiver::<u8>::new();
        let mut one = vec![];
        let mut mixed = vec![];
        for n in 0..100usize {
            rx.push(1, n as u64, e1.encode(&tone(440.0, n * FRAME)).unwrap());
            let f = rx.next_frame();
            one.extend(f);
        }
        assert!((freq(&one[FRAME * 10..]) - 440.0).abs() < 15.0);
        for n in 0..100usize {
            rx.push(1, 100 + n as u64, e1.encode(&tone(440.0, (100 + n) * FRAME)).unwrap());
            rx.push(2, n as u64, e2.encode(&tone(880.0, n * FRAME)).unwrap());
            mixed.extend(rx.next_frame());
        }
        let rms = (mixed.iter().map(|x| x * x).sum::<f32>() / mixed.len() as f32).sqrt();
        assert!(rms > 0.15 && mixed.iter().all(|x| x.abs() <= 1.0), "rms {rms}");
    }

    #[test]
    fn loss_is_concealed_without_silence_gaps() {
        let mut e = VoiceEncoder::new().unwrap();
        let mut rx = VoiceReceiver::<u8>::new();
        let mut out = vec![];
        for n in 0..200usize {
            let pkt = e.encode(&tone(440.0, n * FRAME)).unwrap();
            if n % 10 != 5 { rx.push(1, n as u64, pkt); } // every tenth packet lost
            out.push(rx.next_frame());
        }
        let st = rx.stats();
        assert!(st.recovered >= 15, "{st:?}");
        // After start-up no played frame is silent.
        let quiet = out[20..].iter().filter(|f| (f.iter().map(|x| x * x).sum::<f32>() / FRAME as f32) < 1e-4).count();
        assert_eq!(quiet, 0, "{st:?}");
    }
}
