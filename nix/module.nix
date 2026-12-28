{ self }:
{
  config,
  lib,
  pkgs,
  ...
}:
let
  inherit (lib)
    filterAttrs
    mapAttrs'
    mkEnableOption
    mkIf
    mkMerge
    mkOption
    nameValuePair
    types
    ;

  cfg = config.services.adbhub;
  adb = lib.getExe' cfg.adbPackage "adb";
  tomlFormat = pkgs.formats.toml { };

  deviceModule =
    { name, ... }:
    {
      options = {
        enable = mkEnableOption "managing this device in adbhub" // {
          default = true;
        };

        match = mkOption {
          type = types.str;
          default = name;
          description = "Case-insensitive substring of serial, model, product, or device codename.";
        };

        label = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Optional display label for the web UI and PWA icon badges.";
        };

        imageUrl = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Optional device photo URL shown in the web UI device list.";
        };

        preferUsb = mkOption {
          type = types.bool;
          default = true;
          description = "Prefer USB transport when the device is connected more than once.";
        };

        usbSelfHeal = mkOption {
          type = types.bool;
          default = true;
          description = ''
            Self-heal a stuck USB transport. When the device is online over the network and
            reports a USB host connection, but adb lists no USB transport for two consecutive
            checks (60 s apart), adbhub restarts adbd on the device (at most once per 10 minutes;
            needs root, the brief loss of the network session is recovered by `connect`).
            Without root the condition is only logged and shown as `usb_stuck` in the API.
          '';
        };

        connect = mkOption {
          type = types.coercedTo types.str lib.singleton (types.listOf types.str);
          default = [ ];
          description = "Ordered adb connect fallback targets (Wi-Fi ADB, reverse SSH tunnels).";
        };

        declaroidConfig = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Optional per-device declaroid config path.";
        };

        server = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = ''
            Pins the device to one cluster node (a name from `cluster.nodes`). Null: the
            device is matched on every server (this host's adb server and all connected
            nodes) and shows up wherever it is plugged in.
          '';
        };

        pinCommand = mkOption {
          type = types.nullOr types.str;
          default = null;
          description = "Optional host command printing the device unlock PIN/password to stdout.";
        };

        rbwPin = mkOption {
          type = types.nullOr (
            types.submodule {
              options = {
                itemId = mkOption {
                  type = types.str;
                  description = "Bitwarden/rbw item UUID granted to the adbhub rbw API client.";
                };
                field = mkOption {
                  type = types.str;
                  default = "password";
                  description = "Granted rbw field token (e.g. password or custom/pin).";
                };
                account = mkOption {
                  type = types.nullOr types.str;
                  default = null;
                  description = "Optional rbw account override (sent in X-Rbw-Account).";
                };
              };
            }
          );
          default = null;
          description = "Least-privilege rbw Remote Field API reference for device PIN unlock.";
        };

        relayPort = mkOption {
          type = types.nullOr types.port;
          default = null;
          description = ''
            Hub side: pin the loopback port cluster nodes relay this device on (default:
            `cluster.hub.relayPortBase` plus the device's position among all configured IDs).
          '';
        };

        autoStream = mkOption {
          type = types.bool;
          default = false;
          description = ''
            Start the stream as soon as the web UI's Screen tab opens (and when the device is
            selected there), instead of showing a still picture with a Start button first.
            Starting a stream wakes the device and keeps it awake, so this is off by default.
            Never while the page is hidden. Each browser can override it per device in
            "Stream settings" (or with the switch under the Start button).
          '';
        };

        unmuteForAudio = mkOption {
          type = types.bool;
          default = true;
          description = ''
            While a stream with audio runs, unmute the device's media stream and put the mute
            back when the last such stream ends (a muted device forwards silence). Only the mute
            flag is touched, never the volume level. Turn it off to leave the device's mute alone.
          '';
        };

        confirm = {
          connect = mkOption {
            type = types.nullOr types.bool;
            default = null;
            description = ''
              Ask before connecting to the device: the web UI shows a "Connect to <label>?" dialog
              before a screen or remote-app stream (once per page session), `adbhub scrcpy` and `key`
              ask on the terminal (or in a dialog; `--yes` answers; plain adb, as in `adbhub connect`
              and `shell`, never asks), and the stream endpoint refuses clients that did not confirm.
              Null (the default): on for a TV (turning one on is far more invasive than waking a
              phone), off for other devices. An explicit value always wins.
            '';
          };

          unlock = mkOption {
            type = types.nullOr types.bool;
            default = null;
            description = ''
              Never unlock the device automatically (the web UI's auto-unlock): a prompt with an
              Unlock button is shown instead. The manual Unlock action still works. Null (the
              default): on for a TV, off for other devices.
            '';
          };
        };

        commands = mkOption {
          type = types.attrsOf (
            types.submodule (
              { name, ... }:
              {
                options = {
                  label = mkOption {
                    type = types.str;
                    default = name;
                    description = "Display label for the custom command button.";
                  };
                  exec = mkOption {
                    type = types.str;
                    description = "Shell command executed via sh -lc on the hub host.";
                  };
                  autoOnOfflineSelect = mkOption {
                    type = types.bool;
                    default = false;
                    description = "Automatically execute when the user selects this device while offline.";
                  };
                  role = mkOption {
                    type = types.nullOr (types.enum [ "connect" ]);
                    default = null;
                    description = ''
                      What the command is for. `connect` marks the device's connect command
                      (implied by `autoOnOfflineSelect`): while the device is online the web UI
                      hides it and offers "Disconnect" in its place.
                    '';
                  };
                };
              }
            )
          );
          default = { };
          description = "Custom host commands exposed as actions for this device.";
        };

        proxy = {
          enable = mkEnableOption "direct ADB TCP proxy for this device" // {
            default = true;
          };

          port = mkOption {
            type = types.nullOr types.port;
            default = null;
            description = "TCP port that remote clients `adb connect` to.";
          };

          listen = mkOption {
            type = types.nullOr types.str;
            default = null;
            example = "127.0.0.1";
            description = ''
              Bind address for the proxy listener. Null: `proxyListen`, else `0.0.0.0`.
              The port gives unauthenticated adb to whoever can reach it, and hosts often trust
              their mesh interfaces in the firewall: with the cluster channel (which nodes use
              instead of this port) set it to `127.0.0.1`.
            '';
          };

          address = mkOption {
            type = types.nullOr types.str;
            default = null;
            description = "Same as `listen` (older name); `listen` wins.";
          };

          interfaces = mkOption {
            type = types.listOf types.str;
            default = [ ];
            description = "Network interfaces to bind with SO_BINDTODEVICE.";
          };

          openFirewall = mkOption {
            type = types.bool;
            default = false;
            description = "Open proxy port in the firewall.";
          };
        };

        reverseTunnel = {
          port = mkOption {
            type = types.nullOr types.port;
            default = null;
            description = "Loopback port accepted for the device's reverse SSH tunnel.";
          };

          authorizedKeys = mkOption {
            type = types.listOf types.str;
            default = [ ];
            description = "SSH public keys allowed to open the reverse tunnel.";
          };
        };
      };
    };

  enabledDevices = filterAttrs (_: d: d.enable) cfg.devices;
  tunnelDevices = filterAttrs (_: d: d.reverseTunnel.port != null) enabledDevices;
  tunnelUser = name: "adb-tunnel-${name}";
  needsNetRaw = lib.any (d: d.proxy.interfaces != [ ]) (lib.attrValues enabledDevices);

  inherit (cfg) cluster;
  hubMode = cluster.listen != [ ];
  nodeMode = cluster.hub.routes != [ ];
  # Credentials are copied into the unit's credential directory, so the PSK file
  # may be readable by root only (e.g. a SOPS secret).
  pskPath = "/run/credentials/adbhub.service/cluster-psk";
  listenAddr =
    a:
    if lib.hasInfix ":" a then "[${a}]:${toString cluster.port}" else "${a}:${toString cluster.port}";

  proxyBind = d: if d.proxy.listen != null then d.proxy.listen else d.proxy.address;

  configFile = tomlFormat.generate "adbhub.toml" (
    {
      inherit (cfg) listen;
      adb_addr = cfg.adbAddr;
      connect_interval = cfg.connectInterval;
      scrcpy_server_jar =
        if cfg.scrcpyServerPackage != null then
          "${cfg.scrcpyServerPackage}/share/scrcpy/scrcpy-server"
        else
          "${cfg.scrcpyPackage}/share/scrcpy/scrcpy-server";
      scrcpy_server_version = cfg.scrcpyPackage.version;
      declaroid_bin = cfg.declaroidBin;
      cache_dir = cfg.cacheDir;
      devices = lib.mapAttrs (
        _: d:
        {
          match_str = d.match;
          prefer_usb = d.preferUsb;
          usb_selfheal = d.usbSelfHeal;
          inherit (d) connect;
        }
        // lib.optionalAttrs (d.server != null) { inherit (d) server; }
        // lib.optionalAttrs (d.label != null) { inherit (d) label; }
        // lib.optionalAttrs (d.imageUrl != null) { image_url = d.imageUrl; }
        // lib.optionalAttrs (d.declaroidConfig != null) { declaroid_config = d.declaroidConfig; }
        // lib.optionalAttrs (d.pinCommand != null) { pin_command = d.pinCommand; }
        // lib.optionalAttrs (d.rbwPin != null) {
          rbw_pin = {
            item_id = d.rbwPin.itemId;
            inherit (d.rbwPin) field;
          }
          // lib.optionalAttrs (d.rbwPin.account != null) { inherit (d.rbwPin) account; };
        }
        // lib.optionalAttrs (d.relayPort != null) { relay_port = d.relayPort; }
        // lib.optionalAttrs d.autoStream { auto_stream = true; }
        // lib.optionalAttrs (!d.unmuteForAudio) { unmute_for_audio = false; }
        // lib.optionalAttrs (d.confirm.connect != null || d.confirm.unlock != null) {
          confirm = lib.filterAttrs (_: v: v != null) { inherit (d.confirm) connect unlock; };
        }
        // lib.optionalAttrs (d.commands != { }) {
          commands = lib.mapAttrs (
            _: c:
            {
              inherit (c) label exec;
              auto_on_offline_select = c.autoOnOfflineSelect;
            }
            // lib.optionalAttrs (c.role != null) { inherit (c) role; }
          ) d.commands;
        }
        // lib.optionalAttrs (d.proxy.enable && d.proxy.port != null) {
          proxy = {
            enable = true;
            port = d.proxy.port;
            interfaces = d.proxy.interfaces;
          }
          // lib.optionalAttrs (proxyBind d != null) { listen = proxyBind d; };
        }
      ) enabledDevices;
    }
    // {
      scan = {
        inherit (cfg.scan) enable subnets ports;
      }
      // lib.optionalAttrs (cfg.scan.interval != null) { inherit (cfg.scan) interval; };
      apps = lib.optionalAttrs (cfg.apps.refreshInterval != null) {
        refresh_interval = cfg.apps.refreshInterval;
      };
      notifications = {
        extra_system_packages = cfg.notifications.extraSystemPackages;
      }
      // lib.optionalAttrs (cfg.notifications.systemPackages != null) {
        system_packages = cfg.notifications.systemPackages;
      };
    }
    // lib.optionalAttrs (cfg.proxyListen != null) { proxy_listen = cfg.proxyListen; }
    // lib.optionalAttrs (cfg.authorizedKeysFile != null) {
      authorized_keys_file = cfg.authorizedKeysFile;
    }
    // lib.optionalAttrs (cfg.declaroidConfig != null) {
      declaroid_config = cfg.declaroidConfig;
    }
    // lib.optionalAttrs (hubMode || nodeMode) {
      cluster = {
        psk_file = pskPath;
      }
      // lib.optionalAttrs hubMode {
        listen = map listenAddr cluster.listen;
        allowed_cidrs = cluster.allowedCidrs;
        inherit (cluster) nodes;
      }
      // lib.optionalAttrs (hubMode && cluster.nodeDevices != { }) {
        node_devices = cluster.nodeDevices;
      }
      // lib.optionalAttrs nodeMode {
        hub = {
          inherit (cluster.hub) name routes;
        }
        // {
          auto_connect = cluster.hub.autoConnect;
          relay_port_base = cluster.hub.relayPortBase;
        }
        // lib.optionalAttrs (cluster.hub.socket != null) { inherit (cluster.hub) socket; }
        // lib.optionalAttrs (cluster.hub.socketGroup != null) {
          socket_group = cluster.hub.socketGroup;
        };
      };
    }
    // lib.optionalAttrs (!cfg.web.enable || cfg.publicUrl != null) {
      web = {
        inherit (cfg.web) enable;
      }
      // lib.optionalAttrs (cfg.publicUrl != null) { public_url = cfg.publicUrl; };
    }
    // {
      auth = {
        api_token_file = "/run/adbhub/api-token";
      }
      // lib.optionalAttrs cfg.oidc.enable {
        oidc = {
          issuer_url = cfg.oidc.issuerUrl;
          client_id = cfg.oidc.clientId;
          client_secret_file = cfg.oidc.clientSecretFile;
          allowed_groups = cfg.oidc.allowedGroups;
          allowed_hosts = cfg.oidc.allowedHosts;
          session_ttl_hours = cfg.oidc.sessionTtlHours;
        };
      };
    }
    // lib.optionalAttrs (cfg.rbwApi != null) {
      rbw_api = {
        inherit (cfg.rbwApi) url;
        ca_cert = cfg.rbwApi.caCert;
        client_cert = cfg.rbwApi.clientCert;
        client_key = cfg.rbwApi.clientKey;
      }
      // lib.optionalAttrs (cfg.rbwApi.account != null) { inherit (cfg.rbwApi) account; };
    }
  );
