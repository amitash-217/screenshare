//! Jitter buffer for one incoming Opus stream. Packets arrive out of order and with gaps; `pop` is called once
//! per 20 ms by the playout clock and says what to decode. Pure logic: no clocks, no codec.
use std::collections::BTreeMap;

/// Frames held before playout starts (40 ms), and the cap the target can grow to (200 ms).
pub const MIN_TARGET: usize = 2;
pub const MAX_TARGET: usize = 10;
/// A gap larger than this many frames is not waited for: playout jumps to the oldest packet held.
const MAX_GAP: u64 = 8;
/// Pops with no loss, late packet or underrun before the target shrinks by one frame (10 s).
const QUIET_POPS_TO_SHRINK: u32 = 500;
/// Consecutive empty pops before the buffer goes back to filling (after concealing the first two).
const EMPTY_RUN_REBUFFER: u32 = 3;

#[derive(Debug, PartialEq, Eq)]
pub enum Pop {
    /// Not enough packets yet (or the stream stopped): play silence.
    Buffering,
    /// Decode this packet normally.
    Frame(Vec<u8>),
    /// The expected packet is missing but the next one is here: decode that one with `fec = true` to get the lost frame.
    Recover(Vec<u8>),
    /// Missing and nothing to recover from: let the decoder conceal (decode an empty packet).
    Conceal,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct JbStats {
    pub received: u64,
    pub late: u64,
    pub dropped_overflow: u64,
    pub concealed: u64,
    pub recovered: u64,
    pub rebuffers: u64,
    pub target: usize,
}

pub struct JitterBuffer {
    buf: BTreeMap<u64, Vec<u8>>,
    next: Option<u64>,
    primed: bool,
    target: usize,
    empty_run: u32,
    quiet_pops: u32,
    /// After a bigger target is chosen, wait until the buffer holds that many packets again before playing on.
    hold: bool,
    hold_pops: u32,
    grew_for_hold: bool,
    pub stats: JbStats,
}

impl Default for JitterBuffer { fn default() -> Self { Self::new() } }

impl JitterBuffer {
    pub fn new() -> Self {
        Self { buf: BTreeMap::new(), next: None, primed: false, target: MIN_TARGET, empty_run: 0, quiet_pops: 0, hold: false, hold_pops: 0, grew_for_hold: false, stats: JbStats { target: MIN_TARGET, ..Default::default() } }
    }

    fn grow(&mut self) {
        self.quiet_pops = 0;
        self.target = (self.target + 1).min(MAX_TARGET);
        self.stats.target = self.target;
    }

    pub fn push(&mut self, seq: u64, payload: Vec<u8>) {
        self.stats.received += 1;
        if self.next.is_some_and(|n| seq < n) {
            // Its slot was already played (concealed or skipped). Too slow: wait longer next time.
            self.stats.late += 1;
            if self.primed { self.grow(); }
            return;
        }
        self.buf.insert(seq, payload);
        // Sender clock faster than ours (or a burst): drop the oldest rather than let delay grow.
        while self.buf.len() > self.target + 4 {
            let k = *self.buf.keys().next().unwrap();
            self.buf.remove(&k);
            self.stats.dropped_overflow += 1;
            if self.next.is_some_and(|n| k >= n) { self.next = self.buf.keys().next().copied(); }
        }
    }

