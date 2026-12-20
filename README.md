# LogPose

A Rust app that discovers [Community Scripts](https://community-scripts.org/) LXC workloads (even when Proxmox tags have been removed), checks and auto-updates them, displays release changelogs, and serves widgets for **Homarr v2**.

[Русский](README.ru.md)

## Install

```sh
wget -qO- https://raw.githubusercontent.com/ExRyuske/logpose/main/install.sh | sh
```

On first run it creates `/etc/logpose/config.toml` with an `auth_token` and starts the service on `:8080`. Re-running the same command updates `logpose`.

- Uninstall (`/etc/logpose` and `/var/lib/logpose` are preserved):
  ```sh
  wget -qO- https://raw.githubusercontent.com/ExRyuske/logpose/main/install.sh | sh -s -- --uninstall
  ```

If Proxmox Firewall is enabled on the host, allow inbound TCP `8080` from your Homarr/LAN IP instead of disabling the firewall (e.g. `IN ACCEPT -source 192.168.1.0/24 -p tcp -dport 8080` in `/etc/pve/nodes/<node>/host.fw`).

## How it works

- **Tag-free discovery:** `[apps.<id>]` in `config.toml` → `/usr/bin/update` inside the container (including legacy `git.community-scripts.org`) → `description` fallback.
- **Auto-update:** `auto_update` (global scheduler) and `self_auto_update` (LogPose itself) are off by default; enable them in Homarr or in `/etc/logpose/config.toml`.
- **Checks and changelog:** reads `ct/<slug>.sh`; for GitHub it checks the latest version without spending API quota (via the `/releases/latest` redirect). Set `github_token` (or `GITHUB_TOKEN`) for full inline changelogs.
- **Modular design:** `RuntimeProvider` in [src/providers/](src/providers/) (`proxmox`, `mock`) and `Integration` in [src/integrations/](src/integrations/) (`homarr`).

## Homarr v2

1. Export the widget: `logpose homarr --base-url http://<host>:8080 --out ./logpose.json`
2. In Homarr go to **Management → Custom Widgets** and import `logpose.json`.
3. Set the source URL with `/api/v1` (e.g. `http://<host>:8080/api/v1` — without it widget requests return `404`) and the `auth_token` from `/etc/logpose/config.toml` (Bearer auth).

**Keeping the widget definition updated:**
- **Automatic sync:** set `homarr_url` and an admin `homarr_api_key` (or `HOMARR_URL` / `HOMARR_API_KEY` env; optional `homarr_widget_id` / `HOMARR_WIDGET_ID` if multiple LogPose widgets exist) in `/etc/logpose/config.toml`. With `homarr_auto_sync = true` (default), LogPose pushes updated templates to Homarr via tRPC (`customWidget.list` / `customWidget.update`) after upgrades without overwriting your source URL or Bearer token. You can also trigger it from **Control → Homarr widget → Update widget** or `logpose homarr --sync`.
- **In-widget export:** open **Control → Homarr widget → Export JSON**, click **Copy**, open **Homarr Custom Widgets**, and press `Ctrl+V` to import.

## CLI

```sh
logpose init --out /etc/logpose/config.toml
logpose serve --config /etc/logpose/config.toml
logpose check [--provider proxmox|mock] [--json]
logpose changelog <id> [--refresh]
logpose update <id>
logpose update --all
logpose self-update [--check] [--force] [--no-restart] [--json]
logpose homarr [--base-url URL] [--no-auth] [--out FILE] [--sync] [--homarr-url URL] [--homarr-api-key KEY] [--widget-id ID]
```

## API (`/api/v1`)

`GET /health` is public; everything else requires `Authorization: Bearer <auth_token>` (when `auth_token` is set):

- `GET /status`, `PATCH /settings`
- `GET /apps?filter=all|updates|auto_update`, `PATCH /apps/{id}`, `GET /apps/{id}/changelog`, `GET /apps/{id}/log`
- `POST /apps/check`, `POST /apps/{id}/update`, `POST /apps/update-all?auto_only=true` (`202` by default, synchronous with `?wait=true`)
- `GET /self`, `POST /self/check`, `POST /self/update` (`?wait=true`, `?force=true`), `GET /self/changelog`, `GET /self/log`
- `GET /integrations/homarr/widget.json`, `GET /integrations/homarr/export`, `POST /integrations/homarr/sync`

## Development & License

```sh
cargo test
cargo run -- check --provider mock
```

License: [GPL-3.0-or-later](LICENSE).