in
{
  options.services.adbhub = {
    enable = mkEnableOption "adbhub ADB device hub, proxy, and web UI";

    package = mkOption {
      type = types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.adbhub;
      description = "The adbhub package to run.";
    };

    adbPackage = lib.mkPackageOption pkgs "android-tools" { };
    scrcpyPackage = lib.mkPackageOption pkgs "scrcpy" { };

    scrcpyServerPackage = mkOption {
      type = types.nullOr types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.scrcpy-server or null;
      defaultText = lib.literalExpression "adbhub's patched scrcpy-server (prebuilt jar, all systems)";
      description = ''
        Package providing `share/scrcpy/scrcpy-server`, which adbhub pushes to
        the devices. The default is adbhub's patched scrcpy-server (the jar
        committed as `helper/scrcpy-server`, built from source by
        `scrcpy-server-from-source`) with a `vd_touch_feedback` option that adbhub sets for viewers playing the
        device's vibrations (without it apps on a `new_display` display never
        vibrate, so there is nothing to forward; see docs/vibration.md). It must have the version of
        `scrcpyPackage`. Set to `null` for the stock server of `scrcpyPackage`.
      '';
    };

    user = mkOption {
      type = types.str;
      default = "adb";
      description = "User that runs adb-server and adbhub (needs USB access and ~/.android/adbkey).";
    };

    manageAdbServer = mkOption {
      type = types.bool;
      default = true;
      description = "Whether to manage adb-server.service on this host.";
    };

    listen = mkOption {
      type = types.str;
      default = "127.0.0.1:8080";
      description = "HTTP/WebSocket listen address for adbhub.";
    };

    publicUrl = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "https://adb.example.com";
      description = "Address phones reach the hub at, for the links that join one (default: the address of the request).";
    };

    adbAddr = mkOption {
      type = types.str;
      default = "127.0.0.1:5037";
      description = "Address of the host adb-server.";
    };

    proxyListen = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "127.0.0.1";
      description = ''
        Default bind address of the per-device ADB proxy ports (a device's
        `proxy.listen` wins); null means `0.0.0.0`. The ports give unauthenticated adb, so
        with cluster nodes (which reach devices through the cluster channel) use `127.0.0.1`.
      '';
    };

    authorizedKeysFile = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "Path to adb_keys file authorizing remote ADB proxy clients.";
    };

    connectInterval = mkOption {
      type = types.ints.positive;
      default = 30;
      description = "Seconds between background reconnect checks for devices with connect targets.";
    };

    declaroidBin = mkOption {
      type = types.str;
      default = "declaroid";
      description = "Path or name of the declaroid binary.";
    };

    declaroidConfig = mkOption {
      type = types.nullOr types.str;
      default = null;
      description = "Default declaroid config file path.";
    };

    cacheDir = mkOption {
      type = types.str;
      default = "/var/cache/adbhub";
      description = "Directory used to cache device app lists and PNG icons.";
    };

    extraPackages = mkOption {
      type = types.listOf types.package;
      default = [ ];
      description = "Additional packages added to adbhub.service PATH for custom commands.";
    };

    rbwApi = mkOption {
      type = types.nullOr (
        types.submodule {
          options = {
            url = mkOption {
              type = types.str;
              example = "https://127.0.0.1:24871";
              description = "Base URL of the rbw Remote Field API listener.";
            };
            caCert = mkOption {
              type = types.str;
              description = "Path to the rbw API CA certificate PEM.";
            };
            clientCert = mkOption {
              type = types.str;
              description = "Path to the adbhub mTLS client certificate PEM.";
            };
            clientKey = mkOption {
              type = types.str;
              description = "Path to the adbhub mTLS client private key PEM.";
            };
            account = mkOption {
              type = types.nullOr types.str;
              default = null;
              description = "Default rbw account name (X-Rbw-Account).";
            };
          };
        }
      );
      default = null;
      description = "Optional mTLS rbw Remote Field API client configuration.";
    };

    oidc = {
      enable = mkEnableOption ''
        native OpenID Connect sign-in for the web UI and API. Every route then
        needs a session (or the API token the daemon writes to
        /run/adbhub/api-token for the local CLI)'';

      issuerUrl = mkOption {
        type = types.str;
        example = "https://id.example.com/oauth2/openid/adbhub";
        description = "OIDC issuer URL (discovery at <issuer>/.well-known/openid-configuration).";
      };

      clientId = mkOption {
        type = types.str;
        default = "adbhub";
        description = "OAuth2 client id.";
      };

      clientSecretFile = mkOption {
        type = types.str;
        description = "File holding the OAuth2 client secret (readable by services.adbhub.user).";
      };

      allowedGroups = mkOption {
        type = types.listOf types.str;
        default = [ ];
        description = "Groups (short name or SPN) of which a user must be in one; empty allows anyone the provider lets through.";
      };

      allowedHosts = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [ "adb.example.com" ];
        description = "Hostnames the UI is served on; the redirect URI (https://<host>/auth/oidc/callback) is only built for these.";
      };

      sessionTtlHours = mkOption {
        type = types.ints.positive;
        default = 24 * 30;
        description = "Lifetime of a sign-in session.";
      };
    };

    scan = {
      enable = mkOption {
        type = types.bool;
        default = true;
        description = "Allow scanning this host's networks for ADB devices (see docs/scan.md).";
      };

      subnets = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [ "192.168.7.0/24" ];
        description = ''
          Subnets (IPv4 CIDR, at most a /22 each) probed in addition to the ones of this
          host's network interfaces. VPN, container and bridge interfaces are skipped.
        '';
      };

      ports = mkOption {
        type = types.listOf types.port;
        default = [ 5555 ];
        description = "TCP ports probed for the ADB handshake.";
      };

      interval = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "30m";
        description = ''
          How often to scan in the background (`30m`, `1h`, `1d12h`; `off` or `0` disables
          it). Null: every hour on the hub, never on a cluster node (a node still scans on
          demand, and scans in the background when this is set on it). Only devices that are
          new (not known, not dismissed) are surfaced: a badge, a toast and a Web Push for
          browsers that opted in.
        '';
      };
    };

    apps = {
      refreshInterval = mkOption {
        type = types.nullOr types.str;
        default = null;
        example = "1h";
        description = ''
          How often to check whether the packages of a device changed in ways its package
          watcher did not report, and read its app list again if so (`15m`, `1h`; `off` or
          `0` disables the check). Null: every 15 minutes. Installed, removed and updated
          apps are picked up at once by the watcher; see docs/remote-apps.md.
        '';
      };
    };

    notifications = {
      systemPackages = mkOption {
        type = types.nullOr (types.listOf types.str);
        default = null;
        example = [
          "android"
          "com.android.systemui"
        ];
        description = ''
          The packages "Hide system notifications" hides in the notification manager (web UI,
          TUI, `adbhub notifications --no-system`). Null: the built-in list of OS status and
          housekeeping packages (`android`, `com.android.systemui`, the permission controllers,
          settings and its suggestions, `com.android.shell`, `com.android.traceur`); see
          docs/notifications.md.
        '';
      };

      extraSystemPackages = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [ "com.google.android.gms" ];
        description = "Packages added to the system package list (the built-in one or `systemPackages`).";
      };
    };

    web.enable = mkOption {
      type = types.bool;
      default = true;
      description = ''
        Serve the web UI and API. Off on a cluster node that only hands its adb
        server to the hub (`cluster.hub.routes`).
      '';
    };

    cluster = {
      listen = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [ "100.64.0.10" ];
        description = ''
          Hub side: IP addresses (e.g. the host's NetBird and Tailscale addresses) the cluster
          listener binds, on `cluster.port`. Nodes dial in here; nothing else listens. Needs
          `cluster.nodes` and `cluster.pskFile`.
        '';
      };

      port = mkOption {
        type = types.port;
        default = 5038;
        description = "Hub side: TCP port of the cluster listener.";
      };

      allowedCidrs = mkOption {
        type = types.listOf types.str;
        default = [
          "100.64.0.0/10"
          "fd7a:115c:a1e0::/48"
        ];
        description = ''
          Hub side: only nodes whose source address is inside one of these networks may
          connect. The default covers the CGNAT range NetBird and Tailscale use; add e.g. a LAN
          range here to allow it.
        '';
      };

      nodes = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [ "gk4" ];
        description = ''
          Hub side: names of the nodes that may connect (`cluster.hub.name` on the node).
          A node's devices are bound with `devices.<id>.server = "<name>"`.
        '';
      };

      nodeDevices = mkOption {
        type = types.attrsOf (types.listOf types.str);
        default = { };
        example = {
          gk4 = [ "zf10" ];
        };
        description = ''
          Hub side: the configured devices (`devices.<id>`) each node may reach through the
          cluster channel and see in its device list. A node that is not listed may reach all
          configured devices. Devices on a node's own adb server are never restricted.
        '';
      };

      openFirewallInterfaces = mkOption {
        type = types.listOf types.str;
        default = [ ];
        example = [
          "wt0"
          "tailscale0"
        ];
        description = ''
          Hub side: interfaces on which `cluster.port` is opened in the firewall. Only those
          interfaces; nothing is opened globally.
        '';
      };

      hub = {
        name = mkOption {
          type = types.str;
          default = config.networking.hostName;
          defaultText = lib.literalExpression "config.networking.hostName";
          description = "Node side: this node's name, as the hub lists it in `cluster.nodes`.";
        };

        routes = mkOption {
          type = types.listOf types.str;
          default = [ ];
          example = [
            "fnuc.netbird.example:5038"
            "fnuc.tailnet.example:5038"
          ];
          description = ''
            Node side: routes (`host:port`) to the hub's cluster listener, in order of
            preference. Each new connection tries the route that worked last first; earlier
            routes are probed again every few minutes and used again as soon as they work.
            Nothing listens on a node and no firewall port is needed.
          '';
        };

        socket = mkOption {
          type = types.nullOr types.str;
          default = "/run/adbhub/node.sock";
          description = ''
            Node side: unix socket of the local API the `adbhub` CLI uses (`connect`, `scrcpy`,
            `shell`, `devices`). The CLI finds the default path by itself. Null: no local API.
          '';
        };

        autoConnect = mkOption {
          type = types.bool;
          default = true;
          description = ''
            Node side: keep every hub device this node may reach (`cluster.nodeDevices` on the
            hub) that is online and not attached to this host's own adb server `adb connect`-ed
            on the local adb server, so plain `adb` sees it: `adb -s 127.0.0.1:55555 shell`.
            `confirm.connect` devices and TVs are included (the confirmation guards adbhub's own
            streams and unlocks). A
            device that goes away, or is plugged into this host, is disconnected again.
          '';
        };

        relayPortBase = mkOption {
          type = types.port;
          default = 55555;
          description = ''
            Node side: loopback port of the relay of a hub device: this plus the device's
            position in the sorted list of all of the hub's configured device IDs, so the
            first device is 55555, the next 55556, and so on, on every node and across
            restarts. `devices.<id>.relayPort` on the hub pins one. A port that is taken is
            replaced by a free one.
          '';
        };

        socketGroup = mkOption {
          type = types.nullOr types.str;
          default = null;
          example = "adbhub";
          description = ''
            Node side: group that may use the socket (mode 0660); the daemon joins it. Null:
            the daemon user's primary group. Put the users of the CLI in this group.
          '';
        };
      };

      pskFile = mkOption {
        type = types.nullOr types.path;
        default = null;
        description = ''
          File holding the cluster pre-shared key (at least 32 bytes), identical on the hub and
          all nodes. Loaded as a systemd credential, so it may be root-only. Required with
          `cluster.listen` or `cluster.hub.routes`.
        '';
      };
    };

    devices = mkOption {
      type = types.attrsOf (types.submodule deviceModule);
      default = { };
      description = "Devices managed and optionally proxied by adbhub.";
    };
  };

  config = mkIf cfg.enable (mkMerge [
    {
      systemd.services =
        lib.optionalAttrs cfg.manageAdbServer {
          adb-server = {
            description = "ADB server";
            wantedBy = [ "multi-user.target" ];
            after = [ "network.target" ];
            serviceConfig = {
              User = cfg.user;
              ExecStartPre = "-${adb} kill-server";
              ExecStart = "${adb} -L tcp:5037 nodaemon server";
              Restart = "always";
              RestartSec = 2;
            };
          };
        }
        // {
          adbhub = {
            description = "adbhub ADB device hub and web UI";
            wantedBy = [ "multi-user.target" ];
            after = [ "network-online.target" ] ++ lib.optional cfg.manageAdbServer "adb-server.service";
            wants = [ "network-online.target" ];
            requires = lib.optional cfg.manageAdbServer "adb-server.service";
            path = [
              pkgs.avahi
              pkgs.bash
              pkgs.coreutils
              # The network scan lists this host's interfaces with `ip`.
              pkgs.iproute2
            ]
            ++ cfg.extraPackages;
            serviceConfig = {
              User = cfg.user;
              CacheDirectory = "adbhub";
              # Holds the API token for the local CLI/TUI.
              RuntimeDirectory = "adbhub";
              ExecStart = "${lib.getExe cfg.package} serve --config ${configFile}";
              SupplementaryGroups = lib.optional (
                nodeMode && cluster.hub.socketGroup != null
              ) cluster.hub.socketGroup;
              LoadCredential = lib.optional (cluster.pskFile != null) "cluster-psk:${cluster.pskFile}";
              Restart = "always";
              RestartSec = 3;
              AmbientCapabilities = lib.optional needsNetRaw "CAP_NET_RAW";
            };
          };
        };
    }

    {
      assertions = [
        {
          assertion = (hubMode || nodeMode) -> cluster.pskFile != null;
          message = "services.adbhub.cluster.pskFile is required with cluster.listen or cluster.hub.routes.";
        }
        {
          assertion = hubMode -> cluster.nodes != [ ];
          message = "services.adbhub.cluster.listen needs cluster.nodes: no node would be accepted otherwise.";
        }
        {
          assertion = lib.all (n: lib.elem n cluster.nodes) (lib.attrNames cluster.nodeDevices);
          message = "services.adbhub.cluster.nodeDevices names a node that is not in cluster.nodes.";
        }
        {
          assertion = lib.all (ids: lib.all (id: cfg.devices ? ${id}) ids) (
            lib.attrValues cluster.nodeDevices
          );
          message = "services.adbhub.cluster.nodeDevices names a device that is not in services.adbhub.devices.";
        }
        {
          assertion = cfg.web.enable || nodeMode;
          message = "services.adbhub.web.enable = false only makes sense on a cluster node (cluster.hub.routes).";
        }
      ];
    }

    (mkIf (tunnelDevices != { }) {
      users.groups = mapAttrs' (name: _: nameValuePair (tunnelUser name) { }) tunnelDevices;
      users.users = mapAttrs' (
        name: d:
        nameValuePair (tunnelUser name) {
          isSystemUser = true;
          group = tunnelUser name;
          home = "/var/empty";
          shell = "${pkgs.shadow}/bin/nologin";
          openssh.authorizedKeys.keys = map (
            key:
            ''restrict,port-forwarding,permitlisten="127.0.0.1:${toString d.reverseTunnel.port}",command="${pkgs.coreutils}/bin/false" ''
            + key
          ) d.reverseTunnel.authorizedKeys;
        }
      ) tunnelDevices;

      # ClientAlive*: a tunnel whose client vanished holds its port, and the
      # reconnecting client is refused until sshd drops the old session.
      services.openssh.extraConfig = lib.mkAfter (
        lib.concatMapStrings (name: ''
          Match User ${tunnelUser name}
            AuthenticationMethods publickey
            PasswordAuthentication no
            KbdInteractiveAuthentication no
            AllowTcpForwarding remote
            GatewayPorts no
            AllowStreamLocalForwarding no
            AllowAgentForwarding no
            X11Forwarding no
            PermitTunnel no
            PermitTTY no
            PermitUserRC no
            ClientAliveInterval 30
            ClientAliveCountMax 3
        '') (lib.attrNames tunnelDevices)
      );
    })

    # The CLI (adbhub connect/scrcpy/shell) on a node, with adb and scrcpy bundled.
    (mkIf nodeMode {
      environment.systemPackages = [ cfg.package ];
    })

    (mkIf hubMode {
      networking.firewall.interfaces = lib.genAttrs cluster.openFirewallInterfaces (_: {
        allowedTCPPorts = [ cluster.port ];
      });
    })

    {
      networking.firewall = mkMerge (
        lib.mapAttrsToList (
          _: d:
          mkIf (d.proxy.enable && d.proxy.port != null && d.proxy.openFirewall) (
            if d.proxy.interfaces == [ ] then
              { allowedTCPPorts = [ d.proxy.port ]; }
            else
              {
                interfaces = lib.genAttrs d.proxy.interfaces (_: {
                  allowedTCPPorts = [ d.proxy.port ];
                });
              }
          )
        ) enabledDevices
      );
    }
  ]);
}
