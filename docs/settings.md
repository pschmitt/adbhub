# Settings

The **Settings** tab of a device (`/device/<id>/settings`) administers Android
settings over `adb shell`, as the shell user and without root.

## Quick settings

A curated list, read with one batched shell command: adaptive brightness and
brightness, screen timeout, stay awake while charging, dark mode, font size,
auto-rotate, media volume, do not disturb, Wi-Fi, Bluetooth, mobile data,
airplane mode, location, show touches, pointer location and the three
animation scales. ADB over Wi-Fi is shown read-only.

Each setting maps to a fixed command (`settings put`, `svc`, `cmd ...`); the
client only sends a setting key and a value, which is validated against the
setting's type (toggle, integer range or allowed options). A command that
fails shows its error under the row. Some settings are blocked or ignored on
some devices (for example mobile data without a SIM, or radios on vendor
builds); the error text says what the device answered.

Turning off Wi-Fi or turning on airplane mode on a device that is connected
over Wi-Fi ADB drops the connection.

## All settings

Lists every key of the `system`, `secure` and `global` tables
(`settings list`), with a filter, edit, delete and add. Every change goes
through a confirmation that shows the old and the new value. Wrong values can
break the device.

## HTTP API

| Method and path | Purpose |
| --- | --- |
| `GET /api/devices/{id}/settings/quick` | All quick settings with current values and metadata |
| `POST /api/devices/{id}/settings/quick` | `{"key": "wifi", "value": "1"}`; returns the re-read item |
| `GET /api/devices/{id}/settings/{ns}` | `[{"key", "value"}]` for `system`, `secure` or `global` |
| `PUT /api/devices/{id}/settings/{ns}/{key}` | `{"value": "..."}` runs `settings put` |
| `DELETE /api/devices/{id}/settings/{ns}/{key}` | Runs `settings delete` |

Namespaces must be `system`, `secure` or `global`; keys match
`^[A-Za-z0-9_.:-]+$` and may not start with `-`. Values are single-quote
escaped, at most 8192 bytes, without NUL. Validation errors answer 400, a
command that fails on the device 422.
