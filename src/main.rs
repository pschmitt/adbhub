mod adb;
mod apk;
mod apps;
mod appsync;
mod auth;
mod cli;
mod cluster;
mod complete;
mod config;
mod connect;
mod declaroid;
mod helper;
mod hidden;
mod imgout;
mod join;
mod keepawake;
mod keycodes;
mod lastshot;
mod logcat;
mod matching;
mod mdns;
mod notifcmd;
mod notifications;
mod notify;
mod pkgwatch;
mod proxy;
mod push;
mod pwa_icon;
mod qr;
mod render;
mod scan;
mod scrcpy;
mod screenshot;
mod style;
mod taskwatch;
mod tui;
mod unmute;
mod usbheal;
mod vibration;
mod volume;
mod web;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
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
    /// List the apps of a device with their version and state (launchable
    /// apps and disabled ones; `--all` every installed package).
    Apps {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
        #[arg(long)]
        refresh: bool,
        #[arg(long)]
        json: bool,
        /// Every installed package, not only launchable and disabled apps.
        #[arg(long)]
        all: bool,
        /// Only apps the user installed.
        #[arg(long, conflicts_with = "system")]
        user: bool,
        /// Only preinstalled (system) apps.
        #[arg(long)]
        system: bool,
        /// Only apps whose label or package contains TEXT.
        #[arg(short, long, value_name = "TEXT")]
        filter: Option<String>,
    },
    /// Do something with an installed app: start, stop, uninstall, disable,
    /// enable, clear its data or open its app info.
    App {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: String,
        #[arg(add = ArgValueCompleter::new(complete::package))]
        package: String,
        #[arg(value_enum)]
        action: AppVerb,
        /// Do not ask before something is deleted or disabled.
        #[arg(short, long)]
        yes: bool,
        /// Do not wait: print the id of the hub job that runs the action.
        #[arg(long)]
        no_wait: bool,
    },
    /// List the running and recent app actions of the hub (kept for ten minutes).
    Jobs {
        /// Only the jobs of this device.
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
        /// Print JSON.
        #[arg(long)]
        json: bool,
    },
    /// Read APK files and split bundles without a device.
    Apk {
        #[command(subcommand)]
        action: ApkCommand,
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
    /// Drop a device's network (Wi-Fi/TCP) adb connection on the adb server that holds it.
    Disconnect {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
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
        /// Forward the device's audio (Android 11+). Off by default: scrcpy runs
        /// with `--no-audio`.
        #[arg(long)]
        audio: bool,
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
    /// Press device keys by name (home, back, power, volume-up, mute, ...).
    Key {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: String,
        /// The keys, pressed in order; see `adbhub key --help` for the names.
        #[arg(required = true, num_args = 1.., add = ArgValueCompleter::new(complete::key))]
        keys: Vec<String>,
        /// Answer confirmation questions (`confirm.connect`) with yes.
        #[arg(short, long)]
        yes: bool,
    },
    /// Show or change a device's media volume (level, range, mute).
    Volume {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: String,
        /// N (a level), N%, +N / -N (steps), mute or unmute; none: show it.
        #[arg(allow_hyphen_values = true, add = ArgValueCompleter::new(complete::volume))]
        change: Option<volume::Change>,
        /// Answer confirmation questions (`confirm.connect`) with yes.
        #[arg(short, long)]
        yes: bool,
    },
    /// Turn a device's screen on (wake) or off (sleep).
    Screen {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: String,
        #[arg(value_enum)]
        state: ScreenState,
        /// Answer confirmation questions (`confirm.connect`) with yes.
        #[arg(short, long)]
        yes: bool,
    },
    /// Find ADB devices on the network (mDNS and a probe of the usual ports).
    Scan(ScanArgs),
    /// Join a phone with the helper app: print a one-time QR code, or list and
    /// remove the phones that joined.
    Join(JoinArgs),
    /// Take a screenshot: via `screencap`, or via scrcpy when a secure window
    /// (FLAG_SECURE) would come out black. Shown inline on terminals that can
    /// draw images, else saved to `./<device>-<timestamp>.png`.
    Screenshot {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
        /// Write the PNG to FILE (`-`: to stdout) instead of showing it.
        #[arg(short, long, value_name = "FILE", value_hint = ValueHint::FilePath)]
        output: Option<PathBuf>,
        /// Always grab a frame through scrcpy.
        #[arg(short = 's', long = "force-scrcpy", conflicts_with = "screencap")]
        force_scrcpy: bool,
        /// Always use `screencap` (black for secure windows).
        #[arg(long)]
        screencap: bool,
        /// Also put the image on the clipboard (wl-copy or xclip).
        #[arg(long)]
        copy: bool,
        /// Open the image in the default viewer (saved to a temp file without -o).
        #[arg(long)]
        open: bool,
        /// Answer confirmation questions (`confirm.connect`) with yes.
        #[arg(short, long)]
        yes: bool,
    },
    /// Save the last screenshot the hub stored while the device's screen was on
    /// (a JPEG, as the dashboard shows it for a device that is off or offline).
    /// Never touches the device. Default file: `./<device>-lastshot-<time>.jpg`.
    Lastshot {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
        /// Write the JPEG to FILE (`-`: to stdout) instead of `./<device>-lastshot-<time>.jpg`.
        #[arg(short, long, value_name = "FILE", value_hint = ValueHint::FilePath)]
        output: Option<PathBuf>,
        /// Print `{device, shot_at, path}` as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Icon settings of the app a device installs as (`/dev/<device>/`), or of
    /// one remote app (`--app`): the adbhub badge on or off, a picture of your
    /// own instead of the device photo, and how it is fitted. Without a change
    /// flag it prints the current settings. Installed apps pick up a changed
    /// icon on their next manifest update (reinstall if the browser does not).
    PwaIcon {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
        /// Settings of this remote app (package) instead of the device's.
        #[arg(short, long, value_name = "PACKAGE", add = ArgValueCompleter::new(complete::pwa_icon_app))]
        app: Option<String>,
        /// Show the adbhub badge on the icon (`on`, the default) or not (`off`).
        #[arg(long, value_enum)]
        badge: Option<OnOff>,
        /// How the picture sits in the icon: `contain` (inside the safe area)
        /// or `cover` (fills it, edges cropped).
        #[arg(long, value_enum)]
        fit: Option<pwa_icon::Fit>,
        /// Use this picture (PNG, JPEG, WebP or GIF, up to 2 MB) as the icon.
        #[arg(long, value_name = "FILE", value_hint = ValueHint::FilePath, conflicts_with = "reset")]
        image: Option<PathBuf>,
        /// Drop the custom picture: back to the device photo (or the app's icon).
        #[arg(long)]
        reset: bool,
        /// Print the settings as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Install APKs and split bundles (.apks, .xapk, .apkm, or the loose
    /// split APKs of one app) on a device. The hub reads each file, shows what
    /// it is next to what is installed, picks the splits that fit the device
    /// and installs the app (an update replaces the installed one, like
    /// `adb install -r`).
    Install {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: String,
        /// The APK files and bundles to install.
        #[arg(required = true, value_name = "FILE", value_hint = ValueHint::FilePath)]
        files: Vec<PathBuf>,
        /// Fail when the app is already installed instead of updating it.
        #[arg(long)]
        no_replace: bool,
        /// Allow installing an older version than the installed one (`-d`).
        #[arg(short = 'd', long)]
        downgrade: bool,
        /// Grant all runtime permissions the app asks for (`-g`).
        #[arg(short = 'g', long)]
        grant: bool,
        /// Only show what would be installed; install nothing.
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Show the device log (logcat), filtered by app, level, tag, text and time.
    Logcat {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
        /// Only this app: a package, an app label or part of either (repeatable).
        #[arg(short, long, add = ArgValueCompleter::new(complete::app))]
        app: Vec<String>,
        /// Only the app on screen now.
        #[arg(long)]
        foreground: bool,
        /// Minimum level.
        #[arg(short, long, value_parser = logcat::cli::level_values())]
        level: Option<String>,
        /// Only tags matching this glob, e.g. `Activity*` (repeatable).
        #[arg(short, long)]
        tag: Vec<String>,
        /// Hide tags matching this glob (repeatable).
        #[arg(short = 'x', long)]
        exclude_tag: Vec<String>,
        /// Only lines containing TEXT (any case), or matching `/regex/` (`/regex/i`: any case).
        #[arg(short, long)]
        grep: Option<String>,
        /// Start at this time: `10m`, `1h`, `today`, `12:30`, `2026-12-16T09:00`.
        #[arg(long)]
        since: Option<String>,
        /// Stop at this time (same forms).
        #[arg(long)]
        until: Option<String>,
        /// Log buffer (repeatable); default main, system and crash.
        #[arg(short, long, value_parser = logcat::cli::buffer_values())]
        buffer: Vec<String>,
        /// Print what is in the buffer and exit instead of following.
        #[arg(short, long)]
        dump: bool,
        /// Stop after this many lines.
        #[arg(short = 'n', long)]
        max: Option<usize>,
        /// Lines of history a following run starts with (default 300).
        #[arg(long)]
        tail: Option<u32>,
        /// Only crashes and ANRs.
        #[arg(long)]
        crashes: bool,
        /// One JSON object per line.
        #[arg(long)]
        json: bool,
        /// Clear the device's log buffers (of --buffer) and exit.
        #[arg(short, long)]
        clear: bool,
        /// Answer confirmation questions (`confirm.connect`) with yes.
        #[arg(short, long)]
        yes: bool,
    },
    /// List a device's notifications as the notification manager shows them
    /// (hidden ones are left out unless asked for).
    Notifications {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
        /// Include the notifications hidden from the view (marked).
        #[arg(long, conflicts_with = "hidden")]
        all: bool,
        /// Only the hidden ones.
        #[arg(long)]
        hidden: bool,
        /// Leave out silent notifications (importance low or below).
        #[arg(long)]
        no_silent: bool,
        /// Leave out system notifications (the hub's `notifications.system_packages`).
        #[arg(long)]
        no_system: bool,
        /// Also print each notification's key.
        #[arg(long)]
        keys: bool,
        /// One JSON array.
        #[arg(long)]
        json: bool,
    },
    /// Hide notifications, apps or channels from adbhub's view (the device
    /// keeps them; this is not muting).
    Notification {
        #[command(subcommand)]
        action: NotificationAction,
    },
    /// Print when the device vibrates (on, off and how long), until interrupted. Android 12+.
    Vibrations {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
        /// One JSON object per event.
        #[arg(long)]
        json: bool,
        /// Answer confirmation questions (`confirm.connect`) with yes.
        #[arg(short, long)]
        yes: bool,
    },
    /// Write one `adbhub-scrcpy-<id>.desktop` launcher per configured device.
    DesktopEntries {
        /// Where to write them (default: ~/.local/share/applications).
        #[arg(long, value_hint = ValueHint::DirPath)]
        dir: Option<PathBuf>,
    },
}

/// What `adbhub screen` does.
#[derive(Clone, Copy, clap::ValueEnum)]
enum ScreenState {
    /// Wake the screen (KEYCODE_WAKEUP).
    On,
    /// Turn the screen off (KEYCODE_SLEEP).
    Off,
}

#[derive(clap::Args)]
#[command(args_conflicts_with_subcommands = true)]
struct JoinArgs {
    /// The configured device this phone is (default: a new device).
    #[arg(long, value_name = "DEVICE", add = ArgValueCompleter::new(complete::configured_device))]
    device: Option<String>,
    /// Print the code and the link as JSON instead of a QR code.
    #[arg(long)]
    json: bool,
    #[command(subcommand)]
    action: Option<JoinAction>,
}

#[derive(Subcommand)]
enum JoinAction {
    /// List the phones that joined.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Remove a joined phone: it can no longer connect.
    Remove {
        /// The phone's ID (see `adbhub join list`).
        #[arg(value_name = "ID", add = ArgValueCompleter::new(complete::joined))]
        id: String,
    },
}

#[derive(clap::Args)]
struct ScanArgs {
    /// Scan from this cluster node (default: the hub's own host).
    #[arg(long, global = true, value_name = "NODE", add = ArgValueCompleter::new(complete::node))]
    node: Option<String>,
    /// Scan only this subnet (at most a /22), instead of the interfaces' and `scan.subnets`.
    #[arg(long = "subnet", value_name = "CIDR")]
    subnets: Vec<String>,
    /// Probe this port instead of `scan.ports`.
    #[arg(long = "port", value_name = "PORT")]
    ports: Vec<u16>,
    /// Show the results of the last scan instead of scanning (all hosts without `--node`).
    #[arg(long)]
    cached: bool,
    /// List devices that are connected already too (hidden from the table by default;
    /// `--json` always lists everything, each result has a `connected` field).
    #[arg(long)]
    show_connected: bool,
    #[arg(long)]
    json: bool,
    #[command(subcommand)]
    action: Option<ScanAction>,
}

/// What `adbhub app` does with an app.
#[derive(Clone, Copy, clap::ValueEnum)]
enum AppVerb {
    /// Start the app on the device
    Launch,
    /// Force stop it
    Stop,
    /// Uninstall it (not possible for system apps without root)
    Uninstall,
    /// Remove it for the current user only (undo: cmd package install-existing)
    RemoveUser,
    /// Disable it until it is enabled again
    Disable,
    /// Enable a disabled app
    Enable,
    /// Delete its data: accounts, settings, files
    Clear,
    /// Delete only its cache
    ClearCache,
    /// Open Android's app info page on the device
    Info,
}

impl AppVerb {
    fn action(self) -> apps::admin::AppAction {
        use apps::admin::AppAction as A;
        match self {
            Self::Launch => A::Launch,
            Self::Stop => A::ForceStop,
            Self::Uninstall => A::Uninstall,
            Self::RemoveUser => A::UninstallUser,
            Self::Disable => A::Disable,
            Self::Enable => A::Enable,
            Self::Clear => A::ClearData,
            Self::ClearCache => A::ClearCache,
            Self::Info => A::AppInfo,
        }
    }
}

#[derive(Subcommand)]
enum ApkCommand {
    /// Print what an APK, a split bundle or loose split APKs hold: package,
    /// version, label, SDK range, native code, permissions, splits and the
    /// launcher icon.
    Inspect {
        #[arg(required = true, value_name = "FILE", value_hint = ValueHint::FilePath)]
        files: Vec<PathBuf>,
        #[arg(long)]
        json: bool,
        /// Save the launcher icon as a PNG.
        #[arg(long, value_name = "FILE.png", value_hint = ValueHint::FilePath)]
        icon: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum ScanAction {
    /// Hide a result (it no longer counts as new).
    Dismiss {
        #[arg(value_name = "IP:PORT", add = ArgValueCompleter::new(complete::scan_target))]
        target: String,
        /// Bring a dismissed result back.
        #[arg(long)]
        undo: bool,
    },
    /// `adb connect` a result on the scanning host's adb server.
    Connect {
        #[arg(value_name = "IP:PORT", add = ArgValueCompleter::new(complete::scan_target))]
        target: String,
    },
}

#[derive(Subcommand)]
enum NotificationAction {
    /// Hide a notification, or all of an app or channel, from the view.
    Hide(HideArgs),
    /// Show hidden notifications, apps or channels again.
    Unhide(UnhideArgs),
    /// List what is hidden on a device: apps, channels and notifications.
    Rules {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: String,
        #[arg(long)]
        json: bool,
    },
}

#[derive(clap::Args)]
#[command(group = clap::ArgGroup::new("what").required(true).args(["key", "app", "channel"]))]
struct HideArgs {
    #[arg(add = ArgValueCompleter::new(complete::device))]
    device: String,
    /// The notification's key, or a part of it that is unique.
    #[arg(add = ArgValueCompleter::new(complete::notification_key_hide))]
    key: Option<String>,
    /// Hide all notifications of this package.
    #[arg(long, value_name = "PACKAGE", add = ArgValueCompleter::new(complete::notification_app_hide))]
    app: Option<String>,
    /// Hide all notifications of this channel.
    #[arg(long, value_name = "PACKAGE:CHANNEL", add = ArgValueCompleter::new(complete::notification_channel_hide))]
    channel: Option<String>,
}

#[derive(clap::Args)]
#[command(group = clap::ArgGroup::new("what").required(true).args(["key", "app", "channel"]))]
struct UnhideArgs {
    #[arg(add = ArgValueCompleter::new(complete::device))]
    device: String,
    /// The notification's key, or a part of it that is unique.
    #[arg(add = ArgValueCompleter::new(complete::notification_key_unhide))]
    key: Option<String>,
    /// Show this package's notifications again.
    #[arg(long, value_name = "PACKAGE", add = ArgValueCompleter::new(complete::notification_app_unhide))]
    app: Option<String>,
    /// Show this channel's notifications again.
    #[arg(long, value_name = "PACKAGE:CHANNEL", add = ArgValueCompleter::new(complete::notification_channel_unhide))]
    channel: Option<String>,
}

impl HideArgs {
    fn what(self) -> notifcmd::What {
        what_of(self.key, self.app, self.channel)
    }
}

impl UnhideArgs {
    fn what(self) -> notifcmd::What {
        what_of(self.key, self.app, self.channel)
    }
}

fn what_of(key: Option<String>, app: Option<String>, channel: Option<String>) -> notifcmd::What {
    match (key, app, channel) {
        (_, Some(app), _) => notifcmd::What::App(app),
        (_, _, Some(channel)) => notifcmd::What::Channel(channel),
        (key, _, _) => notifcmd::What::Key(key.unwrap_or_default()),
    }
}

/// A part of `declaroid apply` that can run on its own.
#[derive(Clone, Copy, clap::ValueEnum)]
enum ApplyPart {
    Install,
    Update,
    Remove,
    Enforce,
}

#[derive(Subcommand)]
enum DeclaroidSubcommand {
    /// Show declaroid drift for a device.
    Diff {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
    },
    /// Show what the declaroid config and lock file say about one package:
    /// store, repo or URL, hashes, locked version, the file the entry comes from.
    Show {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: String,
        #[arg(add = ArgValueCompleter::new(complete::declaroid_package))]
        package: String,
        /// Print the hub's JSON document.
        #[arg(long)]
        json: bool,
    },
    /// Apply declaroid configuration to a device.
    Apply {
        #[arg(add = ArgValueCompleter::new(complete::device))]
        device: Option<String>,
        /// Also uninstall the apps that are not in the config. The list is shown
        /// first and needs a confirmation.
        #[arg(long)]
        enforce: bool,
        /// Run just these parts: install, update, remove (the apps the config
        /// marks for removal) and enforce (the apps outside the config, listed
        /// and confirmed first).
        #[arg(long, value_delimiter = ',', value_enum)]
        only: Vec<ApplyPart>,
        /// Restrict to these packages (a subset of the plan).
        #[arg(long, value_delimiter = ',')]
        packages: Vec<String>,
        /// Do not ask before `--enforce` removes apps.
        #[arg(short, long)]
        yes: bool,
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
/// Press `keys` on `device` through this host's adb server.
async fn press_keys(
    token_file: &std::path::Path,
    strict: bool,
    url: &str,
    tools: &connect::Tools,
    device: String,
    keys: &[keycodes::Key],
    yes: bool,
) -> Result<()> {
    let session =
        connect::Session::new(HubClient::new(url, token_file), tools.clone(), yes).await?;
    let id = pick(&session.client, Some(device), strict, tools).await?;
    session.press(&id, keys).await?;
    let names: Vec<&str> = keys.iter().map(|k| k.name).collect();
    style::success(&format!("pressed {} on {id}", names.join(", ")));
    Ok(())
}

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
        .with_writer(std::io::stderr)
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
            all,
            user,
            system,
            filter,
        } => {
            let client = HubClient::new(&url, &cli.token_file);
            let device = pick(&client, device, cli.strict, &tools).await?;
            let apps = client.apps(&device, refresh).await?;
            let facts = match client.inventory(&device).await {
                Ok(f) => f,
                Err(err) => {
                    style::warn(&format!("versions and states are not available: {err:#}"));
                    Vec::new()
                }
            };
            let kind = match (user, system) {
                (true, _) => apps::list::Kind::User,
                (_, true) => apps::list::Kind::System,
                _ => apps::list::Kind::All,
            };
            let mut rows = apps::list::merge(&apps, &facts, all);
            rows.retain(|r| kind.allows(r) && r.matches(filter.as_deref().unwrap_or_default()));
            apps::list::Sort::Label.apply(&mut rows);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&render::apps_json(&rows))?
                );
            } else {
                print!("{}", render::apps_rows_table(&rows, &out));
            }
            Ok(())
        }
        Commands::App {
            device,
            package,
            action,
            yes,
            no_wait,
        } => {
            let client = HubClient::new(&url, &cli.token_file);
            let id = pick(&client, Some(device), cli.strict, &tools).await?;
            app_command(&client, &id, &package, action, yes, no_wait).await
        }
        Commands::Jobs { device, json } => {
            let client = HubClient::new(&url, &cli.token_file);
            let device = match device {
                Some(d) => Some(pick(&client, Some(d), cli.strict, &tools).await?),
                None => None,
            };
            let jobs = client.app_jobs(device.as_deref()).await?;
            let dj = client.declaroid_jobs(device.as_deref()).await?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "apps": jobs,
                        "declaroid": dj,
                    }))?
                );
            } else if jobs.is_empty() && dj.is_empty() {
                println!("no app actions or declaroid runs running or recent");
            } else {
                for j in &dj {
                    let state = if !j.done {
                        format!("running {}/{}", j.finished_count(), j.items.len())
                    } else if j.ok {
                        "done".to_owned()
                    } else {
                        format!("failed ({} apps)", j.failed().len())
                    };
                    println!(
                        "{}  {}  declaroid {}  {state}",
                        j.id,
                        j.device,
                        j.spec.only.join(",")
                    );
                }
                for j in &jobs {
                    let state = if j.done {
                        "done".to_owned()
                    } else {
                        format!("running {}/{}", j.finished_count(), j.items.len())
                    };
                    println!(
                        "{}  {}  {}  {state}  {}/{} ok  {}",
                        j.id,
                        j.device,
                        j.action.as_str(),
                        j.ok_count(),
                        j.items.len(),
                        j.items
                            .iter()
                            .map(|i| i.package.as_str())
                            .collect::<Vec<_>>()
                            .join(" ")
                    );
                }
            }
            Ok(())
        }
        Commands::Apk { action } => match action {
            ApkCommand::Inspect { files, json, icon } => {
                apk_inspect_command(&files, json, icon.as_deref(), &out)
            }
        },
        Commands::Declaroid { action } => {
            let client = HubClient::new(&url, &cli.token_file);
            match action {
                DeclaroidSubcommand::Diff { device } => {
                    let device = pick(&client, device, cli.strict, &tools).await?;
                    declaroid::diff_command(&client, &device).await
                }
                DeclaroidSubcommand::Show {
                    device,
                    package,
                    json,
                } => {
                    let device = pick(&client, Some(device), cli.strict, &tools).await?;
                    declaroid::show_command(&client, &device, &package, json).await
                }
                DeclaroidSubcommand::Apply {
                    device,
                    enforce,
                    only,
                    packages,
                    yes,
                } => {
                    let device = pick(&client, device, cli.strict, &tools).await?;
                    let args = declaroid::ApplyArgs {
                        enforce,
                        only: only
                            .into_iter()
                            .map(|p| {
                                clap::ValueEnum::to_possible_value(&p)
                                    .unwrap()
                                    .get_name()
                                    .to_owned()
                            })
                            .collect(),
                        packages,
                        yes,
                    };
                    declaroid::apply_command(&client, &device, args).await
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
        Commands::Disconnect { device } => {
            let client = HubClient::new(&url, &cli.token_file);
            let device = pick(&client, device, cli.strict, &tools).await?;
            let msg = client.disconnect(&device).await?;
            println!(
                "{}",
                if msg.is_empty() {
                    format!("disconnected {device}")
                } else {
                    msg
                }
            );
            Ok(())
        }
        Commands::Scrcpy {
            device,
            notify,
            yes,
            audio,
            args,
        } => {
            let session =
                connect::Session::new(HubClient::new(&url, &cli.token_file), tools.clone(), yes)
                    .await?;
            let device = pick(&session.client, device, cli.strict, &tools).await?;
            let code = session.scrcpy(&device, &args, notify, audio).await?;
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
        Commands::Key { device, keys, yes } => {
            let keys = keycodes::resolve(&keys).map_err(|e| anyhow::anyhow!(e))?;
            press_keys(
                &cli.token_file,
                cli.strict,
                &url,
                &tools,
                device,
                &keys,
                yes,
            )
            .await
        }
        Commands::Volume {
            device,
            change,
            yes,
        } => {
            let session =
                connect::Session::new(HubClient::new(&url, &cli.token_file), tools.clone(), yes)
                    .await?;
            let id = pick(&session.client, Some(device), cli.strict, &tools).await?;
            let v = session.volume(&id, change).await?;
            let state = if v.muted { ", muted" } else { "" };
            println!("{}/{} ({}%){state}", v.level, v.max, v.percent());
            Ok(())
        }
        Commands::Screen { device, state, yes } => {
            let name = match state {
                ScreenState::On => "wake",
                ScreenState::Off => "sleep",
            };
            let keys = keycodes::resolve(&[name]).map_err(|e| anyhow::anyhow!(e))?;
            press_keys(
                &cli.token_file,
                cli.strict,
                &url,
                &tools,
                device,
                &keys,
                yes,
            )
            .await
        }
        Commands::Join(args) => {
            join_command(&HubClient::new(&url, &cli.token_file), args, &out).await
        }
        Commands::Scan(args) => {
            let client = HubClient::new(&url, &cli.token_file);
            scan_command(&client, args, &out).await
        }
        Commands::Screenshot {
            device,
            output,
            force_scrcpy,
            screencap,
            copy,
            open,
            yes,
        } => {
            let mode = if force_scrcpy {
                screenshot::Mode::Scrcpy
            } else if screencap {
                screenshot::Mode::Screencap
            } else {
                screenshot::Mode::Auto
            };
            let client = HubClient::new(&url, &cli.token_file);
            let (id, shot) = if client.is_node() {
                // A node has no hub API: capture here, through the relay.
                let session = connect::Session::new(client, tools.clone(), yes).await?;
                let id = pick(&session.client, device, cli.strict, &tools).await?;
                let shot = session.screenshot(&id, mode).await?;
                (id, shot)
            } else {
                let id = pick(&client, device, cli.strict, &tools).await?;
                let shot = client.screenshot(&id, mode).await?;
                (id, shot)
            };
            let line = format!("screenshot of {id} {}", shot.describe());
            if shot.reason.contains("failed") {
                style::warn(&line);
            } else {
                style::success(&line);
            }
            deliver_screenshot(&id, &shot, output.as_deref(), copy, open, &out).await
        }
        Commands::Install {
            device,
            files,
            no_replace,
            downgrade,
            grant,
            dry_run,
        } => {
            let client = HubClient::new(&url, &cli.token_file);
            let id = pick(&client, Some(device), cli.strict, &tools).await?;
            let opts = apps::install::InstallOpts {
                replace: !no_replace,
                downgrade,
                grant,
            };
            install_command(&client, &id, &files, opts, dry_run, &out).await
        }
        Commands::PwaIcon {
            device,
            app,
            badge,
            fit,
            image,
            reset,
            json,
        } => {
            let client = HubClient::new(&url, &cli.token_file);
            let id = pick(&client, device, cli.strict, &tools).await?;
            pwa_icon_command(&client, &id, app.as_deref(), badge, fit, image, reset, json).await
        }
        Commands::Lastshot {
            device,
            output,
            json,
        } => {
            let client = HubClient::new(&url, &cli.token_file);
            let id = pick(&client, device, cli.strict, &tools).await?;
            lastshot_command(&client, &id, output.as_deref(), json, &out).await
        }
        Commands::Logcat {
            device,
            app,
            foreground,
            level,
            tag,
            exclude_tag,
            grep,
            since,
            until,
            buffer,
            dump,
            max,
            tail,
            crashes,
            json,
            clear,
            yes,
        } => {
            let session =
                connect::Session::new(HubClient::new(&url, &cli.token_file), tools.clone(), yes)
                    .await?;
            let device = pick(&session.client, device, cli.strict, &tools).await?;
            let join = |v: Vec<String>| (!v.is_empty()).then(|| v.join(","));
            let query = logcat::Query {
                level,
                tag: join(tag),
                exclude_tag: join(exclude_tag),
                q: grep,
                since,
                until,
                buffer: join(buffer),
                dump: dump.then(|| "1".to_owned()),
                max,
                crashes: crashes.then(|| "1".to_owned()),
                tail,
                ..logcat::Query::default()
            };
            let args = logcat::cli::Args {
                apps: app,
                foreground,
                query,
                json,
                clear,
            };
            logcat::cli::run(&session, &device, args, &out).await
        }
        Commands::Vibrations { device, json, yes } => {
            let session =
                connect::Session::new(HubClient::new(&url, &cli.token_file), tools.clone(), yes)
                    .await?;
            let device = pick(&session.client, device, cli.strict, &tools).await?;
            vibration::run(&session, &device, json, &out).await
        }
        Commands::Notifications {
            device,
            all,
            hidden,
            no_silent,
            no_system,
            keys,
            json,
        } => {
            let client = HubClient::new(&url, &cli.token_file);
            let device = pick(&client, device, cli.strict, &tools).await?;
            let opts = notifcmd::ListOpts {
                all,
                hidden,
                no_silent,
                no_system,
                keys,
                json,
            };
            notifcmd::list(&client, &device, opts, &out).await
        }
        Commands::Notification { action } => {
            let client = HubClient::new(&url, &cli.token_file);
            match action {
                NotificationAction::Hide(args) => {
                    let device =
                        pick(&client, Some(args.device.clone()), cli.strict, &tools).await?;
                    let line = notifcmd::set(&client, &device, args.what(), true).await?;
                    style::success(&line);
                    Ok(())
                }
                NotificationAction::Unhide(args) => {
                    let device =
                        pick(&client, Some(args.device.clone()), cli.strict, &tools).await?;
                    let line = notifcmd::set(&client, &device, args.what(), false).await?;
                    style::success(&line);
                    Ok(())
                }
                NotificationAction::Rules { device, json } => {
                    let device = pick(&client, Some(device), cli.strict, &tools).await?;
                    notifcmd::rules(&client, &device, json, &out).await
                }
            }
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

/// `adbhub join` and its subcommands.
async fn join_command(client: &HubClient, args: JoinArgs, out: &style::Style) -> Result<()> {
    match args.action {
        Some(JoinAction::List { json }) => {
            let phones = client.joins().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&phones)?);
                return Ok(());
            }
            if phones.is_empty() {
                println!("No phone has joined yet: run `adbhub join`.");
            }
            let now = scan::service::unix_now();
            for p in &phones {
                let paint = if p.connected {
                    style::Paint::Green
                } else {
                    style::Paint::Dim
                };
                println!(
                    "{}  {}  {}",
                    p.id,
                    out.paint(paint, &out.with_icon(style::Glyph::Phone, &p.name)),
                    out.paint(style::Paint::Dim, &render::joined_detail(p, now))
                );
            }
        }
        Some(JoinAction::Remove { id }) => {
            client.join_remove(&id).await?;
            println!(
                "{}",
                out.paint(style::Paint::Green, &format!("removed {id}"))
            );
        }
        None => {
            let code = client.join_code(args.device.as_deref()).await?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&code)?);
                return Ok(());
            }
            for line in qr::lines(&code.url)? {
                if out.color {
                    println!("\x1b[38;2;255;255;255;48;2;0;0;0m{line}\x1b[0m");
                } else {
                    println!("{line}");
                }
            }
            println!("{}", code.url);
            let note = format!(
                "Scan it with the phone's camera. Works once, for {} minutes.",
                code.expires_in / 60
            );
            println!("{}", out.paint(style::Paint::Dim, &note));
        }
    }
    Ok(())
}

