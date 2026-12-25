//! The Microsoft decoder holds pictures back to reorder them (5 at our share size) unless the sequence parameter set
//! says there is nothing to reorder. Our streams have no B frames, but the Mac encoder does not say so, so the
//! statement is added here (VUI `max_num_reorder_frames = 0`), before decoding.

struct Reader<'a> { data: &'a [u8], at: usize }

impl Reader<'_> {
    fn bit(&mut self) -> Option<u32> {
        let byte = self.data.get(self.at / 8)?;
        let b = (byte >> (7 - self.at % 8)) & 1;
        self.at += 1;
        Some(b as u32)
    }

    fn bits(&mut self, n: u32) -> Option<u32> { (0..n).try_fold(0, |v, _| Some(v << 1 | self.bit()?)) }

    /// Unsigned Exp-Golomb; signed values have the same length, which is all that skipping them needs.
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.bit()? == 0 { zeros += 1; if zeros > 31 { return None; } }
        Some((1u32 << zeros) - 1 + self.bits(zeros)?)
    }

    /// Skips `hrd_parameters`.
    fn hrd(&mut self) -> Option<()> {
        let count = self.ue()?.min(31);
        self.bits(8)?;
        for _ in 0..=count { self.ue()?; self.ue()?; self.bit()?; }
        self.bits(20)?;
        Some(())
    }
}

/// Rewrite one SPS (the bytes after the NAL header, escapes removed). None: not understood, keep the original.
fn rewrite(rbsp: &[u8]) -> Option<Vec<u8>> {
    let mut r = Reader { data: rbsp, at: 0 };
    // Baseline, Main and Extended only: the High profiles have more fields, and our streams are Constrained Baseline.
    if !matches!(r.bits(8)?, 66 | 77 | 88) { return None; }
    r.bits(16)?; // constraint flags, level
    r.ue()?; // sps id
    r.ue()?; // log2_max_frame_num
    match r.ue()? {
        0 => { r.ue()?; }
        1 => { r.bit()?; r.ue()?; r.ue()?; for _ in 0..r.ue()?.min(256) { r.ue()?; } }
        _ => {}
    }
    let reference_frames = r.ue()?;
    r.bit()?; // gaps allowed
    r.ue()?; // width
    r.ue()?; // height
    if r.bit()? == 0 { r.bit()?; } // frame_mbs_only, mbaff
    r.bit()?; // direct 8x8
    if r.bit()? == 1 { for _ in 0..4 { r.ue()?; } } // cropping

    // `keep` bits of the original are copied; what follows is written new.
    let vui_flag_at = r.at;
    let (keep, add_empty_vui) = if r.bit()? == 0 {
        (vui_flag_at, true)
    } else {
        if r.bit()? == 1 && r.bits(8)? == 255 { r.bits(32)?; } // aspect ratio
        if r.bit()? == 1 { r.bit()?; } // overscan
        if r.bit()? == 1 { r.bits(4)?; if r.bit()? == 1 { r.bits(24)?; } } // video signal, colour
        if r.bit()? == 1 { r.ue()?; r.ue()?; } // chroma location
        if r.bit()? == 1 { r.bits(32)?; r.bits(32)?; r.bit()?; } // timing
        let nal_hrd = r.bit()?;
        if nal_hrd == 1 { r.hrd()?; }
        let vcl_hrd = r.bit()?;
        if vcl_hrd == 1 { r.hrd()?; }
        if nal_hrd == 1 || vcl_hrd == 1 { r.bit()?; } // low delay
        r.bit()?; // pic_struct
        (r.at, false)
    };

    let mut bits: Vec<u8> = (0..keep).map(|i| (rbsp[i / 8] >> (7 - i % 8)) & 1).collect();
    let put = |bits: &mut Vec<u8>, v: u32, n: u32| bits.extend((0..n).rev().map(|i| ((v >> i) & 1) as u8));
    let ue = |bits: &mut Vec<u8>, v: u32| { let n = 32 - (v + 1).leading_zeros(); put(bits, 0, n - 1); put(bits, v + 1, n); };
    if add_empty_vui { put(&mut bits, 1, 1); put(&mut bits, 0, 8); } // vui present, its eight optional parts absent
    put(&mut bits, 1, 1); // bitstream_restriction
    put(&mut bits, 1, 1); // motion vectors over picture boundaries
    for v in [2, 1, 16, 16, 0, reference_frames] { ue(&mut bits, v); } // ..., reorder 0, buffering = references
    put(&mut bits, 1, 1); // stop bit
    Some(bits.chunks(8).map(|c| c.iter().enumerate().fold(0, |b, (i, &x)| b | x << (7 - i))).collect())
}

fn unescape(d: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(d.len());
    for &b in d {
        if b == 3 && out.ends_with(&[0, 0]) { continue; }
        out.push(b);
    }
    out
}

fn escape(d: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(d.len() + 4);
    for &b in d {
        if b <= 3 && out.ends_with(&[0, 0]) { out.push(3); }
        out.push(b);
    }
    out
}

/// The Annex B access unit with every SPS in it rewritten; anything else is unchanged.
pub fn without_reordering(au: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(au.len() + 16);
    let (mut done, mut i) = (0, 0);
    while i + 3 < au.len() {
        if au[i..i + 3] != [0, 0, 1] { i += 1; continue; }
        let header = i + 3;
        i = header;
        if au[header] & 0x1f != 7 { continue; }
        // The SPS ends before the next start code, without that code's leading zeros.
        let mut end = au[header..].windows(3).position(|w| w == [0, 0, 1]).map_or(au.len(), |p| header + p);
        while end > header + 1 && au[end - 1] == 0 { end -= 1; }
        if let Some(new) = rewrite(&unescape(&au[header + 1..end])) {
            out.extend_from_slice(&au[done..=header]);
            out.extend(escape(&new));
            done = end;
        }
        i = end;
    }
    out.extend_from_slice(&au[done..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIP: &[u8] = include_bytes!("../testdata/mac-1512x982.annexb");

    #[test]
    fn the_mac_header_is_rewritten_once_and_stays_that_way() {
        let new = without_reordering(CLIP);
        assert_ne!(new, CLIP);
        assert!(new.len() > CLIP.len() && new.len() < CLIP.len() + 16);
        // Rewriting what already says it changes nothing.
        assert_eq!(without_reordering(&new), new);
    }

    #[test]
    fn data_without_an_sps_is_untouched() {
        let slice = [0, 0, 0, 1, 0x41, 0x9a, 0, 0, 3, 0, 0x22];
        assert_eq!(without_reordering(&slice), slice);
        assert_eq!(without_reordering(&[0, 0, 1]), [0, 0, 1]);
        // A broken SPS is left alone.
        assert_eq!(without_reordering(&[0, 0, 1, 0x67, 66]), [0, 0, 1, 0x67, 66]);
    }

    /// Writes the rewritten clip for checking with an independent parser: `OUT=x.h264 cargo test -p winvideo dump -- --ignored`.
    #[test]
    #[ignore]
    fn dump_rewritten_clip() { std::fs::write(std::env::var("OUT").expect("OUT"), without_reordering(CLIP)).unwrap(); }
}
