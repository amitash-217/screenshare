//! Video types shared by all platforms, plus an H.264 conformance analyzer for the plan's encoder rules:
//! Constrained Baseline, no B-frames, SPS and PPS in band before every IDR, IDR at a bounded interval.

#[cfg(target_os = "macos")]
pub mod vt_encoder;
#[cfg(target_os = "macos")]
pub mod capture;
#[cfg(target_os = "macos")]
pub mod vt_decoder;

/// One encoded access unit in Annex B form (start codes). Keyframes carry SPS and PPS in front of the IDR.
#[derive(Debug, Clone)]
pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub pts_ms: i64,
}

/// Split an Annex B buffer into NAL units (without start codes).
pub fn split_nals(d: &[u8]) -> Vec<&[u8]> {
    let mut starts = vec![];
    let mut i = 0;
    while i + 3 <= d.len() {
        if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = vec![];
    for (k, &s) in starts.iter().enumerate() {
        let mut e = if k + 1 < starts.len() { starts[k + 1] - 3 } else { d.len() };
        while e > s && d[e - 1] == 0 { e -= 1; } // trailing zero of a 4-byte start code
        out.push(&d[s..e]);
    }
    out
}

struct Bits<'a> { d: &'a [u8], pos: usize }
impl<'a> Bits<'a> {
    fn bit(&mut self) -> Option<u32> {
        let byte = *self.d.get(self.pos / 8)?;
        let b = (byte >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        Some(b as u32)
    }
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 { zeros += 1; if zeros > 31 { return None; } }
        let mut v = 0u32;
        for _ in 0..zeros { v = (v << 1) | self.bit()?; }
        Some((1u32 << zeros) - 1 + v)
    }
}

#[derive(Debug, Default, Clone)]
pub struct Conformance {
    pub profile_idc: u8,
    pub constraint_flags: u8,
    pub level_idc: u8,
    pub frames: usize,
    pub idr_frames: usize,
    pub idr_with_sps_pps: usize,
    pub b_slices: usize,
    /// Largest gap between IDR frames, in frames.
    pub max_idr_gap: usize,
    pub errors: Vec<String>,
}

impl Conformance {
    /// profile-level-id as in SDP: profile_idc, constraint flags, level_idc.
    pub fn profile_level_id(&self) -> u32 {
        (self.profile_idc as u32) << 16 | (self.constraint_flags as u32) << 8 | self.level_idc as u32
    }
    pub fn constrained_baseline(&self) -> bool {
        self.profile_idc == 66 && self.constraint_flags & 0x40 != 0
    }
}

/// Analyze a sequence of access units (one `EncodedFrame.data` per frame).
pub fn analyze<'a>(frames: impl IntoIterator<Item = &'a [u8]>) -> Conformance {
    let mut c = Conformance::default();
    let mut since_idr = 0usize;
    let mut seen_sps = false;
    for au in frames {
        c.frames += 1;
        since_idr += 1;
        let (mut sps, mut pps, mut idr) = (false, false, false);
        for nal in split_nals(au) {
            let Some(&h) = nal.first() else { continue };
            match h & 0x1f {
                7 => {
                    sps = true;
                    if nal.len() >= 4 {
                        let (p, f, l) = (nal[1], nal[2], nal[3]);
                        if !seen_sps { c.profile_idc = p; c.constraint_flags = f; c.level_idc = l; seen_sps = true; }
                        else if (p, f, l) != (c.profile_idc, c.constraint_flags, c.level_idc) { c.errors.push("SPS changed mid-stream".into()); }
                    }
                }
                8 => pps = true,
                5 | 1 => {
                    if h & 0x1f == 5 { idr = true; }
                    let mut b = Bits { d: &nal[1..], pos: 0 };
                    let (_first_mb, slice_type) = (b.ue(), b.ue());
                    if let Some(t) = slice_type { if t % 5 == 1 { c.b_slices += 1; } }
                }
                _ => {}
            }
        }
        if idr {
            c.idr_frames += 1;
            if sps && pps { c.idr_with_sps_pps += 1; } else { c.errors.push(format!("IDR at frame {} without SPS+PPS in band", c.frames - 1)); }
            if c.idr_frames > 1 { c.max_idr_gap = c.max_idr_gap.max(since_idr); }
            since_idr = 0;
        }
    }
    if !c.constrained_baseline() { c.errors.push(format!("not Constrained Baseline: profile_idc={} constraint_flags={:#04x}", c.profile_idc, c.constraint_flags)); }
    if c.b_slices > 0 { c.errors.push(format!("{} B slices", c.b_slices)); }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn au(sps: bool, idr: bool) -> Vec<u8> {
        let mut v = vec![];
        if sps {
            v.extend([0, 0, 0, 1, 0x67, 66, 0xC0, 42, 0xAA]); // SPS: Constrained Baseline level 4.2
            v.extend([0, 0, 0, 1, 0x68, 0xCE, 0x3C, 0x80]); // PPS
        }
        // slice header: first_mb ue=0 -> bit '1'; slice_type ue=7 (I, all) -> 0001000; padded
        v.extend([0, 0, 0, 1, if idr { 0x65 } else { 0x41 }, 0b1000_1000, 0x80]);
        v
    }

    #[test]
    fn conformant_stream() {
        let frames = vec![au(true, true), au(false, false), au(false, false), au(true, true)];
        let c = analyze(frames.iter().map(|f| &f[..]));
        assert!(c.errors.is_empty(), "{:?}", c.errors);
        assert_eq!(c.profile_level_id(), 0x42C02A);
        assert_eq!((c.idr_frames, c.idr_with_sps_pps, c.max_idr_gap), (2, 2, 3));
    }

    #[test]
    fn flags_idr_without_parameter_sets_and_b_slices() {
        let mut bad = au(false, true);
        let c = analyze([&au(true, true)[..], &bad[..]]);
        assert!(c.errors.iter().any(|e| e.contains("without SPS+PPS")));
        // slice_type ue=6 (B) -> 00111 => bits 0b1_00111_00
        bad = vec![0, 0, 0, 1, 0x41, 0b1001_1100];
        let c = analyze([&au(true, true)[..], &bad[..]]);
        assert_eq!(c.b_slices, 1);
    }
}