    pub fn pop(&mut self) -> Pop {
        if !self.primed {
            if self.buf.len() < self.target { return Pop::Buffering; }
            self.primed = true;
            self.next = self.buf.keys().next().copied();
            self.empty_run = 0;
        }
        if self.hold {
            self.hold_pops += 1;
            if self.buf.len() >= self.target || self.hold_pops > 2 * self.target as u32 + 5 {
                self.hold = false;
                // The packet we waited for never came although later ones did: it was lost, not late. Undo the growth.
                if self.grew_for_hold && !self.next.is_some_and(|n| self.buf.contains_key(&n)) && self.target > MIN_TARGET {
                    self.target -= 1;
                    self.stats.target = self.target;
                }
                self.grew_for_hold = false;
            } else {
                // Packets are arriving: keep waiting. Only an empty buffer counts towards "stream stopped".
                if self.buf.is_empty() { self.empty_run += 1; } else { self.empty_run = 0; }
                if self.empty_run >= EMPTY_RUN_REBUFFER { return self.rebuffer(); }
                self.stats.concealed += 1;
                return Pop::Conceal;
            }
        }
        let mut n = self.next.expect("primed implies next");
        if let Some(&first) = self.buf.keys().next() {
            if first > n + MAX_GAP { n = first; }
        }
        if let Some(p) = self.buf.remove(&n) {
            self.next = Some(n + 1);
            self.empty_run = 0;
            self.quiet_pops += 1;
            if self.quiet_pops >= QUIET_POPS_TO_SHRINK && self.target > MIN_TARGET {
                self.target -= 1;
                self.stats.target = self.target;
                self.quiet_pops = 0;
                // Delay only shrinks by playing less: skip one packet if more than the target is waiting.
                if self.buf.len() > self.target {
                    let k = *self.buf.keys().next().unwrap();
                    self.buf.remove(&k);
                    self.next = self.buf.keys().next().copied();
                }
            }
            return Pop::Frame(p);
        }
        // Packet n is not here.
        self.quiet_pops = 0;
        if self.buf.is_empty() {
            // Ran dry: the packet may just be late. Wait for it (and a deeper buffer) instead of skipping its slot.
            self.empty_run += 1;
            if self.empty_run == 1 { self.grow(); self.hold = true; self.hold_pops = 0; self.grew_for_hold = true; }
            if self.empty_run >= EMPTY_RUN_REBUFFER { return self.rebuffer(); }
            self.stats.concealed += 1;
            return Pop::Conceal;
        }
        self.next = Some(n + 1);
        self.empty_run = 0;
        if let Some(p) = self.buf.get(&(n + 1)) {
            self.stats.recovered += 1;
            return Pop::Recover(p.clone());
        }
        self.stats.concealed += 1;
        Pop::Conceal
    }

    /// Stream stopped (muted, or a long outage): fill again and start from whatever arrives next.
    fn rebuffer(&mut self) -> Pop {
        self.primed = false;
        self.hold = false;
        self.next = None;
        self.empty_run = 0;
        self.stats.rebuffers += 1;
        Pop::Buffering
    }

