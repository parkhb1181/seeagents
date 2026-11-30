use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use seeagents_relay::push::{VapidKeys, WebPushSender};
use seeagents_relay::store::Store;
use seeagents_relay::{Relay, Settings, serve};

/// SeeAgents relay: routes end-to-end encrypted envelopes between phones and desktops.
#[derive(Parser, Debug)]
#[command(version, about)]
struct Args {
    /// Address to listen on.
    #[arg(long, env = "RELAY_LISTEN", default_value = "0.0.0.0:8080")]
    listen: SocketAddr,
    /// Directory of the phone web app (served at `/`, unknown paths fall back to index.html).
    #[arg(long, env = "RELAY_STATIC_DIR")]
    static_dir: Option<PathBuf>,
    /// Where desktops.json, push.json and vapid.json live. Without it nothing survives a restart.
    #[arg(long, env = "RELAY_DATA_DIR")]
    data_dir: Option<PathBuf>,
    /// VAPID private key (raw 32 bytes, base64url). Generated into <data-dir>/vapid.json if absent.
    #[arg(long, env = "RELAY_VAPID_PRIVATE_KEY", hide_env_values = true)]
    vapid_private_key: Option<String>,
    /// VAPID `sub` claim: a mailto: or https: contact for push services.
    #[arg(
        long,
        env = "RELAY_VAPID_SUBJECT",
        default_value = "mailto:admin@example.com"
    )]
    vapid_subject: String,
    /// Send Strict-Transport-Security (set it when a TLS proxy sits in front).
    #[arg(long, env = "RELAY_HSTS")]
    hsts: bool,
    /// Trust the last X-Forwarded-For hop as the client address (only behind your own proxy).
    #[arg(long, env = "RELAY_TRUST_PROXY")]
    trust_proxy: bool,
}

#[tokio::main]
async fn main() -> Result<(), String> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let args = Args::parse();

    let store = Store::open(args.data_dir.clone()).map_err(|e| format!("data dir: {e}"))?;
    let keys =
        VapidKeys::load_or_create(args.vapid_private_key.as_deref(), args.data_dir.as_deref())?;
    let public = keys.public_key.clone();
    let pusher = Arc::new(WebPushSender::new(keys, args.vapid_subject));
    let settings = Settings {
        hsts: args.hsts,
        trust_proxy: args.trust_proxy,
        static_dir: args.static_dir,
        ..Settings::default()
    };
    let relay = Relay::new(settings, store, public, pusher);

    let listener = tokio::net::TcpListener::bind(args.listen)
        .await
        .map_err(|e| format!("bind {}: {e}", args.listen))?;
    tracing::info!("seeagents-relay listening on {}", args.listen);
    serve(listener, relay, shutdown())
        .await
        .map_err(|e| e.to_string())
}

/// Ctrl-C, or SIGTERM (what `docker stop` sends).
async fn shutdown() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
