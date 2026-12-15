# Declaroid

`adbhub` integrates with [declaroid](https://github.com/pschmitt/declaroid) to
inspect drift and apply declarative app configurations from the Web UI or CLI.

## Configuration

Set `declaroid_bin` (defaults to `declaroid` on `PATH`) and optionally
`declaroid_config` (path to the device or fleet YAML config) in `adbhub.toml`
or `services.adbhub`.

Each device entry in `adbhub.toml` can also specify a `declaroid_config` path
override.

## Operations

- **Diff**: runs `declaroid diff --serial <serial>` and streams the plan output.
- **Apply**: runs `declaroid apply --yes --serial <serial>` (with optional
  `--enforce`) and streams live install/uninstall progress over the HTTP/SSE
  endpoint.
- **Devices**: exposes declaroid's view of attached devices alongside `adbhub`'s
  live ADB device inventory.