    pub fn target(&self) -> usize { self.target }
    pub fn len(&self) -> usize { self.buf.len() }
    pub fn is_empty(&self) -> bool { self.buf.is_empty() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(n: u64) -> Vec<u8> { vec![n as u8] }

    #[test]
    fn waits_for_target_then_plays_in_order() {
        let mut j = JitterBuffer::new();
        assert_eq!(j.pop(), Pop::Buffering);
        j.push(10, p(10));
        assert_eq!(j.pop(), Pop::Buffering);
        j.push(11, p(11));
        assert_eq!(j.pop(), Pop::Frame(p(10)));
        assert_eq!(j.pop(), Pop::Frame(p(11)));
    }

    #[test]
    fn reorders_within_the_window() {
        let mut j = JitterBuffer::new();
        j.push(2, p(2));
        j.push(1, p(1));
        j.push(3, p(3));
        assert_eq!(j.pop(), Pop::Frame(p(1)));
        assert_eq!(j.pop(), Pop::Frame(p(2)));
        assert_eq!(j.pop(), Pop::Frame(p(3)));
    }

    #[test]
    fn single_loss_is_recovered_from_the_next_packet() {
        let mut j = JitterBuffer::new();
        for s in [1, 3, 4] { j.push(s, p(s)); }
        assert_eq!(j.pop(), Pop::Frame(p(1)));
        assert_eq!(j.pop(), Pop::Recover(p(3)));
        assert_eq!(j.pop(), Pop::Frame(p(3)));
        assert_eq!(j.stats.recovered, 1);
    }

    #[test]
    fn double_loss_conceals_then_recovers() {
        let mut j = JitterBuffer::new();
        for s in [1, 4, 5] { j.push(s, p(s)); }
        assert_eq!(j.pop(), Pop::Frame(p(1)));
        assert_eq!(j.pop(), Pop::Conceal); // 2
        assert_eq!(j.pop(), Pop::Recover(p(4))); // 3
        assert_eq!(j.pop(), Pop::Frame(p(4)));
    }

    #[test]
    fn late_packet_is_dropped_and_target_grows() {
        let mut j = JitterBuffer::new();
        for s in [1, 3, 4] { j.push(s, p(s)); }
        j.pop(); j.pop(); // 1, then 2 recovered
        let t = j.target();
        j.push(2, p(2));
        assert_eq!(j.stats.late, 1);
        assert_eq!(j.target(), t + 1);
        assert_eq!(j.pop(), Pop::Frame(p(3)));
    }

    #[test]
    fn stopped_stream_goes_back_to_buffering_and_resumes() {
        let mut j = JitterBuffer::new();
        for s in [1, 2] { j.push(s, p(s)); }
        j.pop(); j.pop();
        assert_eq!(j.pop(), Pop::Conceal);
        assert_eq!(j.pop(), Pop::Conceal);
        assert_eq!(j.pop(), Pop::Buffering);
        assert_eq!(j.stats.rebuffers, 1);
        // Sender resumes with a much higher sequence number: accepted, no stale state.
        for s in [500, 501, 502] { j.push(s, p(s)); }
        for _ in 0..3 { if let Pop::Frame(f) = j.pop() { assert_eq!(f, p(500)); return; } }
        panic!("did not resume");
    }

    #[test]
    fn overflow_drops_oldest_and_keeps_going() {
        let mut j = JitterBuffer::new();
        for s in 0..20 { j.push(s, p(s)); }
        assert!(j.len() <= j.target() + 4);
        assert!(j.stats.dropped_overflow >= 10);
        match j.pop() { Pop::Frame(f) => assert!(f[0] >= 10), o => panic!("{o:?}") }
    }

    #[test]
    fn target_shrinks_after_a_quiet_stretch() {
        let mut j = JitterBuffer::new();
        j.push(0, p(0)); j.push(1, p(1));
        j.pop(); // primed
        j.grow(); j.grow();
        assert_eq!(j.target(), MIN_TARGET + 2);
        let mut seq = 2;
        for _ in 0..(QUIET_POPS_TO_SHRINK + 5) {
            j.push(seq, p(seq)); j.push(seq + 1, p(seq + 1)); j.push(seq + 2, p(seq + 2));
            seq += 3;
            for _ in 0..3 { j.pop(); }
        }
        assert!(j.target() < MIN_TARGET + 2);
    }

    /// Network simulation: 20 ms packets, random delay 0 to 60 ms, 5% loss; playout on a fixed 20 ms clock.
    #[test]
    fn simulated_jittery_lossy_stream_plays_almost_every_frame() {
        let mut rng = 12345u64;
        let mut rand = move || { rng ^= rng << 13; rng ^= rng >> 7; rng ^= rng << 17; (rng >> 11) as f64 / (1u64 << 53) as f64 };
        let frames = 3000u64; // 60 s
        let mut arrivals: Vec<(u64, u64)> = vec![]; // (arrive_ms, seq)
        for s in 0..frames {
            if rand() < 0.05 { continue; }
            arrivals.push((s * 20 + (rand() * 60.0) as u64, s));
        }
        arrivals.sort();
        let mut j = JitterBuffer::new();
        let (mut i, mut played, mut buffering) = (0, 0u64, 0u64);
        for tick in 0..frames + 10 {
            let now = tick * 20;
            while i < arrivals.len() && arrivals[i].0 <= now { j.push(arrivals[i].1, p(arrivals[i].1)); i += 1; }
            match j.pop() { Pop::Buffering => buffering += 1, _ => played += 1 }
        }
        assert!(played as f64 > frames as f64 * 0.97, "played {played}, buffering {buffering}, {:?}", j.stats);
        assert!(j.stats.recovered + j.stats.concealed > 0);
        assert!(j.target() <= 6, "target ran away: {:?}", j.stats);
    }
}