/// `adbhub scan` and its subcommands.
async fn scan_command(client: &HubClient, args: ScanArgs, out: &style::Style) -> Result<()> {
    use scan::api::{ScanEvent, ScanRequest};
    let node = args.node.as_deref();
    match args.action {
        Some(ScanAction::Dismiss { target, undo }) => {
            client.scan_dismiss(node, &target, undo).await?;
            println!(
                "{} {target}",
                out.paint(
                    style::Paint::Green,
                    if undo { "restored" } else { "dismissed" }
                )
            );
            return Ok(());
        }
        Some(ScanAction::Connect { target }) => {
            let message = client.scan_connect(node, &target).await?;
            println!("{}", out.paint(style::Paint::Green, &message));
            return Ok(());
        }
        None => {}
    }
    if args.cached {
        let overview = client.scan_overview().await?;
        anyhow::ensure!(overview.enabled, "scanning is disabled (scan.enable)");
        let hosts: Vec<_> = overview
            .hosts
            .iter()
            .filter(|h| match node {
                Some(n) => h.host == n || (n == "local" && h.local),
                None => h.scanned_at.is_some(),
            })
            .collect();
        anyhow::ensure!(
            node.is_none() || !hosts.is_empty(),
            "unknown scan host {}",
            node.unwrap_or_default()
        );
        if args.json {
            println!("{}", serde_json::to_string_pretty(&hosts)?);
            return Ok(());
        }
        if hosts.is_empty() {
            println!("No scan results yet: run `adbhub scan`.");
        }
        let now = scan::service::unix_now();
        for (i, host) in hosts.iter().enumerate() {
            if i > 0 {
                println!();
            }
            let when = host.scanned_at.map_or("never scanned".to_owned(), |t| {
                format!("scanned {}", render::ago(now, t))
            });
            println!(
                "{}  {}",
                out.paint(
                    style::Paint::Bold,
                    &out.with_icon(style::Glyph::Node, &host.host)
                ),
                out.paint(style::Paint::Dim, &when)
            );
            let hidden = print_scan_rows(&host.results, args.show_connected, out);
            if hidden > 0 {
                let note = hidden_note(hidden);
                println!(
                    "{}",
                    out.paint(style::Paint::Dim, note.trim_start_matches(" · "))
                );
            }
        }
        return Ok(());
    }

    let req = ScanRequest {
        host: args.node.clone(),
        opts: scan::scanner::ScanOpts {
            subnets: args.subnets,
            ports: args.ports,
        },
    };
    let live = !args.json && std::io::IsTerminal::is_terminal(&std::io::stderr());
    let st = style::Style::for_stderr(style::Mode::Auto, style::Mode::Auto);
    let outcome = client
        .scan_run(&req, |ev| {
            if let (true, ScanEvent::Progress(p)) = (live, ev) {
                let text = match p.phase.as_str() {
                    "remote" => "waiting for the node".to_owned(),
                    "mdns" => "browsing mDNS".to_owned(),
                    _ => format!("probing {}/{}", p.done, p.total),
                };
                eprint!(
                    "\r\x1b[2K{} {text} · {} found",
                    st.with_icon(style::Glyph::Scan, "scanning"),
                    p.found
                );
            }
        })
        .await;
    if live {
        eprint!("\r\x1b[2K");
    }
    let outcome = outcome?;
    for problem in &outcome.problems {
        style::warn(problem);
    }
    if args.json {
        println!("{}", serde_json::to_string_pretty(&outcome)?);
        return Ok(());
    }
    if outcome.results.is_empty() {
        println!("No ADB devices found on {}.", outcome.host);
        return Ok(());
    }
    let hidden = print_scan_rows(&outcome.results, args.show_connected, out);
    println!(
        "{}",
        out.paint(
            style::Paint::Dim,
            &format!(
                "{} on {} · {} new{}",
                outcome.results.len() - hidden,
                outcome.host,
                outcome.new,
                hidden_note(hidden)
            )
        )
    );
    Ok(())
}

