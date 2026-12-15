mod adb;
mod apps;
mod auth;
mod cli;
mod cluster;
mod complete;
mod config;
mod connect;
mod declaroid;
mod helper;
mod matching;
mod mdns;
mod notifications;
mod notify;
mod proxy;
mod push;
mod render;
mod scan;
mod scrcpy;
mod style;
mod tui;
mod usbheal;
mod web;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use clap::{CommandFactory, Parser, Subcommand, ValueHint};
use clap_complete::engine::ArgValueCompleter;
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
    /// Base URL of a running adbhub daemon (for client subcommands), or `unix:/path` of a
    /// node's local socket. Default: the node socket when there is one, else
    /// http://127.0.0.1:8080.
    #[arg(long, env = "ADBHUB_URL")]
    url: Option<String>,

    /// The `adb` binary used by `connect`, `scrcpy` and `shell`.
    #[arg(long, env = "ADBHUB_ADB", default_value = "adb", global = true, value_hint = ValueHint::CommandName)]
    adb: String,

    /// The `scrcpy` binary used by `scrcpy`.
    #[arg(long, env = "ADBHUB_SCRCPY", default_value = "scrcpy", global = true, value_hint = ValueHint::CommandName)]
    scrcpy: String,

    /// Colored output: on a terminal (and without NO_COLOR) by default.
    #[arg(
        long,
        env = "ADBHUB_COLOR",
        value_enum,
        default_value = "auto",
        global = true
    )]
    color: style::Mode,

    /// Nerd Font icons: on with colors on a terminal by default.
    #[arg(
        long,
        env = "ADBHUB_ICONS",
        value_enum,
        default_value = "auto",
        global = true
    )]
    icons: style::Mode,

    /// Fail when a DEVICE argument matches several devices instead of picking one.
    #[arg(
        long,
        env = "ADBHUB_STRICT_MATCH",
        global = true,
        action = clap::ArgAction::SetTrue,
        value_parser = clap::builder::BoolishValueParser::new()
    )]
    strict: bool,

    /// File holding the daemon's API token (sent as a bearer token when readable).
    #[arg(
        long,
        env = "ADBHUB_TOKEN_FILE",
        default_value = "/run/adbhub/api-token",
        value_hint = ValueHint::FilePath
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
        #[arg(short, long, env = "ADBHUB_CONFIG", value_hint = ValueHint::FilePath)]
        config: Option<PathBuf>,
        /// Override HTTP listen address.
        #[arg(long)]
        listen: Option<String>,
        /// Override host adb-server address.
        #[arg(long)]
        adb_addr: Option<String>,
        /// Serve web assets from a local directory instead of embedded files.
        #[arg(long, value_hint = ValueHint::DirPath)]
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
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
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
    /// Print a static completion script (the dynamic one: `COMPLETE=<shell> adbhub`).
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Put a device on this host's adb server and print its serial.
    Connect {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
        /// Answer confirmation questions (`confirm.connect`) with yes.
        #[arg(short, long)]
        yes: bool,
    },
    /// Mirror a device with scrcpy (focus its window, or run a reconnecting session).
    Scrcpy {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
        /// Desktop notifications on connect, reconnect and failure.
        #[arg(long)]
        notify: bool,
        /// Answer confirmation questions (`confirm.connect`) with yes.
        #[arg(short, long)]
        yes: bool,
        /// Arguments for scrcpy, after `--`.
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Open `adb shell` on a device (or run a command), passing its exit code through.
    Shell {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
        /// Answer confirmation questions (`confirm.connect`) with yes.
        #[arg(short, long)]
        yes: bool,
        /// The command to run, after `--`; none: an interactive shell.
        #[arg(last = true, value_hint = ValueHint::CommandWithArguments)]
        command: Vec<String>,
    },
    /// Write one `adbhub-scrcpy-<id>.desktop` launcher per configured device.
    DesktopEntries {
        /// Where to write them (default: ~/.local/share/applications).
        #[arg(long, value_hint = ValueHint::DirPath)]
        dir: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum DeclaroidSubcommand {
    /// Show declaroid drift for a device.
    Diff {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
    },
    /// Apply declaroid configuration to a device.
    Apply {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
        #[arg(long)]
        enforce: bool,
    },
}

fn main() -> Result<()> {
    // `COMPLETE=<shell> adbhub` prints the registration script; on every <TAB> the
    // shell calls back into the binary, which answers and exits here.
    clap_complete::CompleteEnv::with_factory(Cli::command).complete();
    tokio::runtime::Runtime::new()?.block_on(run())
}

/// The id of the device a DEVICE argument names (see `matching`); prints a warning
/// when several match.
async fn pick(
    client: &HubClient,
    arg: Option<String>,
    strict: bool,
    tools: &connect::Tools,
) -> Result<String> {
    let devices = client.devices().await?;
    // On a node the serial a device has on the local adb server matches too.
    let locals = if client.is_node() {
        match connect::Session::new(client.clone(), tools.clone(), false).await {
            Ok(session) => session.local_serials(&devices).await.unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let query = match arg {
        Some(q) => q,
        None => matching::default_query(&devices, std::env::var("ANDROID_SERIAL").ok().as_deref())?,
    };
    let picked = match matching::resolve(&devices, &locals, &query, strict) {
        Ok(p) => p,
        Err(err) => {
            if err.to_string().starts_with("No device matches") {
                eprint!(
                    "{}",
                    render::devices_table(
                        &devices,
                        None,
                        &style::Style::for_stderr(style::Mode::Auto, style::Mode::Never)
                    )
                );
            }
            return Err(err);
        }
    };
    let id = devices[picked.index].id.clone();
    if !picked.others.is_empty() {
        style::warn(&format!(
            "Multiple devices match '{query}'; using {id} (others: {})",
            picked.others.join(", ")
        ));
    }
    Ok(id)
}

async fn run() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("adbhub=info")),
        )
        .init();

    let cli = Cli::parse();
    let url = cli.url.clone().unwrap_or_else(cli::default_url);
    let out = style::Style::for_stdout(cli.color, cli.icons);
    style::init_stderr(style::Style::for_stderr(cli.color, cli.icons));
    let tools = connect::Tools {
        adb: cli.adb.clone(),
        scrcpy: cli.scrcpy.clone(),
    };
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
            let client = HubClient::new(&url, &cli.token_file);
            let devices = client.devices().await?;
            // On a node: the serial each device has on this host's adb server.
            let serials = if client.is_node() {
                let session = connect::Session::new(client, tools, false).await?;
                session.local_serials(&devices).await.ok()
            } else {
                None
            };
            let serial_of = |i: usize| serials.as_ref().and_then(|s| s[i].clone());
            if json {
                let mut value = serde_json::to_value(&devices)?;
                if let Some(list) = value.as_array_mut() {
                    for (i, entry) in list.iter_mut().enumerate() {
                        entry["local_serial"] = serde_json::json!(serial_of(i));
                    }
                }
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                print!(
                    "{}",
                    render::devices_table(&devices, serials.as_deref(), &out)
                );
            }
            Ok(())
        }
        Commands::Apps {
            device,
            refresh,
            json,
        } => {
            let client = HubClient::new(&url, &cli.token_file);
            let device = pick(&client, device, cli.strict, &tools).await?;
            let apps = client.apps(&device, refresh).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&apps)?);
            } else {
                let rows: Vec<_> = apps.into_iter().map(|a| (a.label, a.package)).collect();
                print!("{}", render::apps_table(&rows, &out));
            }
            Ok(())
        }
        Commands::Declaroid { action } => {
            let client = HubClient::new(&url, &cli.token_file);
            match action {
                DeclaroidSubcommand::Diff { device } => {
                    let device = pick(&client, device, cli.strict, &tools).await?;
                    client.declaroid_stream(&device, false, false).await
                }
                DeclaroidSubcommand::Apply { device, enforce } => {
                    let device = pick(&client, device, cli.strict, &tools).await?;
                    client.declaroid_stream(&device, true, enforce).await
                }
            }
        }
        Commands::Completions { shell } => {
            let mut cmd = Cli::command();
            clap_complete::generate(shell, &mut cmd, "adbhub", &mut std::io::stdout());
            Ok(())
        }
        Commands::Tui => {
            let theme = style::Style::for_stdout(cli.color, cli.icons);
            tui::run_tui(&url, &cli.token_file, tools, theme).await
        }
        Commands::Connect { device, yes } => {
            let session =
                connect::Session::new(HubClient::new(&url, &cli.token_file), tools.clone(), yes)
                    .await?;
            let device = pick(&session.client, device, cli.strict, &tools).await?;
            let serial = session.connect(&device).await?;
            println!("{}", out.paint(style::Paint::Green, &serial));
            Ok(())
        }
        Commands::Scrcpy {
            device,
            notify,
            yes,
            args,
        } => {
            let session =
                connect::Session::new(HubClient::new(&url, &cli.token_file), tools.clone(), yes)
                    .await?;
            let device = pick(&session.client, device, cli.strict, &tools).await?;
            let code = session.scrcpy(&device, &args, notify).await?;
            std::process::exit(code);
        }
        Commands::Shell {
            device,
            yes,
            command,
        } => {
            let session =
                connect::Session::new(HubClient::new(&url, &cli.token_file), tools.clone(), yes)
                    .await?;
            let device = pick(&session.client, device, cli.strict, &tools).await?;
            match session.shell(&device, &command).await? {}
        }
        Commands::DesktopEntries { dir } => {
            let dir = dir.unwrap_or_else(|| {
                std::env::var_os("XDG_DATA_HOME")
                    .map(PathBuf::from)
                    .or_else(|| {
                        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share"))
                    })
                    .unwrap_or_default()
                    .join("applications")
            });
            let devices = HubClient::new(&url, &cli.token_file).devices().await?;
            let (written, removed) = connect::sync_desktop_entries(&dir, &devices)?;
            println!(
                "{written} launchers written to {}, {removed} stale removed",
                dir.display()
            );
            Ok(())
        }
    }
}

