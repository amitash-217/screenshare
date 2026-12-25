//! Check an Annex B H.264 file against the plan's encoder rules (any OS).
//! h264check FILE [--max-idr-gap-frames N]
//! Rules: Constrained Baseline, no B slices, SPS+PPS in front of every IDR, IDR gap within the limit.
use client::video::{analyze, split_nals};

/// Split a stream into access units: a new unit starts at a parameter set, or at a slice with first_mb == 0.
fn access_units(d: &[u8]) -> Vec<Vec<u8>> {
    let mut aus: Vec<Vec<u8>> = vec![];
    let mut cur: Vec<u8> = vec![];
    let mut cur_has_slice = false;
    for nal in split_nals(d) {
        let Some(&h) = nal.first() else { continue };
        let t = h & 0x1f;
        let is_slice = t == 1 || t == 5;
        let first_mb_zero = is_slice && nal.get(1).is_some_and(|b| b & 0x80 != 0);
        let starts_new = cur_has_slice && (t == 7 || t == 8 || t == 9 || first_mb_zero);
        if starts_new {
            aus.push(std::mem::take(&mut cur));
            cur_has_slice = false;
        }
        cur.extend_from_slice(&[0, 0, 0, 1]);
        cur.extend_from_slice(nal);
        if is_slice { cur_has_slice = true; }
    }
    if !cur.is_empty() { aus.push(cur); }
    aus
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let Some(path) = a.get(1) else { eprintln!("usage: h264check FILE [--max-idr-gap-frames N]"); std::process::exit(2) };
    let max_gap: usize = a.iter().position(|x| x == "--max-idr-gap-frames").and_then(|i| a.get(i + 1)).map(|v| v.parse().unwrap()).unwrap_or(usize::MAX);
    let data = std::fs::read(path).expect("read file");
    let aus = access_units(&data);
    let mut c = analyze(aus.iter().map(|f| &f[..]));
    if c.max_idr_gap > max_gap { c.errors.push(format!("IDR gap {} frames exceeds {max_gap}", c.max_idr_gap)); }
    println!("frames={} idr={} idr_with_sps_pps={} b_slices={} max_idr_gap={}", c.frames, c.idr_frames, c.idr_with_sps_pps, c.b_slices, c.max_idr_gap);
    println!("profile_level_id={:#08x}", c.profile_level_id());
    if c.errors.is_empty() { println!("CONFORMANCE OK"); } else { for e in &c.errors { println!("CONFORMANCE ERROR: {e}"); } std::process::exit(1); }
}
