use webrtc_audio_processing::{config::{Config, EchoCanceller}, Processor};
fn main() {
    let p = Processor::new(48000).expect("processor");
    p.set_config(Config { echo_canceller: Some(EchoCanceller::Full { stream_delay_ms: None }), ..Default::default() });
    let n = p.num_samples_per_frame();
    println!("samples per 10ms frame = {n}");
    let mut seed = 12345u32;
    let mut noise = || { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); ((seed >> 8) as f32 / 8388608.0 - 1.0) * 0.3 };
    let delay_frames = 6; // 60 ms echo path
    let mut hist: Vec<Vec<f32>> = vec![vec![0.0; n]; delay_frames];
    let (mut e_in, mut e_out) = ([0f64; 2], [0f64; 2]);
    let total = 1500; // 15 s
    for f in 0..total {
        let mut render: Vec<f32> = (0..n).map(|_| noise()).collect();
        let echo: Vec<f32> = hist[0].iter().map(|x| x * 0.5).collect();
        hist.remove(0); hist.push(render.clone());
        p.process_render_frame([&mut render[..]]).unwrap();
        let mut cap = echo.clone();
        p.process_capture_frame([&mut cap[..]]).unwrap();
        let bucket = if f < 300 { Some(0) } else if f >= total - 500 { Some(1) } else { None };
        if let Some(b) = bucket {
            e_in[b] += echo.iter().map(|x| (*x as f64).powi(2)).sum::<f64>();
            e_out[b] += cap.iter().map(|x| (*x as f64).powi(2)).sum::<f64>();
        }
    }
    for (i, name) in ["first 3 s", "last 5 s"].iter().enumerate() {
        println!("{name}: echo reduction {:.1} dB", 10.0 * (e_in[i] / e_out[i].max(1e-12)).log10());
    }
}
