# Xomxorp

Приложение на Rust, которое находит LXC-приложения из [Community Scripts](https://community-scripts.org/) (даже если теги Proxmox удалены), проверяет и автообновляет их, показывает changelog и отдаёт виджеты для **Homarr v2**.

[English](README.md)

## Установка

```sh
curl -fsSL https://raw.githubusercontent.com/ExRyuske/xomxorp/main/install.sh | sh
```

При первом запуске создаёт `/etc/xomxorp/config.toml` с `auth_token` и запускает сервис на `:8080`. Повторный запуск этой же команды обновляет `xomxorp`.

- Удаление (конфиг `/etc/xomxorp` и `/var/lib/xomxorp` сохраняются):
  ```sh
  curl -fsSL https://raw.githubusercontent.com/ExRyuske/xomxorp/main/install.sh | sh -s -- --uninstall
  ```

## Как это работает

- **Поиск без тегов:** `[apps.<id>]` в `config.toml` → `/usr/bin/update` внутри контейнера (включая старый `git.community-scripts.org`) → fallback по `description`.
- **Автообновление:** по умолчанию `auto_update` выключен; включается в Homarr или в `/etc/xomxorp/config.toml`.
- **Проверки и changelog:** читает `ct/<slug>.sh`, для GitHub проверяет последнюю версию без траты API-квоты (через редирект `/releases/latest`); для полного changelog лучше задать `github_token` (или `GITHUB_TOKEN`).
- **Модульность:** `RuntimeProvider` в [src/providers/](src/providers/) (`proxmox`, `mock`) и `Integration` в [src/integrations/](src/integrations/) (`homarr`).

## Homarr v2

1. Экспортируйте виджеты: `xomxorp homarr --base-url http://<host>:8080 --out ./homarr-widgets`
2. В Homarr перейдите в **Management → Custom Widgets** и импортируйте `xomxorp-updates.json` и `xomxorp-control.json`.
3. Укажите URL источника с `/api/v1` (например, `http://<host>:8080/api/v1` — без него запросы виджетов вернут `404`) и `auth_token` из `/etc/xomxorp/config.toml` (тип авторизации Bearer).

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

`GET /health` открыт; остальное требует `Authorization: Bearer <auth_token>` (если `auth_token` задан):

- `GET /status`, `PATCH /settings`
- `GET /apps?filter=all|updates|auto_update`, `PATCH /apps/{id}`, `GET /apps/{id}/changelog`
- `POST /apps/check`, `POST /apps/{id}/update`, `POST /apps/update-all?auto_only=true` (по умолчанию `202`, с `?wait=true` — синхронно)
- `GET /integrations/homarr/widgets/updates.json`, `GET /integrations/homarr/widgets/control.json`

## Разработка и лицензия

```sh
cargo test
cargo run -- check --provider mock
```

Лицензия: [GPL-3.0-or-later](LICENSE).
