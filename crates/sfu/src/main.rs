//! SFU binary: `sfu --config sfu.toml`, or `sfu --gen-token` to print a new random member token.
use std::path::Path;

fn arg(name: &str) -> Option<String> {
    let a: Vec<String> = std::env::args().collect();
    a.iter().position(|x| x == name).and_then(|i| a.get(i + 1).cloned())
}

#[tokio::main]
async fn main() {
    if std::env::args().any(|a| a == "--gen-token") {
        println!("{}", sfu::config::generate_token());
        return;
    }
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into())).init();
    let path = arg("--config").unwrap_or_else(|| "sfu.toml".into());
    let cfg = sfu::config::Config::load(Path::new(&path)).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(2) });
    let server = sfu::start(cfg, Some(path.into())).await.unwrap_or_else(|e| { eprintln!("cannot bind: {e}"); std::process::exit(2) });
    let _ = server.serve.await;
}
