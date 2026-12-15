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
  `scrcpy-server` path from `pkgs.scrcpy`, and `AmbientCapabilities = [ "CAP_NET_RAW" ]`
  when interface-bound listeners are configured.
- `adb-tunnel-<name>` users and `Match User` OpenSSH blocks for devices with
  `reverseTunnel.port` set.
- Firewall rules for proxy ports with `openFirewall = true`.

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
