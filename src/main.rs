mod adb;
mod apps;
mod auth;
mod cli;
mod cluster;
mod config;
mod declaroid;
mod helper;
mod notifications;
mod notify;
mod proxy;
mod push;
mod scrcpy;
mod tui;
mod usbheal;
mod web;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use clap::{Parser, Subcommand};
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;

use crate::adb::{AdbClient, DeviceRegistry};
use crate::apps::AppCatalog;
use crate::cli::HubClient;
use crate::config::Config;
use crate::web::AppState;

#[derive(Parser)]
#[command(
    name = "adbhub",
    version,
    about = "ADB device hub, proxy, scrcpy web UI, and remote app launcher"
)]
struct Cli {
    /// Base URL of a running adbhub daemon (for client subcommands).
    #[arg(long, env = "ADBHUB_URL", default_value = "http://127.0.0.1:8080")]
    url: String,

    /// File holding the daemon's API token (sent as a bearer token when readable).
    #[arg(
        long,
        env = "ADBHUB_TOKEN_FILE",
        default_value = "/run/adbhub/api-token"
    )]
    token_file: PathBuf,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the adbhub daemon (HTTP/WS API, embedded web UI, and ADB TCP proxies).
    Serve {
        /// Path to adbhub.toml.
        #[arg(short, long, env = "ADBHUB_CONFIG")]
        config: Option<PathBuf>,
        /// Override HTTP listen address.
        #[arg(long)]
        listen: Option<String>,
        /// Override host adb-server address.
        #[arg(long)]
        adb_addr: Option<String>,
        /// Serve web assets from a local directory instead of embedded files.
        #[arg(long)]
        web_dir: Option<PathBuf>,
        /// Node-only mode: no web UI/API, just serve this host's adb to the cluster.
        #[arg(long)]
        no_web: bool,
    },
    /// List devices tracked by the daemon.
    Devices {
        #[arg(long)]
        json: bool,
    },
    /// List launchable apps on a device.
    Apps {
        device: String,
        #[arg(long)]
        refresh: bool,
        #[arg(long)]
        json: bool,
    },
    /// Run declaroid operations against a device.
    Declaroid {
        #[command(subcommand)]
        action: DeclaroidSubcommand,
    },
    /// Open the interactive terminal dashboard.
    Tui,
}

#[derive(Subcommand)]
enum DeclaroidSubcommand {
    /// Show declaroid drift for a device.
    Diff { device: String },
    /// Apply declaroid configuration to a device.
    Apply {
        device: String,
        #[arg(long)]
        enforce: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("adbhub=info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Serve {
            config,
            listen,
            adb_addr,
            web_dir,
            no_web,
        } => {
            let mut cfg = match config {
                Some(path) => Config::load(&path)?,
                None => Config::default(),
            };
            if let Some(l) = listen {
                cfg.listen = l;
            }
            if let Some(a) = adb_addr {
                cfg.adb_addr = a;
            }
            if let Some(w) = web_dir {
                cfg.web_dir = Some(w);
            }
            if no_web {
                cfg.web.enable = false;
            }
            run_server(cfg).await
        }
        Commands::Devices { json } => {
            let client = HubClient::new(&cli.url, &cli.token_file);
            let devices = client.devices().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&devices)?);
            } else {
                println!(
                    "{:<14} {:<10} {:<10} {:<18} {:<8} SERIAL",
                    "DEVICE", "STATE", "TRANSPORT", "MODEL", "PROXY"
                );
                for d in devices {
                    println!(
                        "{:<14} {:<10} {:<10} {:<18} {:<8} {}",
                        d.id,
                        d.state,
                        d.transport.as_deref().unwrap_or("-"),
                        d.model.as_deref().unwrap_or("-"),
                        d.proxy_port
                            .map(|p| format!(":{p}"))
                            .unwrap_or_else(|| "-".to_owned()),
                        d.serial.as_deref().unwrap_or("-"),
                    );
                }
            }
            Ok(())
        }
        Commands::Apps {
            device,
            refresh,
            json,
        } => {
            let client = HubClient::new(&cli.url, &cli.token_file);
            let apps = client.apps(&device, refresh).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&apps)?);
            } else {
                for app in apps {
                    println!("{:<32} {}", app.label, app.package);
                }
            }
            Ok(())
        }
        Commands::Declaroid { action } => {
            let client = HubClient::new(&cli.url, &cli.token_file);
            match action {
                DeclaroidSubcommand::Diff { device } => {
                    client.declaroid_stream(&device, false, false).await
                }
                DeclaroidSubcommand::Apply { device, enforce } => {
                    client.declaroid_stream(&device, true, enforce).await
                }
            }
        }
        Commands::Tui => tui::run_tui(&cli.url, &cli.token_file).await,
    }
}

async fn run_server(cfg: Config) -> Result<()> {
    let adb = AdbClient::new(cfg.adb_addr.clone());

    // Node side: dial the hub and serve this host's adb server to it.
    let node = cluster::node::start(&cfg.cluster, &cfg.adb_addr)?;
    if !cfg.web.enable {
        info!(adb = %cfg.adb_addr, "adbhub running as a cluster node only (web UI disabled)");
        anyhow::ensure!(
            node.is_some(),
            "web.enable is false but cluster.hub is not set: nothing to run"
        );
        shutdown_signal().await;
        return Ok(());
    }

    // Hub side: the listener, with a loopback adb server per node.
    let peers = cluster::hub::start(&cfg.cluster).await?;
    for (name, dev) in &cfg.devices {
        if let Some(server) = &dev.server {
            anyhow::ensure!(
                peers.contains_key(server),
                "device {name} is bound to unknown cluster peer {server}"
            );
        }
    }

    let registry = DeviceRegistry::new(
        adb.clone(),
        peers,
        cfg.devices.clone(),
        cfg.own_proxy_ports(),
    );
    registry.spawn_tracker();

    proxy::spawn_proxies(&cfg, &registry).await?;

    let scrcpy_jar = scrcpy::find_scrcpy_server_jar(cfg.scrcpy_server_jar.as_deref()).ok();
    let apps = AppCatalog::new(cfg.cache_dir.clone(), scrcpy_jar);

    let state = Arc::new(AppState {
        config: cfg.clone(),
        registry,
        apps,
        qr_sessions: Default::default(),
        push: push::Push::load(&cfg.cache_dir)?,
        streams: Default::default(),
    });
    notify::spawn(state.clone());

    let auth = auth::Auth::from_config(&cfg.auth, &cfg.cache_dir)?;
    let app = web::router(state);
    let app = match &auth {
        Some(auth) => auth.protect(app),
        None => app,
    };
    let listener = TcpListener::bind(&cfg.listen).await?;
    info!(listen = %cfg.listen, adb = %cfg.adb_addr, "adbhub serving");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}
