//! Runs on Windows only (CI): the decoder against our own encoder and against a clip made by the Mac encoder.
#![cfg(windows)]

use winvideo::{Config, Decoder, Encoder, Frame, Picture};

/// Split an Annex B stream into access units: each ends with its picture NAL (type 1 or 5).
fn access_units(d: &[u8]) -> Vec<&[u8]> {
    let mut units = vec![];
    let (mut start, mut has_picture, mut i) = (0, false, 0);
    while i + 3 < d.len() {
        if d[i..i + 3] == [0, 0, 1] {
            let at = if i > 0 && d[i - 1] == 0 { i - 1 } else { i };
            if has_picture { units.push(&d[start..at]); start = at; }
            has_picture = matches!(d[i + 3] & 0x1f, 1 | 5);
            i += 3;
        } else {
            i += 1;
        }
    }
    units.push(&d[start..]);
    units
}

fn decode_all<'a>(units: impl IntoIterator<Item = &'a [u8]>) -> Vec<Picture> {
    let mut dec = Decoder::new().expect("decoder");
    let mut out = vec![];
    let mut lag = vec![];
    for (n, u) in units.into_iter().enumerate() {
        out.extend(dec.decode(u, n as i64 * 33).expect("decode"));
        lag.push(n + 1 - out.len());
    }
    let worst = lag.iter().copied().max().unwrap_or(0);
    assert!(worst <= 1, "decoder holds back up to {worst} pictures; lag after each input: {lag:?}");
    out
}

fn grey_at(p: &Picture, x: usize, y: usize) -> i32 { p.rgba[(y * p.width + x) * 4 + 1] as i32 }

#[test]
fn a_clip_from_the_mac_encoder_decodes_frame_by_frame() {
    let clip = include_bytes!("../testdata/mac-1512x982.annexb");
    let units = access_units(clip);
    assert_eq!(units.len(), 60);
    let pictures = decode_all(units);
    assert!(pictures.len() >= 59, "{}", pictures.len());
    assert!(pictures.iter().all(|p| (p.width, p.height) == (1512, 982) && p.rgba.len() == 1512 * 982 * 4));
}

#[test]
fn our_encoder_round_trip_keeps_size_and_brightness() {
    let (w, h) = (1280usize, 720usize);
    let mut enc = Encoder::new(Config { width: w as u32, height: h as u32, fps: 30, bitrate_bps: 3_000_000, idr_interval_s: 2 }).expect("encoder");
    let mut frames: Vec<Frame> = vec![];
    for n in 0..30usize {
        // Left half dark, right half bright, neutral colour.
        let mut nv12 = vec![128u8; w * h * 3 / 2];
        for (i, px) in nv12[..w * h].iter_mut().enumerate() { *px = if i % w < w / 2 { 60 } else { 180 }; }
        frames.extend(enc.encode(&nv12, n as i64 * 33, false).expect("encode"));
    }
    frames.extend(enc.finish().expect("drain"));
    let pictures = decode_all(frames.iter().map(|f| &f.data[..]));
    assert!(pictures.len() >= 29, "{}", pictures.len());
    let p = pictures.last().unwrap();
    assert_eq!((p.width, p.height), (w, h));
    // Limited range luma 60 and 180 are 51 and 191 in RGB.
    assert!((grey_at(p, 100, 360) - 51).abs() < 6 && (grey_at(p, 1180, 360) - 191).abs() < 6, "{} {}", grey_at(p, 100, 360), grey_at(p, 1180, 360));
}
