# wechat2tg-rs (`wechat2tg-rs`)

Clean-slate Rust rewrite of `wechat2tg` + `wx2tg-puppet`, pairing directly with the existing Go Pad server (`wx2tg-server` / `fk-zhang`).

## Design Goals

- **Low footprint**: single statically-linked Rust binary (~15–30 MB), ~55–75 MB Alpine image, ~15–35 MiB steady-state RSS.
- **No glue package**: `wx2tg-puppet` is absorbed directly into the `wechat-pad` crate — zero npm/vendor tarball dance.
- **Anti-risk-control device stability**: never fabricates random `DeviceID` / `DeviceName`; persists exact server-cached `Deviceid_str` & `DeviceName` via `/Login/GetCacheInfo` across restarts and supports zero-rescan attachment via `WX_WXID` / `WX_DEVICE_ID` / `WX_DEVICE_NAME`.
- **Single unified database**: one schema supporting both **SQLite (WAL)** and **PostgreSQL** via `sqlx`, replacing the 5 legacy SQLite files.
- **Strong typing across the pipeline**: algebraic `MessageContent` enum and `Option<T>` eliminate runtime null-pointer message drops (such as group `@openim` messages without `PushContent`).
- **Native Telegram Bot API 10.1 + MTProto**: first-class `sendRichMessage` support with Plan 3 forwarded chat record rendering (`<h4>`, `<footer>`, `<hr/>`, speaker color dots, `<code>` timestamps, `<tg-collage>`, `<details>`), paired with pure-Rust `grammers 0.12` Bot + User MTProto sessions.

## Workspace Crates

| Crate | Responsibility |
| :--- | :--- |
| `crates/bridge-core` | Domain types (`CanonicalMessage`, `MessageContent`, `Contact`, `Room`, `Binding`), WeChat XML parsers (Quote, Forwarded Record, AppMsg/File, Revoke), Plan 3 Rich HTML & Compatibility HTML renderer. |
| `crates/bridge-storage` | Dual-backend `BridgeStore` trait implemented for both **SQLite (WAL)** and **PostgreSQL** (`sqlx`): sessions (including stable `device_id`/`device_name`), contacts, rooms, conversation bindings (group & Forum Topic), bidirectional message ID map, durable outbox queue, MTProto sessions, KV store. |
| `crates/wechat-pad` | Direct `wx2tg-server` HTTP API client + Axum callback receiver, QR login (`ipad`/`ipadX`/`mac`/`car`/`pad`/`win`) & `GetCacheInfo` fingerprint preservation, `HeartBeat`/`TwiceAutoAuth`/`LoginAwaken`, bounded deduplication, background contact/room sync, media upload/download, `/Msg/Revoke`. |
| `crates/telegram` | Lean Bot API 10.1+ client (`reqwest`), long-polling receiver, `sendMessage` / `sendRichMessage` / media upload & download with transient retry + token redaction, Forum Topic creation, per-chat send pacing. |
| `crates/telegram-mtproto` | Pure-Rust Telegram Client API (`grammers 0.12`) with dual **Bot + User MTProto** sessions persisted in SQLite/PostgreSQL: auto-create dedicated groups, title/avatar sync, `WeChat` chat folders, Official Account Forum supergroup & topics, >20 MiB / >50 MiB (up to 2 GiB) large files, delete → WeChat revoke sync, and forwarding other users' group messages. |
| `crates/bridge-media` | QR PNG generation, image preview resizing (`image` crate, no libvips), `ffmpeg` / SILK voice transcoding helpers. |
| `crates/bridge-app` | Configuration, runtime orchestrator, WeChat → Telegram pipeline + durable Outbox worker, Telegram → WeChat pipeline + admin commands (`/start`, `/login`, `/tglogin`, `/tgcode`, `/tg2fa`, `/tglogout`, `/creategroup`, `/createforum`, `/forwardothers`, `/status`, `/bind`, `/unbind`, `/contacts`, `/rooms`). |

## Quick Start

```bash
cp .env.example .env
# Edit BOT_TOKEN, TG_OWNER_ID, TG_API_ID, TG_API_HASH, WX_SERVER_URL, DATABASE_URL
cargo test --workspace
cargo run -p bridge-app
```

---

## Migration TODO List (Feature Parity with `v6`)

### Implemented (Milestone 1)