/// ` · 4 connected hidden (--show-connected)`, or nothing.
fn hidden_note(hidden: usize) -> String {
    if hidden == 0 {
        String::new()
    } else {
        format!(" · {hidden} connected hidden (--show-connected)")
    }
}

/// Print the table without the connected devices (unless asked for); returns how many
/// were left out.
fn print_scan_rows(rows: &[scan::store::Row], show_connected: bool, out: &style::Style) -> usize {
    let (shown, hidden) = scan::store::visible_rows(rows, show_connected);
    if shown.is_empty() {
        println!("{}", out.paint(style::Paint::Dim, "no ADB devices found"));
    } else {
        let shown: Vec<scan::store::Row> = shown.into_iter().cloned().collect();
        print!("{}", render::scan_table(&shown, out));
    }
    hidden
}

/// A switch given as `on` or `off`.
#[derive(Clone, Copy, clap::ValueEnum)]
enum OnOff {
    On,
    Off,
}

/// `adbhub pwa-icon`: change (the flags given) and print the icon settings.
#[allow(clippy::too_many_arguments)]
async fn pwa_icon_command(
    client: &HubClient,
    id: &str,
    app: Option<&str>,
    badge: Option<OnOff>,
    fit: Option<pwa_icon::Fit>,
    image: Option<PathBuf>,
    reset: bool,
    json: bool,
) -> Result<()> {
    let patch = pwa_icon::Patch {
        badge: badge.map(|b| matches!(b, OnOff::On)),
        fit,
    };
    let mut view = client.pwa_icon(id, app).await?;
    if let Some(path) = image {
        let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        view = client.pwa_icon_upload(id, app, bytes).await?;
    }
    if reset {
        view = client.pwa_icon_reset(id, app).await?;
    }
    if patch.badge.is_some() || patch.fit.is_some() {
        view = client.pwa_icon_set(id, app, &patch).await?;
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&view)?);
    } else {
        let what = app.map_or_else(|| id.to_owned(), |app| format!("{id} / {app}"));
        println!(
            "{what}: badge {}, fit {}, picture {}",
            if view.badge { "on" } else { "off" },
            if view.fit == pwa_icon::Fit::Cover {
                "cover"
            } else {
                "contain"
            },
            if view.custom { "custom" } else { "default" },
        );
    }
    Ok(())
}

