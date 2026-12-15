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

          address = mkOption {
            type = types.nullOr types.str;
            default = null;
            description = "Bind address for the proxy listener.";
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

  configFile = tomlFormat.generate "adbhub.toml" (
    {
      inherit (cfg) listen;
      adb_addr = cfg.adbAddr;
      connect_interval = cfg.connectInterval;
      scrcpy_server_jar = "${cfg.scrcpyPackage}/share/scrcpy/scrcpy-server";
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
        // lib.optionalAttrs (d.commands != { }) {
          commands = lib.mapAttrs (_: c: {
            inherit (c) label exec;
            auto_on_offline_select = c.autoOnOfflineSelect;
          }) d.commands;
        }
        // lib.optionalAttrs (d.proxy.enable && d.proxy.port != null) {
          proxy = {
            enable = true;
            port = d.proxy.port;
            interfaces = d.proxy.interfaces;
          }
          // lib.optionalAttrs (d.proxy.address != null) { address = d.proxy.address; };
        }
      ) enabledDevices;
    }
    // lib.optionalAttrs (cfg.authorizedKeysFile != null) {
      authorized_keys_file = cfg.authorizedKeysFile;
    }
    // lib.optionalAttrs (cfg.declaroidConfig != null) {
      declaroid_config = cfg.declaroidConfig;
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

    adbAddr = mkOption {
      type = types.str;
      default = "127.0.0.1:5037";
      description = "Address of the host adb-server.";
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
            ]
            ++ cfg.extraPackages;
            serviceConfig = {
              User = cfg.user;
              CacheDirectory = "adbhub";
              # Holds the API token for the local CLI/TUI.
              RuntimeDirectory = "adbhub";
              ExecStart = "${lib.getExe cfg.package} serve --config ${configFile}";
              Restart = "always";
              RestartSec = 3;
              AmbientCapabilities = lib.optional needsNetRaw "CAP_NET_RAW";
            };
          };
        };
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
        '') (lib.attrNames tunnelDevices)
      );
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