- [x] Cargo Workspace (7 crates) + Alpine multi-stage `Dockerfile` & `docker-compose.yml`
- [x] SQLite (WAL) + PostgreSQL dual-backend storage (`sqlx`) & durable Outbox retry queue
- [x] WeChat Pad direct client (`ipad`/`ipadX`/`mac`/`car`/`pad`/`win`), `GetCacheInfo` device fingerprint persistence, `HeartBeat` / `TwiceAutoAuth` / `LoginAwaken`, callback + polling receiver, `@openim`-safe group parser
- [x] Bidirectional text, image, basic voice, file, quote (WeChat → TG), forwarded chat records (Plan 3 Bot API 10.1 Rich HTML + `<blockquote expandable>` fallback), revoke sync
- [x] Telegram Bot API 10.1+ client + `grammers 0.12` Bot & User MTProto (auto-create bound group, title/avatar update, `WeChat` folder organizer, Official Account Forum & Topic creation, >20 MiB / >50 MiB up to 2 GiB media transfer, Telegram delete → WeChat revoke, `forward_others`)

### P0 — Core Messaging & Daily Usability

- [ ] **Video & Animation bidirectional forwarding**: WeChat video (`MsgType=43`) download/transcode → Telegram `sendVideo`; Telegram `video` / `animation` (GIF/MP4) → WeChat video/GIF upload.
- [ ] **WeChat Stickers & Telegram Stickers bidirectional conversion**:
  - [ ] WeChat CDN sticker/emoji (`MsgType=47`) download and forwarding to Telegram.
  - [ ] Telegram `.tgs` (Lottie) / `.webm` / `.webp` stickers converted to ≤1 MiB GIF for WeChat.
  - [ ] WeChat built-in emoji (`[微笑]` etc.) ↔ Telegram Custom Emoji mapping, capability probing, and sticker collection history.
- [ ] **Location messages bidirectional forwarding**: WeChat `MsgType=48` XML coordinates ↔ Telegram `location` / `venue`.
- [ ] **Group `@` mention bidirectional resolution**: Telegram `@username` / reply → WeChat `At` list; WeChat `<atuserlist>` → Telegram highlight/mention.
- [ ] **Telegram → WeChat quote/reply forwarding**: Reply to a bridged message in Telegram sends WeChat AppMsg `type=57` quote reference (not plain text).
- [ ] **Voice-to-Text (ASR)**: Speech transcription via Tencent Cloud ASR / WeChat native speech-to-text, editing Telegram voice captions with transcripts.
- [ ] **Custom naming & message templates**: Port `CREATE_ROOM_NAME`, `CREATE_CONTACT_NAME` (`#[alias_first]`, `#[alias]#[[name]]`), custom sender/message format templates, dHash avatar diffing, and optional auto-deletion of group title/avatar change service notices.
- [ ] **Legacy `v6` database migration CLI**: One-shot importer for `bind_group`, contacts/rooms, and `wx2tg-puppet` device config from existing `v6` SQLite/PostgreSQL databases so switching requires zero group recreation and zero QR re-scan.

### P1 — Rich WeChat Interactions & Ops

- [ ] **Official Account multi-article cards & link previews**: Multi-`<item>` Official Account pushes (`type=5`), article cover image rendering, Channels (视频号) & Mini Program card formatting.
- [ ] **Red Packets & Transfers**: Red packet cover/status parsing, interactive Telegram button confirmation for opening red packets, transfer receipt state tracking.
- [ ] **WeChat Moments (朋友圈)**: Sync, Telegram channel/group push, archive storage, and like/comment interactions.
- [ ] **Voice/Video call status notifications**: Incoming/missed WeChat call alerts (`WechatCallStatus`).
- [ ] **Friend request approval, Pat (拍一拍), & Solitaire (接龙)**: Interactive friend-request accept/reject buttons, group member join/leave notices, and solitaire parsing.
- [ ] **Message retention & MQTT alerts**: Scheduled cleanup of old message records (`AUTO_DELETE_OLD_MESSAGES` / `MESSAGE_RETENTION_DAYS`) and MQTT failure/offline notifications.
- [ ] **Full media & protocol integration tests**: Live `wx2tg-server` + Telegram Bot/MTProto + PostgreSQL end-to-end verification suite and `v6` vs `wechat2tg-rs` RSS/image-size benchmarks.

### P2 — Extended Platforms & Ecosystem

- [ ] **WebUI & Telegram Mini App**: Web chat client, live settings editor, log viewer, media proxy, and Telegram Mini App auth.
- [ ] **AI Reply Suggestions & Automation Engine**: OpenAI-compatible reply suggestions and sandboxed rule/solitaire automation engine.
- [ ] **Built-in MCP Server**: Expose WeChat status, contacts, history, send, and revoke tools over HTTP MCP.
- [ ] **GitHub Actions CI/CD**: Automated `cargo clippy` / `cargo test` and multi-arch (`linux/amd64`, `linux/arm64`) Alpine Docker image build & publish pipeline.
