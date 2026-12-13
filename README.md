# wechat2tg-rs (`rs-v6`)

[中文](README_zh.md) | English

A lightweight, self-hosted **Rust** bridge for sending and receiving WeChat messages through Telegram — pairing directly with the Go Pad server (`wx2tg-server`) with full feature parity and seamless state handoff with the Node.js `v6` branch.

## Why `rs-v6` (Rust Edition)

- **Tiny footprint**: single stripped static musl binary (~19 MB), **~40 MB** Alpine 3.21 Docker image (custom slim FFmpeg, native `linux/amd64` & `linux/arm64`), and **~5–10 MiB** steady-state `docker stats` memory (~16–22 MB `VmRSS`).
- **No glue package**: `wx2tg-puppet` is absorbed directly into `crates/wechat-pad`, and SILK v3 voice transcoding (`silk-codec`), TGS/WebP sticker rasterization (`rasterlottie` + `image`), and Bot/User MTProto (`grammers 0.12`) all run natively in-process.
- **Unified durable storage**: a single schema supporting both **SQLite (WAL)** and **PostgreSQL** (`sqlx`), with automatic WAL-safe handoff for switching cleanly between `v6` and `rs-v6` using the same `./config:/app/storage` volume.
- **Anti-risk-control device stability**: never fabricates random `DeviceID` / `DeviceName`; preserves exact server-cached device fingerprints across restarts and supports zero-rescan attachment.
- **Full `v6` parity + extras**: native Telegram Bot API 10.1+ rich messages, full Forum Topics mode with per-chat `/fold` & `/popout`, blacklist manager, in-place spoiler recall (text & media), Telegraph Instant View, WeChat-style WebUI & Telegram Mini App, 11 enhanced MCP tools, Open API, and embedded JS automations.

## Warnings

