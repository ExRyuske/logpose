# LogPose

Приложение на Rust, которое находит LXC-приложения из [Community Scripts](https://community-scripts.org/) (даже если теги Proxmox удалены), проверяет и автообновляет их, показывает changelog и отдаёт виджеты для **Homarr v2**.

[English](README.md)

## Установка

```sh
wget -qO- https://raw.githubusercontent.com/ExRyuske/logpose/main/install.sh | sh
```

При первом запуске создаёт `/etc/logpose/config.toml` с `auth_token` и запускает сервис на `:8080`. Повторный запуск этой же команды обновляет `logpose`.

- Удаление (конфиг `/etc/logpose` и `/var/lib/logpose` сохраняются):
  ```sh
  wget -qO- https://raw.githubusercontent.com/ExRyuske/logpose/main/install.sh | sh -s -- --uninstall
  ```

Если на хосте включён Proxmox Firewall, вместо его отключения разрешите входящий TCP `8080` от Homarr/LAN (например, `IN ACCEPT -source 192.168.1.0/24 -p tcp -dport 8080` в `/etc/pve/nodes/<node>/host.fw`).

## Как это работает

- **Поиск без тегов:** `[apps.<id>]` в `config.toml` → `/usr/bin/update` внутри контейнера (включая старый `git.community-scripts.org`) → fallback по `description`.
- **Автообновление:** по умолчанию `auto_update` (общий планировщик) и `self_auto_update` (сам LogPose) выключены; включаются в Homarr или в `/etc/logpose/config.toml`.
- **Проверки и changelog:** читает `ct/<slug>.sh`, для GitHub проверяет последнюю версию без траты API-квоты (через редирект `/releases/latest`); для полного changelog лучше задать `github_token` (или `GITHUB_TOKEN`).
- **Модульность:** `RuntimeProvider` в [src/providers/](src/providers/) (`proxmox`, `mock`) и `Integration` в [src/integrations/](src/integrations/) (`homarr`).

## Homarr v2

1. Экспортируйте виджет: `logpose homarr --base-url http://<host>:8080 --out ./logpose.json`
2. В Homarr перейдите в **Management → Custom Widgets** и импортируйте `logpose.json`.
3. Укажите URL источника с `/api/v1` (например, `http://<host>:8080/api/v1` — без него запросы виджета вернут `404`) и `auth_token` из `/etc/logpose/config.toml` (тип авторизации Bearer).

**Обновление определения виджета:**
- **Автосинхронизация:** укажите `homarr_url` и админский `homarr_api_key` (или переменные `HOMARR_URL` / `HOMARR_API_KEY`; при нескольких виджетах LogPose также `homarr_widget_id` / `HOMARR_WIDGET_ID`) в `/etc/logpose/config.toml`. При `homarr_auto_sync = true` (по умолчанию) LogPose сам обновляет шаблон в Homarr через tRPC (`customWidget.list` / `customWidget.update`) после релиза, не затирая ваш URL источника и Bearer-токен. Вручную: **Control → Homarr widget → Update widget** или `logpose homarr --sync`.
- **Экспорт прямо из виджета:** откройте **Control → Homarr widget → Export JSON**, нажмите **Copy**, перейдите в **Homarr Custom Widgets** и вставьте (`Ctrl+V`).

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

`GET /health` открыт; остальное требует `Authorization: Bearer <auth_token>` (если `auth_token` задан):

- `GET /status`, `PATCH /settings`
- `GET /apps?filter=all|updates|auto_update`, `PATCH /apps/{id}`, `GET /apps/{id}/changelog`, `GET /apps/{id}/log`
- `POST /apps/check`, `POST /apps/{id}/update`, `POST /apps/update-all?auto_only=true` (по умолчанию `202`, с `?wait=true` — синхронно)
- `GET /self`, `POST /self/check`, `POST /self/update` (`?wait=true`, `?force=true`), `GET /self/changelog`, `GET /self/log`
- `GET /integrations/homarr/widget.json`, `GET /integrations/homarr/export`, `POST /integrations/homarr/sync`

## Разработка и лицензия

```sh
cargo test
cargo run -- check --provider mock
```

Лицензия: [GPL-3.0-or-later](LICENSE).