/// `adbhub lastshot`: save the hub's stored last screen-on picture of `id`.
/// What an app is and how it compares with the device, for the terminal.
fn print_upload(up: &apk::api::UploadInfo, out: &style::Style) {
    for p in &up.packages {
        print!("{}", render::package_report(p, out));
    }
}

/// Uploads `files` (the hub reads and keeps them), shows what they are and
/// installs the apps they make up. Fails when any install did.
async fn install_command(
    client: &HubClient,
    id: &str,
    files: &[PathBuf],
    opts: apps::install::InstallOpts,
    dry_run: bool,
    out: &style::Style,
) -> Result<()> {
    use std::io::IsTerminal;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    let live = std::io::stderr().is_terminal();
    let mut tokens: Vec<String> = Vec::new();
    let mut apps_seen: Vec<apk::api::PackageInfo> = Vec::new();
    let mut failed = 0usize;
    for path in files {
        let name = path.display().to_string();
        let size = std::fs::metadata(path).map_or(0, |m| m.len());
        let sent = Arc::new(AtomicU64::new(0));
        let ticker = live.then(|| {
            let (sent, name) = (sent.clone(), name.clone());
            tokio::spawn(async move {
                loop {
                    let done = sent.load(Ordering::Relaxed);
                    let pct = (done * 100).checked_div(size).unwrap_or(0);
                    eprint!("\r\x1b[2Kuploading {name}: {pct}%");
                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                }
            })
        });
        let result = client.inspect_upload(Some(id), path, sent).await;
        if let Some(t) = ticker {
            t.abort();
            eprint!("\r\x1b[2K");
        }
        match result {
            Ok(up) => {
                print_upload(&up, out);
                apps_seen.extend(up.packages.iter().cloned());
                tokens.push(up.token);
            }
            Err(err) => {
                failed += 1;
                style::error(&format!("{name}: {err:#}"));
            }
        }
    }
    let discard_all = |tokens: Vec<String>| async move {
        for t in tokens {
            let _ = client.discard_upload(&t).await;
        }
    };
    // Splits given as separate files are one app: the hub groups them by package.
    let blocked: Vec<String> = apps_seen
        .iter()
        .filter(|p| p.blocked())
        .map(|p| {
            format!(
                "{}: {}",
                p.title(),
                p.issues().first().cloned().unwrap_or_default()
            )
        })
        .collect();
    if tokens.is_empty() || dry_run || !blocked.is_empty() {
        discard_all(tokens).await;
        for b in &blocked {
            style::error(b);
        }
        anyhow::ensure!(failed == 0 && blocked.is_empty(), "nothing was installed");
        return Ok(());
    }
    let results = client.install_staged(id, &tokens, opts).await?;
    for r in &results {
        if r.ok {
            style::success(&format!(
                "{}: installed on {id}",
                r.label.as_deref().unwrap_or(&r.package)
            ));
            for w in &r.warnings {
                style::warn(w);
            }
        } else {
            failed += 1;
            let hint = match r.retry.as_deref() {
                Some("downgrade") if !opts.downgrade => " (retry with --downgrade)",
                _ => "",
            };
            let code = r
                .code
                .as_ref()
                .map(|c| format!(" [{c}]"))
                .unwrap_or_default();
            style::error(&format!(
                "{}: {}{code}{hint}",
                r.label.as_deref().unwrap_or(&r.package),
                r.message
            ));
        }
    }
    discard_all(tokens).await;
    anyhow::ensure!(failed == 0, "{failed} install(s) failed");
    Ok(())
}

