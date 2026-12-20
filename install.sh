#!/bin/sh
# Install, update, or uninstall logpose from GitHub Releases:
#   wget -qO- https://raw.githubusercontent.com/ExRyuske/logpose/main/install.sh | sh
set -eu

REPO="${LOGPOSE_REPO:-ExRyuske/logpose}"
ACTION="install"
START=1

BIN="/usr/local/bin/logpose"
CFG_DIR="/etc/logpose"
CFG="${CFG_DIR}/config.toml"
STATE_DIR="/var/lib/logpose"
SVC="logpose.service"
SVC_PATH="/etc/systemd/system/${SVC}"

while [ "$#" -gt 0 ]; do
    case "$1" in
        --no-start) START=0; shift ;;
        --uninstall) ACTION="uninstall"; shift ;;
        -h|--help)
            echo "Usage: install.sh [--no-start] [--uninstall]"
            echo "Env: LOGPOSE_REPO (default: ExRyuske/logpose)"
            exit 0 ;;
        *) echo "Unknown arg: $1" >&2; exit 1 ;;
    esac
done

[ "$(id -u)" -eq 0 ] || { echo "Run as root (sudo)." >&2; exit 1; }

if [ "$ACTION" = "uninstall" ]; then
    command -v systemctl >/dev/null 2>&1 && systemctl disable --now "$SVC" 2>/dev/null || true
    rm -f "$SVC_PATH" "$BIN" "${BIN}.new"
    command -v systemctl >/dev/null 2>&1 && systemctl daemon-reload 2>/dev/null || true
    echo "Removed logpose (kept ${CFG_DIR} and ${STATE_DIR})."
    exit 0
fi

[ "$(uname -s)" = "Linux" ] || { echo "Linux only." >&2; exit 1; }
case "$(uname -m)" in
    x86_64|amd64) ARCH="x86_64" ;;
    aarch64|arm64) ARCH="aarch64" ;;
    *) echo "Unsupported arch: $(uname -m)" >&2; exit 1 ;;
esac

fetch() {
    if command -v wget >/dev/null 2>&1; then
        url="" out="" hdr=""
        while [ "$#" -gt 0 ]; do
            case "$1" in
                -o) out="$2"; shift 2 ;;
                -H) hdr="$2"; shift 2 ;;
                *) url="$1"; shift ;;
            esac
        done
        if [ -n "$out" ] && [ -n "$hdr" ]; then wget -qO "$out" --header="$hdr" "$url"
        elif [ -n "$out" ]; then wget -qO "$out" "$url"
        else wget -qO- "$url"; fi
    elif command -v curl >/dev/null 2>&1; then
        curl -fsSL "$@"
    else
        echo "Neither wget nor curl is installed." >&2
        exit 1
    fi
}

extract_urls() {
    name="$1"
    if command -v python3 >/dev/null 2>&1; then
        python3 -c '
import json, sys
t = sys.argv[1]
for a in json.load(sys.stdin).get("assets") or []:
    if a.get("name") == t:
        print(a.get("url", "") + "\t" + a.get("browser_download_url", ""))
        break
' "$name"
    else
        awk -v t="$name" '
        function get(s, k,  p, r, i) {
            p = "\"" k "\"[[:space:]]*:[[:space:]]*\""
            if (match(s, p)) { r = substr(s, RSTART + RLENGTH); i = index(r, "\""); if (i > 0) return substr(r, 1, i - 1) }
            return ""
        }
        { b = b " " $0 }
        END {
            n = split(b, o, "{")
            for (i = 1; i <= n; i++) {
                s = o[i]; sub(/}.*/, "", s)
                if (get(s, "name") == t) { print get(s, "url") "\t" get(s, "browser_download_url"); exit }
            }
        }'
    fi
}

dl_asset() {
    api="$1" br="$2" dest="$3"
    { [ -n "$api" ] && fetch -H "Accept: application/octet-stream" -o "$dest" "$api"; } ||
        { [ -n "$br" ] && fetch -o "$dest" "$br"; }
}

API="https://api.github.com/repos/${REPO}/releases/latest"

ASSET="logpose-linux-${ARCH}.tar.gz"
JSON="$(fetch "$API")"
URLS="$(printf '%s' "$JSON" | extract_urls "$ASSET")"
API_URL="$(printf '%s' "$URLS" | cut -f1)"
BR_URL="$(printf '%s' "$URLS" | cut -f2)"
[ -n "$API_URL$BR_URL" ] || { echo "Asset ${ASSET} not found in ${REPO}" >&2; exit 1; }

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
dl_asset "$API_URL" "$BR_URL" "${TMP}/${ASSET}"

SHA_URLS="$(printf '%s' "$JSON" | extract_urls "${ASSET}.sha256")"
SHA_API="$(printf '%s' "$SHA_URLS" | cut -f1)"
SHA_BR="$(printf '%s' "$SHA_URLS" | cut -f2)"
if [ -n "$SHA_API$SHA_BR" ] && command -v sha256sum >/dev/null 2>&1; then
    dl_asset "$SHA_API" "$SHA_BR" "${TMP}/${ASSET}.sha256" && (cd "$TMP" && sha256sum -c "${ASSET}.sha256")
fi

mkdir -p "${TMP}/s"
tar -xzf "${TMP}/${ASSET}" -C "${TMP}/s"
install -m 0755 "${TMP}/s/logpose" "${BIN}.new"
mv -f "${BIN}.new" "$BIN"

mkdir -p "$CFG_DIR" "$STATE_DIR"
[ -f "$CFG" ] || { "$BIN" init --out "$CFG"; chmod 0600 "$CFG"; }

if [ -f "${TMP}/s/deploy/${SVC}" ]; then
    install -m 0644 "${TMP}/s/deploy/${SVC}" "$SVC_PATH"
else
    cat > "$SVC_PATH" <<EOF
[Unit]
Description=logpose
After=network-online.target
Wants=network-online.target
[Service]
ExecStart=${BIN} serve --config ${CFG}
Restart=on-failure
RestartSec=5
[Install]
WantedBy=multi-user.target
EOF
fi

if [ "$START" -eq 1 ] && command -v systemctl >/dev/null 2>&1; then
    systemctl daemon-reload
    if systemctl is-active --quiet "$SVC"; then systemctl restart "$SVC"; else systemctl enable --now "$SVC"; fi
fi

echo "Installed $("$BIN" --version) — config: ${CFG}"
