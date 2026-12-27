//! SFU binary: `sfu --config sfu.toml`, `sfu --gen-token` to print a new random member token, or
//! `sfu qr NAME --url wss://host/ws [--channel C] --config sfu.toml` to print that member's join code as a QR code.
use std::path::Path;

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned())
}

fn print_qr() -> Result<(), String> {
    use qrcode::render::unicode::Dense1x2;
    const USAGE: &str = "usage: sfu qr NAME --url wss://host/ws [--channel C] [--config sfu.toml]";
    let name = std::env::args().nth(2).ok_or(USAGE)?;
    let server = arg("--url").ok_or(USAGE)?;
    let cfg = sfu::config::Config::load(Path::new(&arg("--config").unwrap_or_else(|| "sfu.toml".into())))?;
    let member = cfg.member(&name).ok_or_else(|| format!("no member named {name}"))?;
    let channel = arg("--channel").or_else(|| cfg.channels.first().map(|c| c.name.clone())).ok_or("the config has no channel")?;
    if !cfg.has_channel(&channel) { return Err(format!("no channel named {channel}")); }
    let text = serde_json::to_string(&proto::JoinCode { server, channel, token: member.token.clone() }).map_err(|e| e.to_string())?;
    let qr = qrcode::QrCode::new(text).map_err(|e| e.to_string())?;
    // Swapped colours: on a dark terminal the "light" blocks are the ones drawn.
    println!("{}", qr.render::<Dense1x2>().dark_color(Dense1x2::Light).light_color(Dense1x2::Dark).build());
    println!("This code is {name}'s password. Clear the screen when it is scanned.");
    Ok(())
}

#[tokio::main]
async fn main() {
    if std::env::args().any(|a| a == "--gen-token") {
        println!("{}", sfu::config::generate_token());
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("qr") {
        if let Err(e) = print_qr() { eprintln!("{e}"); std::process::exit(2) }
        return;
    }
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())).init();
    let path = arg("--config").unwrap_or_else(|| "sfu.toml".into());
    let cfg = sfu::config::Config::load(Path::new(&path)).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(2) });
    let server = sfu::start(cfg, Some(path.into())).await.unwrap_or_else(|e| { eprintln!("cannot bind: {e}"); std::process::exit(2) });
    let _ = server.serve.await;
}