/// `adbhub apk inspect`: read files locally and print what they hold.
fn apk_inspect_command(
    files: &[PathBuf],
    json: bool,
    icon: Option<&std::path::Path>,
    out: &style::Style,
) -> Result<()> {
    let scratch = apk::stage::user_cache_dir().join(format!("inspect-{}", std::process::id()));
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(scratch.clone());
    let mut all = Vec::new();
    for (n, f) in files.iter().enumerate() {
        let name = f
            .file_name()
            .and_then(|n| n.to_str())
            .with_context(|| format!("{} has no usable file name", f.display()))?;
        all.extend(
            apk::bundle::load(f, name, &scratch.join(n.to_string()))
                .with_context(|| f.display().to_string())?,
        );
    }
    let packages = apk::bundle::merge(all);
    if let Some(path) = icon {
        let png = packages
            .iter()
            .find_map(|p| p.icon.as_ref())
            .context("the APK has no launcher icon to extract")?;
        std::fs::write(path, png).with_context(|| format!("writing {}", path.display()))?;
    }
    let infos: Vec<_> = packages
        .iter()
        .map(|p| apk::api::describe(p, None, None))
        .collect();
    if json {
        println!("{}", serde_json::to_string_pretty(&infos)?);
    } else {
        for i in &infos {
            print!("{}", render::package_report(i, out));
        }
    }
    Ok(())
}