async fn run_server(cfg: Config) -> Result<()> {
    let adb = AdbClient::new(cfg.adb_addr.clone());

    // Node side: dial the hub and serve this host's adb server to it.
    let node = cluster::node::start(&cfg.cluster, &cfg.adb_addr)?;
    let scan = scan::service::ScanService::new(&cfg);
    if let (Some((_, client)), Some(hub)) = (&node, &cfg.cluster.hub) {
        client.set_relay_port_base(hub.relay_port_base);
        if let Some(scan) = &scan {
            client.set_scan(scan.clone());
        }
        if let Some(socket) = hub.socket.clone() {
            let (client, group) = (client.clone(), hub.socket_group.clone());
            tokio::spawn(async move {
                if let Err(err) = cluster::local_api::serve(&socket, group.as_deref(), client).await
                {
                    tracing::error!("node local API failed: {err:#}");
                }
            });
        }
        if hub.auto_connect {
            tokio::spawn(cluster::autoconnect::run(client.clone()));
        }
    }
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
    let (peers, hub_ctx) = cluster::hub::start(&cfg.cluster).await?;
    for (node, ids) in &cfg.cluster.node_devices {
        anyhow::ensure!(
            peers.contains_key(node),
            "cluster.node_devices names unknown node {node}"
        );
        for id in ids {
            anyhow::ensure!(
                cfg.devices.contains_key(id),
                "cluster.node_devices.{node} names unknown device {id}"
            );
        }
    }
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

    let proxies = proxy::spawn_proxies(&cfg, &registry).await?;
    if let Some(ctx) = &hub_ctx {
        ctx.set_services(Arc::new(proxy::ClusterServices::new(
            &cfg, &registry, proxies,
        )));
    }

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