> [!WARNING]
> **Use the iPad or Mac protocol.** This project actively maintains both the **iPad** (`DEVICE_TYPE=ipad`) and **Mac** (`DEVICE_TYPE=mac`) client protocols. Starting with `wx2tg-server:v6.0.41` (`v6.0.44+` recommended for native voice-to-text fixes), both support selecting protocol version presets via `WECHAT_IOS_PROTOCOL_PRESET` (default `8.0.75`, available `8.0.75` / `8.0.81`) and `WECHAT_MAC_PROTOCOL_PRESET` (default `4.1.1`, available `3.8.10` / `4.1.1` / `4.2.1`); see [switching protocol presets](#login-fails-with-error--106-your-wechat-version-is-too-old). Use other protocols with caution. Users have reported account suspensions with the Windows protocol; do not use it.
>
> This is an unofficial integration for research and learning. WeChat may reject logins, end sessions, or restrict accounts. A successful login does not guarantee continued access. Do not use it for illegal purposes.
>
> Keep bot and WebUI tokens, Telegram and WeChat sessions, passwords, verification codes, and login QR codes private. The first person to run `/login` in a private chat with an unbound bot becomes its owner (or pre-bind via `TG_OWNER_ID`). The default Compose setup exposes the WebUI on port `17863`; restrict access or place it behind HTTPS for remote access.

## What you need

| Requirement | What it is for |
|---|---|
| A Telegram bot and its `BOT_TOKEN` | Create the bot with [@BotFather](https://t.me/BotFather). The token authenticates the bot. |
| Telegram `API_ID` and `API_HASH` | Create an application at [my.telegram.org](https://my.telegram.org/). Both `API_ID`/`API_HASH` and `TG_API_ID`/`TG_API_HASH` are accepted. These credentials identify the application, not a personal login session. |
| A personal Telegram account | The `/login` flow signs in to this account via pure-Rust MTProto if no usable session exists (existing `v6` `storage/tg-user-session` and `tg-session` are imported automatically). Used for creating groups, adding the bot, organizing chat folders, auto-archiving, and Forum Topics. |
| A WeChat account and your main device | Keep the WeChat client available to scan or confirm login after Telegram sign-in. `DEVICE_TYPE` (`WX_DEVICE_TYPE`) selects the server protocol and is independent of your main device. |
| A host with Docker Compose v2 (or Rust 1.85+ & Node.js 22+ for local dev) | Standard stack includes `wechat2tg-rs`, `wx2tg-server`, and Redis. `BASE_API` (`WX_SERVER_URL`) points to the WeChat service API. |

**Login order:** configure the bot → send `/login` in its private chat → complete Telegram user sign-in if prompted → scan or confirm the WeChat login. A Telegram verification code prompt does not mean `BOT_TOKEN` or `API_ID`/`API_HASH` is wrong. Large-file transfers (>20 MiB / >50 MiB, up to 2 GiB) use the bot's own MTProto session, not your personal account.

Image channels (`linux/amd64` & `linux/arm64`):
- **Stable release** (Git tag `rs-v6.<minor>.<patch>`, e.g. `rs-v6.1.0`): `finalpi/wechat2tg:rs-v6.1.0`, `finalpi/wechat2tg:rs-v6`, `finalpi/wechat2tg:rs-latest` (+ GitHub Release)
- **Dev preview** (Git tag `rs-v6.<minor>.<patch>-dev.<n>`, e.g. `rs-v6.1.0-dev.1`, or pushes to `rs-v6`): `finalpi/wechat2tg:rs-v6-dev`, `finalpi/wechat2tg:rs-dev` (tagged builds also publish `rs-v6.<minor>.<patch>-dev.<n>` + GitHub Pre-release)

Recommended server image: **`finalpi/wx2tg-server:v6-latest`** (`v6.0.44+`). Community: [Telegram group](https://t.me/+AD02MEZa-og3ZGY1).

## What works and what does not

### WeChat login compatibility

The iPad and Mac protocols are the recommended and actively maintained options, not a guarantee. If a WeChat protocol change causes login rejection, try switching to a newer preset or wait for a `wx2tg-server` update; changing Telegram credentials will not fix a WeChat-side rejection.

If you cannot sign in, please submit a [WeChat login compatibility report](https://github.com/finalpi/wechat2tg/issues/new?template=wechat-login.yml). Include the **device model and exact WeChat version on your main device**, `DEVICE_TYPE`, exact `wx2tg-server` version, `rs-v6` image digest/commit, and where login stopped. Never post credentials, QR codes, or raw logs.

### Main features

1. Receive and send messages across WeChat personal chats, group chats, official accounts, and enterprise WeChat (WeCom)
2. Flexible chat/group blocking and full `/blacklist` management (add, search, edit, remove)
3. Multiple Telegram routing modes: standalone groups (default), official-account-only Forum Topics, or full Forum Topics (unified or split by category) with per-chat `/fold` & `/popout`
4. 7-day automatic chat archiving with automatic unarchiving when a chat becomes active again
5. AI reply suggestions (`/ai`) based on recent WeChat chat context
6. Built-in WeChat-style WebUI & PWA (plus Telegram Mini App support), live SSE updates, browser notifications, contact/group management, message-template live preview, and hot-reloaded settings
7. Eleven enhanced MCP tools (`/mcp`) with pagination, compact output, structured mentions, and token management
8. Scoped Open API (`/api/open/*`), embedded QuickJS automation scripts (`rquickjs`), and optional MQTT offline alerts

### Supported message types

#### WeChat → Telegram

- [x] Text messages & Emoji (including inline [WeChatPack](https://t.me/addemoji/WeChatPack) custom emoji)
- [x] Enterprise WeChat (WeCom) messages
- [x] WeChat stickers (static & animated WebP/GIF; TGS/WebP rasterized in-process)
- [x] Image messages & Video messages (HD cover extraction & rotation metadata support)
- [x] Voice messages (in-process SILK v3 ↔ OGG/Opus transcoding + one-tap native **微信语音转文字** updating the caption in-place)
- [x] File messages (disk-streamed large transfers: up to 1 GiB Telegram → WeChat; >50 MB WeChat → Telegram via Bot MTProto with real-time progress bar; >1 MiB outbox media spooled to disk)
- [x] Merged chat histories (Plan 3 rich HTML rendering, nested history expansion, custom `datatype=37` stickers, and streaming attachment downloads with progress)
- [x] WeChat Channels videos (cover preview card with on-demand video decryption & forwarding)
- [x] Link & Official Account article messages (with optional Telegraph Instant View preview)
- [x] Group chat messages & native `@mentions` (`@everyone` / `@you` mapped to Telegram `@you`; Telegram → WeChat supports reply `@ text`, inline `@nickname text` / `@all` with disambiguation picker, and `/at` multi-select picker, confirmed with `👌`)
- [x] Friend requests & new-friend contact cards (avatar card with one-tap **✏️ 修改备注**)
- [x] Location messages (native Telegram venue; `/location` restores a forwardable venue)
- [x] Message recall (edits text in-place with `<tg-spoiler>` and blurs photos/videos/animations in-place with native `has_spoiler: true` + `↶` label)
- [x] Red packet messages (manual owner claim with confirmation; no auto-claiming)
- [x] Solitaire messages (one-tap **Join solitaire**, `/join`, and `/solitaire`)
- [x] Audio/Video calls (notification only)
- [ ] Full interactive mini-program runtime (renders summary card)

#### Telegram → WeChat

- [x] Text messages, quotes/replies, and native `@mentions`
- [x] Stickers (static WebP, animated TGS, and VP9 WebM with alpha → WeChat GIF)
- [x] Images, Videos, Files (disk-streamed up to 1 GiB), and Voice messages (OGG/Opus → SILK v3 in-process)
- [x] Location / Venue messages (native WeChat location card)
- [x] Message recall: `/revoke` (reply to message) **or directly delete your own message in Telegram** (works in both supergroups and basic groups within WeChat's recall window)

### Routing modes: Standalone groups & Forum Topics

By default, `rs-v6` uses **standalone Telegram groups** (one private group per WeChat contact/group) and automatically organizes them into `WeChat`, `WeChat 2`, `WeChat 3`, … chat folders when Telegram's folder limits are reached.

Optional modes configurable via `/forum` or `/settings`:

- **Official-account-only Forum Topics** (`OFFICIAL_ACCOUNT_FORUM_ENABLED=true` / `OFFICIAL_ACCOUNT_TOPICS_ENABLED=true`): groups all official accounts into one private forum supergroup with one topic per account while keeping personal chats and groups as standalone groups.
- **Full Forum Topics mode** (`/forum`): route all chats into a unified forum supergroup or split forums by Contacts / Groups / Official Accounts.
- **Coexistence & per-chat migration**:
  - `/fold [sync]`: move the current standalone group into Forum Topics (optionally syncing paged history).
  - `/popout [sync]`: extract the current topic back into a standalone group (reusing any previously archived group).
- **7-day Auto-Archive**: automatically archives inactive bound Telegram groups after `AUTO_ARCHIVE_DAYS` (default `7`) and **automatically unarchives** them as soon as a new message is sent or received.

### Inline WeChat custom emoji

`WECHAT_CUSTOM_EMOJI_ENABLED=true` (enabled by default in auto mode) renders `[微笑]` / `[Facepalm]` tokens inline using [WeChatPack](https://t.me/addemoji/WeChatPack) when the bot owner has Telegram Premium or an eligible Fragment username, and falls back gracefully otherwise. Use `/display` or WebUI to inspect or override display modes (`auto` / `enhanced` / `compatible`).

### WebUI, PWA & Telegram Mini App

The embedded React WebUI starts automatically alongside the bridge on TCP `17863` (`http://<server-address>:17863/`). WebUI and MCP share the same port (MCP path: `/mcp`).

- **WeChat-style messaging UI**: Enter-to-send, SSE real-time updates (no polling), optional browser desktop notifications, contact/group management (create group, invite, rename, edit announcement, quit group, delete friend), and Telegram sync status tracking.
- **Configuration console (`/manage`)**: manage Telegram/WeChat connections, proxies, message templates (with live previews and one-click reset), AI provider & model testing, MCP tokens, and automations. Message templates and `OPEN_API_KEY` hot-reload without restart.
- **Telegram Mini App**: set `WEBUI_MINI_APP_URL=https://your-domain/` and restart to open the console directly from the owner's private-chat menu with cryptographic Telegram initData verification (strictly restricted to the bound bot owner).
- **Authentication**: sign in with `WEBUI_TOKEN` (minimum 16 characters), or retrieve the auto-generated token with:
  ```bash
  docker compose exec wechat2tg-rs wechat2tg-rs --webui-token
  ```
- **Standalone WebUI mode**: run only the WebUI/MCP viewer without Telegram via `docker compose --profile standalone-webui up -d wechat-webui` (stop the main bridge first if reusing port `17863`).

> [!IMPORTANT]
> WebUI chat displays messages saved or synchronized by this bridge rather than your entire historical WeChat cloud history. Media rendering covers common types (images, voice with transcription, video, files, official articles, merged records, red packets), while complex mini-programs and real-time calls remain summary-only.

### MCP access (`/mcp`)

Manage MCP enablement and separate **read-only** (`MCP_READ_TOKEN`) and **read/send** (`MCP_TOKEN`) credentials in WebUI **MCP access**. All 11 tools are supported with `rs-v6` ergonomics enhancements (`limit`, `after` incremental cursor, `compact` mode omitting null/default fields, structured `mentions` / `mentionsMe`, `wechat_status` account nickname, and local-time timestamps):

| Tool | Purpose |
|---|---|
| `wechat_status` | WeChat / Telegram connection status and logged-in account nickname |
| `wechat_search_contacts` | Search contacts and groups |
| `wechat_get_group_members` | Search group members and obtain IDs for native mentions |
| `wechat_list_conversations` | List saved conversations by recent activity (supports `limit`) |
| `wechat_read_messages` | Search and paginate conversation history (`limit`, `before`, `after`, `compact`) |
| `wechat_get_new_messages` | Read new incoming messages using a persistent cursor |
| `wechat_send_text` | Send authorized text with idempotent `requestId`, optional `replyToId` + `mentions` |
| `wechat_revoke_message` | Recall an eligible own message with explicit confirmation |
| `wechat_send_media` | Send an uploaded attachment, or a local file through the stdio bridge |
| `wechat_download_attachment` | Download ordinary or merged-history attachments |
| `wechat_get_send_status` | Check WeChat submission and Telegram synchronization status |

### Open API (`/api/open/*`)

Configure a dedicated `OPEN_API_KEY` (minimum 16 characters; hot-reloads when saved in WebUI **Settings → Advanced**). Authenticatable via `X-API-Key: <key>` or `Authorization: Bearer <key>`, strictly isolated to `/api/open/*`:

- `GET /api/open/capabilities`
- `GET /api/open/official/accounts?q=<query>&limit=<n>`
- `POST /api/open/official/send` (supports optional `waitReply` to capture immediate official-account replies)
- `GET /api/open/official/messages?wxId=<gh_*>&limit=<n>`

---

## Installation & Deployment

### Docker Compose (Recommended)

`finalpi/wechat2tg:rs-v6` (stable) / `finalpi/wechat2tg:rs-dev` (dev) and `finalpi/wx2tg-server:v6-latest` natively publish multi-architecture **`linux/amd64`** and **`linux/arm64`** images.

```bash
test -e .env || cp .env.example .env
mkdir -p conf
# Prepare conf/app.conf pointing redislink to wx2tg-redis:6379
docker compose pull
docker compose up -d
```

Example `docker-compose.yml` (see also the repo's [docker-compose.yml](docker-compose.yml)):

```yaml
services:
  wechat2tg-rs:
    image: finalpi/wechat2tg:rs-dev
    container_name: wechat2tg-rs
    networks:
      default:
        aliases:
          - wechat2tg
          - wechat2tg-v6
    env_file: ".env"
    environment:
      WEBUI_ENABLED: "${WEBUI_ENABLED:-true}"
      WEBUI_HOST: "0.0.0.0"
      WEBUI_PORT: "${WEBUI_PORT:-17863}"
      WX_SERVER_DEFAULT_URL: "http://wx2tg-server:8058/api"
      # Database backend: leave empty for SQLite (default, ./config/wechat2tg.db), or set a PostgreSQL DSN
      BOT_POSTGRES_DSN: "${BOT_POSTGRES_DSN:-}"
      BOT_POSTGRES_AUTO_MIGRATE: "${BOT_POSTGRES_AUTO_MIGRATE:-false}"
      MESSAGE_STORE_POSTGRES_DSN: ""
    volumes:
      - ./config:/app/storage
      - ./save-files:/app/save-files
    ports:
      - "${WEBUI_BIND_ADDRESS:-0.0.0.0}:${WEBUI_PORT:-17863}:${WEBUI_PORT:-17863}"
      # - "8056:8056" # Callback works internally via the `wechat2tg` alias; uncomment only for host/cross-host callback
    restart: unless-stopped
    depends_on:
      - wx2tg-server

  wx2tg-server:
    image: finalpi/wx2tg-server:v6-latest
    container_name: wx2tg-server
    ports:
      - "8058:8058"
    volumes:
      - ./conf:/usr/wic-go/conf
      - ./server-data:/usr/wic-go/data
      - ./server-logs:/usr/wic-go/logs
    environment:
      MESSAGE_STORE_POSTGRES_DSN: "${MESSAGE_STORE_POSTGRES_DSN:-}"
      # Optional protocol presets if login returns -106 (defaults: 8.0.75 / 4.1.1)
      WECHAT_IOS_PROTOCOL_PRESET: "${WECHAT_IOS_PROTOCOL_PRESET:-}"
      WECHAT_MAC_PROTOCOL_PRESET: "${WECHAT_MAC_PROTOCOL_PRESET:-}"
    restart: unless-stopped
    depends_on:
      wx2tg-redis:
        condition: service_healthy

  wx2tg-redis:
    image: redis:7.2
    container_name: wx2tg-redis
    ports:
      - "16379:6379"
    volumes:
      - ./redis-data:/data
    command: ["redis-server", "--appendonly", "yes"]
    healthcheck:
      test: ["CMD", "redis-cli", "ping"]
      interval: 10s
      timeout: 3s
      retries: 5
    restart: unless-stopped
```

**Delivery mode:** `.env.example` defaults to `MODE=callback` (`CALLBACK_PORT=8056`). The `wechat2tg` network alias allows `wx2tg-server` to push directly to `http://wechat2tg:8056/message/callback/{0}` without exposing port `8056` on the host. To use polling instead, set `MODE=polling` (or `WX_RECEIVE_MODE=polling`) and set `msgpush = false`, `syncmessage = false` in `conf/app.conf`.

| Host port | Service | Default exposure |
|---|---|---|
| TCP `17863` | WebUI & MCP (`/mcp`) | All host interfaces (set `WEBUI_BIND_ADDRESS=127.0.0.1` for loopback-only) |
| TCP `8058` | `wx2tg-server` WeChat protocol API | As defined in Compose |
| TCP `16379` | Redis (`6379` inside container) | As defined in Compose |
| TCP `8056` | Optional `callback` listener | Internal Compose network only |

### Database Backend: SQLite vs. PostgreSQL

- **SQLite (default, zero extra setup)**: stores all state in a single unified WAL database at `./config/wechat2tg.db` (mounted to `/app/storage/wechat2tg.db`).
- **PostgreSQL (optional)**: set `DATABASE_URL` or `BOT_POSTGRES_DSN` to a PostgreSQL URI (`DATABASE_URL` takes precedence). Tune pool size with `PG_MAX_CONNECTIONS` (default `4`; consumer holds 1 extra session for `pg_advisory_lock`).

### Switching between `v6` and `rs-v6`

`rs-v6` is designed for clean coexistence and round-trip switching with the Node.js `v6` branch:

- **Direct SQLite image swap (same `./config:/app/storage`)**: stop the previous container cleanly (never run `v6` and `rs-v6` against the same WeChat account simultaneously), switch the image between `finalpi/wechat2tg:latest` and `finalpi/wechat2tg:rs-dev`, and start the container. Built-in auto-handoff safely flushes WAL checkpoints, imports sessions/bindings/contacts/history/MTProto sessions, and preserves compatibility in both directions.
- **Manual / snapshot / PostgreSQL cutover**: follow the [offline switch guide](docs/offline-switch.md). Always back up `./config` and `.env` before switching.

### Disable Bot Privacy Mode

In [@BotFather](https://t.me/BotFather), run `/mybots` → select your bot → **Bot Settings** → **Group Privacy** → **Turn off** so the bot can read messages in bound Telegram groups.

### Local Development & Regression Checks

Requires Rust (edition 2024 / 1.85+), a C toolchain + `libclang`, `ffmpeg`, and Node.js 22+ (for WebUI):

```bash
cp .env.example .env
(cd webui && npm ci && npm run build)
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --bin wechat2tg-rs

# Offline end-to-end regression suite (disposable SQLite + loopback mock servers)
python3 scripts/test_bridge.py target/debug/wechat2tg-rs
python3 scripts/test_backlog.py target/debug/wechat2tg-rs
python3 scripts/test_delivery.py target/debug/wechat2tg-rs
PREPARE_STATE="$PWD/target/debug/wechat2tg-rs" python3 scripts/test_switch_state.py
```

---

## Bot Commands

### Login & Setup
- `/start`: Welcome screen and interactive onboarding / quick navigation
- `/login`: Complete Telegram user MTProto sign-in (if needed) and start WeChat login (`/login force` re-initializes session while preserving `deviceId`)
- `/relogin`: Secondary login using cached credentials after unexpected disconnect
- `/logout`: Log out and clear cached login state
- `/settings`: Interactive settings panel (official accounts, emoji links, self messages, startup sync, auto-transcript, bot UI emoji, collapse consecutive sender, 7-day auto-archive, etc.)
- `/display [global] auto | enhanced | compatible | inherit`: Inspect or override Telegram rich display mode & owner Premium status
- `/help`: Show command summary

### Directories, Binding & Routing
- `/user [query]`: Search/list personal WeChat contacts to create a Telegram chat or bind the current chat
- `/room [query]`: Search/list WeChat groups to create a Telegram chat or bind the current chat
- `/official [query]`: Search/list WeChat official accounts to create a Telegram chat or bind the current chat
- `/contacts [query]`: Read-only contact directory (including WeCom); in a bound personal chat, shows that contact directly
- `/info` (alias `/member`): Show the WeChat contact/group bound to the current chat or topic
- `/members [query]`: Read-only paginated viewer of a WeChat group's members
- `/sync`: Manually refresh WeChat contacts, groups, and group members from API
- `/unbind`: Unbind the current Telegram group/topic (persists across restarts and suppresses auto-recreation)
- `/quit`: Delete and unbind the Telegram group (does **not** leave the WeChat group)
- `/orphans`: Scan and clean up unbound 2-member orphan Telegram groups

### Forum Topics & Blocking
- `/forum`: Manage Forum Topics mode (standalone groups / official-account topics / full Forum Topics) and batch migration preview
- `/fold [sync]`: Fold the current standalone group into Forum Topics (optional paged history sync)
- `/popout [sync]`: Extract the current topic into a standalone group (reuses archived group if available)
- `/message`: Toggle forwarding WeChat messages for the current chat
- `/blacklist`: Full blacklist manager (add, edit, remove, and search blocked chats/groups)
- `/forward`: Toggle relaying messages sent by other Telegram group members/bots to WeChat

### Messaging, Group & Friend Management
- `/at [query] [message]`: Native WeChat `@` mentions in a bound group (multi-select picker, `/at name message`, reply `@ message`, or inline `@nickname message` / `@all`)
- `/revoke`: Reply to a message to revoke it on WeChat (you can also directly delete your own sent Telegram message)
- `/location`: Reply to a location card to restore a forwardable Telegram venue
- `/collect`: Reply to an image or sticker to save it to your personal Telegram sticker pack
- `/remark [new-remark]`: Set or clear a bound friend's remark (`-` to clear)
- `/nick [new-nickname]`: Set or clear your own nickname inside the bound WeChat group (`-` to clear; requires `wx2tg-server:v6.0.42+`)
- `/add <phone>`: Add a WeChat friend by phone number
- `/creategroup`: Create a new WeChat group by picking friends
- `/group`: Group/friend management menu (rename group, edit announcement, invite members, quit WeChat group, delete friend)
- `/invite`: Invite friends into the current WeChat group
- `/announce`: Edit the current WeChat group announcement (owner/admin only)
- `/quitgroup`: Leave the current WeChat group (requires confirmation)
- `/follow [qr-url]`: Follow an official account via QR image or URL
- `/getqr`: Retrieve your personal WeChat QR code card

### AI, Solitaire & Moments
- `/ai [prompt]`: Generate contextual AI reply suggestions (`/ai context 30` sets default context length; `/ai -n 30 ...` overrides once)
- `/solitaire title | first entry | footer`: Start a group solitaire in a bound WeChat group
- `/join <text>`: Join a solitaire with custom text
- `/moments`: Browse a bound contact's Moments and local archive
- `/savemoments`: Archive all currently visible Moments for a bound contact

> In Telegram groups, commands support `@your_bot` suffixes (e.g., `/user@your_bot Alice`, `/room@your_bot Dev Team`).

---

## Key Environment Variables

See [.env.example](.env.example) for the complete template. **Precedence: non-empty ENV > database settings > built-in defaults.** Both `rs-v6` native names and `v6` aliases are accepted.

| Name (`v6` alias) | Required | Description |
|---|---|---|
| `BOT_TOKEN` | Yes (Bridge) | Telegram Bot token from [@BotFather](https://t.me/BotFather); omit or set `TG_ENABLED=false` for WebUI-only |
| `TG_API_ID` (`API_ID`), `TG_API_HASH` (`API_HASH`) | Yes (Bridge) | Telegram Client API credentials from [my.telegram.org](https://my.telegram.org/) |
| `TG_OWNER_ID` | Recommended | Numeric Telegram user ID of the bot owner (auto-captured on first `/login` or imported from `v6`) |
| `WX_SERVER_URL` (`BASE_API`) | Yes | Full API URL of `wx2tg-server`, e.g. `http://wx2tg-server:8058/api` |
| `WX_DEVICE_TYPE` (`DEVICE_TYPE`) | Yes | WeChat login protocol: `ipad` / `mac` (recommended & maintained), `car`, `pad`, `win`, `ipadX` |
| `MODE` (`WX_RECEIVE_MODE`), `CALLBACK_PORT` | No | Delivery mode: `callback` (default, port `8056`) or `polling` (`WX_POLL_INTERVAL_MS`, default `1500`) |
| `DATABASE_URL` (`BOT_POSTGRES_DSN`) | No | Leave empty for SQLite (`storage/wechat2tg.db`); set PostgreSQL URI to use PostgreSQL |
| `TG_PROXY` (`PROXY_*`) | No | Telegram proxy (`socks5://...`, `http://...`, or `v6` `PROXY_PROTOCOL`/`PROXY_HOST`/`PROXY_PORT`) |
| `WX_PROXY_IP` (`WX_PROXY_HOST`), `WX_PROXY_USER`, `WX_PROXY_PASSWORD` | No | Dedicated SOCKS proxy for WeChat login |
| `WEBUI_ENABLED`, `WEBUI_PORT`, `WEBUI_BIND_ADDRESS`, `WEBUI_TOKEN` | No | WebUI/MCP listener (`true`, `17863`, `0.0.0.0`); token ≥16 chars (auto-generated if omitted) |
| `WEBUI_MINI_APP_URL` | No | Public HTTPS root URL (`https://domain/`) to enable the Telegram Mini App console |
| `OPEN_API_KEY` | No | Scoped key (≥16 chars) strictly for `/api/open/*`; hot-reloads via WebUI |
| `MCP_ENABLED`, `MCP_TOKEN`, `MCP_READ_TOKEN` | No | MCP server toggle and independent read-send / read-only bearer tokens |
| `AI_API_URL`, `AI_API_KEY`, `AI_MODEL`, `AI_CONTEXT_LIMIT` | No | OpenAI-compatible endpoint for `/ai` suggestions (default model `gpt-4o-mini`, context `20`) |
| `VOICE_TRANSCRIPT_PROVIDER`, `TENCENT_SECRET_ID`, `TENCENT_SECRET_KEY` | No | Voice-to-text provider (`auto` default: WeChat native, optional Tencent Cloud ASR) |
| `OFFICIAL_ACCOUNT_FORUM_ENABLED` (`OFFICIAL_ACCOUNT_TOPICS_ENABLED`) | No | Route official accounts into a dedicated Forum supergroup (default `false`) |
| `AUTO_ARCHIVE_DAYS` | No | Days of inactivity before auto-archiving a bound group (`7`; set `0` to disable) |
| `AUTO_DELETE_OLD_MESSAGES`, `MESSAGE_RETENTION_DAYS` | No | Scheduled pruning of old local message history (`false` / `7` days) |
| `TOKIO_WORKER_THREADS` | No | Override Tokio runtime worker threads (default `2` for low memory footprint) |
| `MQTT_ENABLED`, `MQTT_BROKER_URL`, `MQTT_TOPIC`, `MQTT_NOTIFY_FAIL_COUNT` | No | Optional MQTT offline/heartbeat failure alerts |
| `RUST_LOG` (`LOG_LEVEL`) | No | Log verbosity filter, default `info` |

---

## Voice-to-Text

1. Point `BASE_API` (`WX_SERVER_URL`) at a logged-in `wx2tg-server` (`v6.0.44+` strongly recommended — fixes multi-chunk long voice uploads, self-sent outgoing voice transcription, and chunked download).
2. Tap **微信语音转文字** below any forwarded voice message (owner only). The recognized text updates the voice message's caption **in-place** without spamming an extra reply bubble.
3. Optional Tencent Cloud ASR remains available by configuring `TENCENT_SECRET_ID` / `TENCENT_SECRET_KEY`.

## Obtaining `API_ID` and `API_HASH`

1. Sign in at [my.telegram.org](https://my.telegram.org/)
2. Open **API development tools** and fill in the required application title and short name
3. Click **Create application** and copy `App api_id` and `App api_hash`

## Custom Message Templates

Edit templates via environment variables or WebUI **Message style** (hot-reloads immediately, with live previews and one-click reset):

```dotenv
CONTACT_MESSAGE='<b>#[alias_first]: </b>'
OFFICIAL_MESSAGE='<b>#[name]: </b>'
ROOM_MESSAGE='<b>#[member_name]: </b>'
CONTACT_MESSAGE_GROUP='<b>#[alias_first]: </b>'
OFFICIAL_MESSAGE_GROUP='<b>#[name]: </b>'
ROOM_MESSAGE_GROUP='<b>#[member_name]: </b>'
MESSAGE_DISPLAY='#[identity]#[br]#[body]'
```

Supported placeholders: `#[alias]` (contact remark), `#[name]` (WeChat nickname), `#[topic]` (group name), `#[member_name]` (member's in-group nickname, falling back to WeChat nickname — never uses personal remarks), `#[alias_first]` (remark first, then nickname), `#[identity]`, `#[body]`, `#[br]`.

---

## Frequently Asked Questions

### Login fails with error `-106` ("Your WeChat version is too old")

Starting with `wx2tg-server:v6.0.41`, you can switch built-in protocol presets without rebuilding:

1. Upgrade `wx2tg-server` to `finalpi/wx2tg-server:v6-latest` (`v6.0.44+`).
2. Set a newer preset on the `wx2tg-server` service:
   ```yaml
   wx2tg-server:
     environment:
       # iOS / iPad presets: default 8.0.75, available: 8.0.75 / 8.0.81
       WECHAT_IOS_PROTOCOL_PRESET: "8.0.81"
       # Mac presets: default 4.1.1, available: 3.8.10 / 4.1.1 / 4.2.1
       WECHAT_MAC_PROTOCOL_PRESET: "4.2.1"
   ```
3. Recreate `wx2tg-server` (`docker compose up -d wx2tg-server`) and verify via `curl http://127.0.0.1:8058/api/Tools/ProtocolVersion`.
4. Send `/login force` to the Telegram bot (preserves your saved `deviceId` while re-initializing with the new preset) and scan the QR code.

### Why am I prompted to enter a verification code?

- **Before the WeChat QR code:** `/login` is signing in to your personal Telegram MTProto session. Enter the code sent to your Telegram app (and 2FA password if enabled).
- **WeChat refuses or prompts during login:** check the message in the WeChat client and ensure `wx2tg-server`'s network region matches your usual login region.

---

## Workspace Architecture

| Crate | Responsibility |
|---|---|
| `crates/bridge-core` | Domain models (`CanonicalMessage`, `Binding`, `Contact`, `Room`), WeChat XML parsers, Plan 3 Rich HTML & compatibility HTML renderer, inline WeChat emoji mapping |
| `crates/bridge-storage` | Dual-backend `BridgeStore` for **SQLite (WAL)** and **PostgreSQL** (`sqlx`), `v6` auto-handoff/import, durable outbox queue, MTProto sessions |
| `crates/wechat-pad` | Direct `wx2tg-server` HTTP client + Axum callback receiver, login & device fingerprint preservation, media upload/download, group/friend/Moments/voice-transcript APIs |
| `crates/telegram` | Lean Bot API 10.1+ client, long-polling, rich messages, inline spoiler recall edits, Forum Topics, per-chat pacing |
| `crates/telegram-mtproto` | Pure-Rust `grammers 0.12` Bot + User MTProto sessions, group/folder/archive automation, up to 2 GiB file transfer, delete-to-revoke sync |
| `crates/bridge-media` | In-process SILK v3 codec, TGS/WebP rasterizer, QR & image resizing, slim `ffmpeg` wrappers |
| `crates/bridge-webui` | Embedded React WebUI/PWA server, SSE stream, Mini App HMAC auth, Open API, settings hot-reload |
| `crates/bridge-mcp` | Streamable HTTP MCP server exposing all 11 WeChat tools with Bearer auth & origin guard |
| `crates/bridge-automation` | Sandboxed QuickJS (`rquickjs`) automation rule engine |
| `crates/bridge-app` / `crates/wechat-webui` | Main bridge binary (`wechat2tg-rs`) and standalone WebUI entrypoint (`wechat-webui`) |

## Participating in Development

1. Fork the repository and create a feature branch from `rs-v6` (for Rust work) or `v6` (for Node.js `v6` maintenance).
2. Run `cargo clippy --locked --workspace --all-targets -- -D warnings` and `cargo test --locked --workspace` before opening a Pull Request.

## License

[MIT](LICENSE)