/// `adbhub app DEVICE PACKAGE ACTION`.
async fn app_command(
    client: &HubClient,
    id: &str,
    package: &str,
    verb: AppVerb,
    yes: bool,
    no_wait: bool,
) -> Result<()> {
    use std::io::IsTerminal;
    anyhow::ensure!(
        apps::admin::is_valid_package(package),
        "{package:?} is not a package name (see `adbhub apps {id}`)"
    );
    if let Some(warning) = verb.action().confirm_question()
        && !yes
    {
        anyhow::ensure!(
            std::io::stdin().is_terminal(),
            "{} {package} needs --yes when there is no terminal to ask on",
            warning
        );
        eprint!("{warning} {package} on {id}? [y/N] ");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        anyhow::ensure!(
            matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"),
            "cancelled"
        );
    }
    if no_wait {
        let job = client
            .app_job_start(id, verb.action().as_str(), &[package.to_owned()])
            .await?;
        println!("{}", job.id);
        return Ok(());
    }
    eprintln!("{package} on {id}: working...");
    let results = client
        .app_action(id, verb.action().as_str(), &[package.to_owned()])
        .await?;
    let r = results.first().context("the hub answered nothing")?;
    anyhow::ensure!(r.ok, "{}", r.output.trim());
    let text = if r.output.starts_with("already") {
        r.output.trim()
    } else {
        verb.action().done_text()
    };
    style::success(&format!("{package} on {id}: {text}"));
    Ok(())
}
async fn lastshot_command(
    client: &HubClient,
    id: &str,
    output: Option<&std::path::Path>,
    json: bool,
    out: &style::Style,
) -> Result<()> {
    use std::io::{IsTerminal, Write};
    let (jpeg, at) = client.lastshot(id).await?.ok_or_else(|| {
        anyhow::anyhow!(
            "no stored screenshot of {id}: the hub keeps one only after the screen was on \
             while it was watched (use `adbhub screenshot` for a new one)"
        )
    })?;
    let age = render::ago(lastshot::now_secs(), at);
    if output == Some(std::path::Path::new("-")) {
        anyhow::ensure!(!json, "--json needs a file: leave out `-o -`");
        anyhow::ensure!(
            !std::io::stdout().is_terminal(),
            "refusing to write a JPEG to the terminal: redirect stdout or give a file with -o"
        );
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(&jpeg)?;
        stdout.flush()?;
        style::success(&format!("last screenshot of {id}, taken {age}"));
        return Ok(());
    }
    let path = output.map_or_else(
        || PathBuf::from(lastshot::file_name(id, at)),
        std::path::Path::to_path_buf,
    );
    tokio::fs::write(&path, &jpeg)
        .await
        .map_err(|e| anyhow::anyhow!("writing {}: {e}", path.display()))?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&lastshot::json(id, at, &path))?
        );
    } else {
        style::success(&format!("last screenshot of {id}, taken {age}"));
        println!(
            "{}",
            out.paint(style::Paint::Green, &path.display().to_string())
        );
    }
    Ok(())
}

