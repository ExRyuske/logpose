# Xomxorp

A Rust app that discovers [Community Scripts](https://community-scripts.org/) LXC workloads (even when Proxmox tags have been removed), checks and auto-updates them, displays release changelogs, and serves widgets for **Homarr v2**.

[Русская версия](README.ru.md)

## Install

```sh
curl -fsSL https://raw.githubusercontent.com/ExRyuske/xomxorp/main/install.sh | sh
```

On first run it creates `/etc/xomxorp/config.toml` with an `auth_token` and starts the service on `:8080`. Re-running the same command updates `xomxorp`.

- Uninstall (`/etc/xomxorp` and `/var/lib/xomxorp` are preserved):
  ```sh
  curl -fsSL https://raw.githubusercontent.com/ExRyuske/xomxorp/main/install.sh | sh -s -- --uninstall
  ```

## How it works

- **Tag-free discovery:** `[apps.<id>]` in `config.toml` → `/usr/bin/update` inside the container (including legacy `git.community-scripts.org`) → `description` fallback.
- **Auto-update:** `auto_update` is off by default; enable it in Homarr or in `/etc/xomxorp/config.toml`.
- **Checks and changelog:** reads `ct/<slug>.sh`; for GitHub it checks the latest version without spending API quota (via the `/releases/latest` redirect). Set `github_token` (or `GITHUB_TOKEN`) for full inline changelogs.
- **Modular design:** `RuntimeProvider` in [src/providers/](src/providers/) (`proxmox`, `mock`) and `Integration` in [src/integrations/](src/integrations/) (`homarr`).

## Homarr v2

1. Export the widgets: `xomxorp homarr --base-url http://<host>:8080 --out ./homarr-widgets`
2. In Homarr go to **Management → Custom Widgets** and import `xomxorp-updates.json` and `xomxorp-control.json`.
3. Set the source URL with `/api/v1` (e.g. `http://<host>:8080/api/v1` — without it widget requests return `404`) and the `auth_token` from `/etc/xomxorp/config.toml` (Bearer auth).

## CLI

```sh
xomxorp init --out /etc/xomxorp/config.toml
xomxorp serve --config /etc/xomxorp/config.toml
xomxorp check [--provider proxmox|mock] [--json]
xomxorp changelog <id> [--refresh]
xomxorp update <id>
xomxorp update --all
xomxorp homarr [--widget updates|control|all] [--base-url URL] [--out DIR]
```

## API (`/api/v1`)

`GET /health` is public; everything else requires `Authorization: Bearer <auth_token>` (when `auth_token` is set):

- `GET /status`, `PATCH /settings`
- `GET /apps?filter=all|updates|auto_update`, `PATCH /apps/{id}`, `GET /apps/{id}/changelog`
- `POST /apps/check`, `POST /apps/{id}/update`, `POST /apps/update-all?auto_only=true` (`202` by default, synchronous with `?wait=true`)
- `GET /integrations/homarr/widgets/updates.json`, `GET /integrations/homarr/widgets/control.json`

## Development & License

```sh
cargo test
cargo run -- check --provider mock
```

License: [GPL-3.0-or-later](LICENSE).
