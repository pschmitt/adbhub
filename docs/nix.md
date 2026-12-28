# NixOS

`adbhub` ships a Nix flake with the Rust + embedded Web UI package, checks,
`hydraJobs` for Circus (`x86_64-linux` and `aarch64-linux`), and a NixOS module
(`nixosModules.default`).

## NixOS module

```nix
{
  imports = [ inputs.adbhub.nixosModules.default ];

  services.adbhub = {
    enable = true;
    listen = "127.0.0.1:8080";
    authorizedKeysFile = "/home/user/.android/adb_keys";
    connectInterval = 30;

    devices = {
      zf10 = {
        match = "ASUS_AI2302";
        proxy.port = 15555;
      };
      mp4 = {
        match = "clover";
        proxy.port = 15556;
        connect = [
          "mi-pad-4.lan:5555"
          "127.0.0.1:15566"
        ];
        reverseTunnel = {
          port = 15566;
          authorizedKeys = [ "ssh-ed25519 AAAA..." ];
        };
      };
    };
  };
}
```

## What the module configures

- `adb-server.service`: runs `adb -L tcp:5037 nodaemon server` under
  `services.adbhub.user`.
- `adbhub.service`: runs `adbhub serve` with a generated TOML config,
  `scrcpy-server` path from `services.adbhub.scrcpyServerPackage` (adbhub's
  [patched server](vibration.md#taps-on-a-remote-app), `null` for the stock one of
  `pkgs.scrcpy`; a prebuilt jar on every system, no Android SDK needed), and `AmbientCapabilities = [ "CAP_NET_RAW" ]`
  when interface-bound listeners are configured.
- `services.adbhub.scan.{enable,subnets,ports,interval}`: the `[scan]` section (see
  [Network scan](scan.md)); `interval` unset means hourly on the hub and off on a node.
- `services.adbhub.apps.refreshInterval`: the `[apps]` section's `refresh_interval`, how
  often a device's packages are checked for changes the package watcher missed (default
  15 minutes; see [Remote apps](remote-apps.md#keeping-the-app-list-current)).
- `adb-tunnel-<name>` users and `Match User` OpenSSH blocks for devices with
  `reverseTunnel.port` set.
- Firewall rules for proxy ports with `openFirewall = true`.

## Sign-in (OIDC)

Without `services.adbhub.oidc.enable` the web UI and API are open to anyone
who reaches them. With it, every route except `/api/health`, `/auth/oidc/*`
and the PWA bootstrap files (root manifest, logo, service workers) needs a
sign-in:

```nix
services.adbhub.oidc = {
  enable = true;
  issuerUrl = "https://id.example.com/oauth2/openid/adbhub";
  clientId = "adbhub";
  clientSecretFile = config.sops.secrets."adbhub/oidc-client-secret".path;
  allowedGroups = [ "adbhub-users" ];
  allowedHosts = [ "adb.example.com" ];
};
```

Register `https://<host>/auth/oidc/callback` for every allowed host at the
provider; the client must allow PKCE (S256) and, with `allowedGroups`, the
`groups` scope. The session cookie is signed with a key kept in
`<cacheDir>/session.key` and lasts `sessionTtlHours` (30 days). `/auth/me`
names the signed-in user and `/auth/oidc/logout` signs out.

The CLI and TUI send the API token the daemon writes to
`/run/adbhub/api-token` at every start (mode 0600, readable by
`services.adbhub.user`); `--token-file`, `ADBHUB_TOKEN_FILE` or `ADBHUB_TOKEN`
point them elsewhere.

## Reverse proxy (nginx)

Proxy `/` with WebSocket support and a long read timeout so mirroring streams
stay open:

```nix
services.nginx.virtualHosts."adb.example.com" = {
  forceSSL = true;
  locations."/" = {
    proxyPass = "http://127.0.0.1:8080";
    proxyWebsockets = true;
    extraConfig = ''
      proxy_read_timeout 1h;
      proxy_send_timeout 1h;
    '';
  };
};
```

## Auto-start the stream per device

```nix
services.adbhub.devices.zf10.autoStream = true;  # default false
services.adbhub.devices.zf10.unmuteForAudio = false;  # default true, see docs/audio.md
```

The web UI's Screen tab then starts the stream without the Start button, see
[Device actions](device-actions.md#web).

## Confirmations per device

```nix
services.adbhub.devices.p11 = {
  match = "...";
  confirm = {
    connect = true;   # ask before streaming, scrcpy or keys; plain adb never asks
    unlock = true;    # never unlock automatically
  };  # unset: on for a TV, off for the rest
};
```

See [CLI and TUI](cli.md#confirmations).