/// Hand a screenshot to where the options say: stdout, a file, the clipboard,
/// the viewer or the terminal itself.
async fn deliver_screenshot(
    id: &str,
    shot: &screenshot::Shot,
    output: Option<&std::path::Path>,
    copy: bool,
    open: bool,
    out: &style::Style,
) -> Result<()> {
    use std::io::{IsTerminal, Write};
    if output == Some(std::path::Path::new("-")) {
        anyhow::ensure!(
            !std::io::stdout().is_terminal(),
            "refusing to write a PNG to the terminal: redirect stdout or give a file with -o"
        );
        let mut stdout = std::io::stdout().lock();
        stdout.write_all(&shot.png)?;
        stdout.flush()?;
        if copy {
            let tool = imgout::copy_to_clipboard(&shot.png).await?;
            style::success(&format!("copied to the clipboard ({tool})"));
        }
        return Ok(());
    }
    let mut saved = None;
    if let Some(path) = output {
        tokio::fs::write(path, &shot.png)
            .await
            .map_err(|e| anyhow::anyhow!("writing {}: {e}", path.display()))?;
        saved = Some(path.to_path_buf());
    } else if open {
        let path = std::env::temp_dir().join(screenshot::file_name(id));
        tokio::fs::write(&path, &shot.png).await?;
        saved = Some(path);
    }
    if copy {
        let tool = imgout::copy_to_clipboard(&shot.png).await?;
        style::success(&format!("copied to the clipboard ({tool})"));
    }
    if output.is_none() && !open && !imgout::show_inline(&shot.png)? && !copy {
        // This terminal cannot show it: keep it as a file instead.
        let path = PathBuf::from(screenshot::file_name(id));
        tokio::fs::write(&path, &shot.png).await?;
        saved = Some(path);
    }
    if let Some(path) = &saved {
        println!(
            "{}",
            out.paint(style::Paint::Green, &path.display().to_string())
        );
    }
    if open && let Some(path) = &saved {
        imgout::open_file(path)?;
    }
    Ok(())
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
            // A node scans in the background only when asked to (scan.interval);
            // one that also serves the web UI scans through the hub's task below.
            if !cfg.web.enable
                && let Some(every) = scan::periodic::effective_interval(&cfg.scan, false)?
            {
                scan::periodic::spawn_node(scan.clone(), client.clone(), every);
            }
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
    let joins = join::JoinHub::load(&cfg.cache_dir).await?;
    registry.set_joins(joins.clone());
    registry.spawn_tracker();

    let proxies = proxy::spawn_proxies(&cfg, &registry).await?;
    if let Some(ctx) = &hub_ctx {
        ctx.set_services(Arc::new(proxy::ClusterServices::new(
            &cfg, &registry, proxies,
        )));
    }

    let scrcpy_jar = scrcpy::find_scrcpy_server_jar(cfg.scrcpy_server_jar.as_deref()).ok();
    let apps = AppCatalog::new(cfg.cache_dir.clone(), scrcpy_jar);

    let scan = scan.map(|svc| scan::hub::ScanHub::new(svc, hub_ctx.clone(), registry.clone()));
    let state = Arc::new(AppState {
        config: cfg.clone(),
        registry,
        apps,
        staging: apk::stage::Stage::new(cfg.cache_dir.join("install-spool")),
        qr_sessions: Default::default(),
        push: push::Push::load(&cfg.cache_dir)?,
        scan,
        streams: Default::default(),
        keep_awake: keepawake::KeepAwake::load(&cfg.cache_dir),
        unmute: unmute::Unmute::load(&cfg.cache_dir),
        hidden: hidden::HiddenStore::load(&cfg.cache_dir),
        joins,
        declaroid_jobs: Default::default(),
    });
    keepawake::spawn_recovery(state.clone());
    unmute::spawn_recovery(state.clone());
    notify::spawn(state.clone());
    appsync::spawn(
        state.clone(),
        match cfg.apps.refresh_interval.as_deref() {
            Some(text) => scan::periodic::parse_interval_named("apps.refresh_interval", text)?,
            None => Some(appsync::DEFAULT_INTERVAL),
        },
    );
    if let Some(scan) = &state.scan {
        if let Some(ctx) = &hub_ctx {
            scan.spawn_node_reports(ctx);
        }
        scan::hub::spawn_push(scan, state.push.clone());
        // The hub scans every hour unless told otherwise; a host that also is a
        // node of another hub does not, like any node.
        let hub_default = cfg.cluster.hub.is_none();
        if let Some(every) = scan::periodic::effective_interval(&cfg.scan, hub_default)? {
            scan::periodic::spawn_hub(scan.clone(), every);
        }
    }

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
