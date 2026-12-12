# wechat2tg-rs (`wechat2tg-rs-v6`)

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
| `crates/bridge-app` | Configuration, runtime orchestrator, WeChat → Telegram pipeline + durable Outbox worker, Telegram → WeChat pipeline + admin commands (`/start`, `/login`, `/tglogin`, `/tgcode`, `/tg2fa`, `/tglogout`, `/creategroup`, `/createtggroup`, `/createforum`, `/forwardothers`, `/status`, `/bind`, `/unbind`, `/contacts`, `/rooms`). |

## Quick Start

```bash
cp .env.example .env
# Edit BOT_TOKEN, TG_OWNER_ID, TG_API_ID, TG_API_HASH, WX_SERVER_URL, DATABASE_URL
cargo test --workspace --locked
cargo run --locked -p bridge-app
```

---


## Switching between v6 and Rust

Use the [offline handoff guide](docs/offline-switch.md) for forward migration, rollback and subsequent cutovers. Stop the previous consumer and use its current, consistent snapshot for each transition. Reusing a stale snapshot can restore old destinations. Switching the image alone does not synchronize independent SQLite databases.

Keep existing service names, storage mounts, and port mappings. The supplied Compose bridge has a wechat2tg network alias for the v6 callback URL. If neither WX_RECEIVE_MODE nor MODE is set, polling is used as in v6. Use callback only with a matching Pad push configuration. The explicit database URL takes precedence over BOT_POSTGRES_DSN.

## Migrating from v6

* Set a positive `TG_OWNER_ID` or import an existing owner. Telegram mode refuses to start without one. Login codes and two-factor passwords belong in the owner's private chat.
* Set `WEBUI_TOKEN` or retrieve the generated token with `wechat2tg-rs --webui-token` in the same environment. Keep the token private. Both WebUI entry points default to port 17863. Run them one at a time. When switching from v6, keep the existing Compose ports, bind address and reverse proxy. The standalone viewer needs a running receiver for live ingestion.
* For a one-way SQLite import only, make a checkpointed snapshot of the stopped v6 `storage/db` directory. Mount the snapshot read-only, set `V6_SQLITE_DIR` to that directory and point `DATABASE_URL` at a separate empty SQLite database. The import marker prevents repeating the copy. Remove the variable once migration succeeds. Retain the original media and Telegram session directories. Historical jobs, payments and archives are not automatically replayed.
* PostgreSQL can read legacy tables from the same database. Prefer a snapshot for rehearsals. Do not run both receivers against one account. `DATABASE_URL` takes priority over `BOT_POSTGRES_DSN`.
* A binding is unique per Telegram chat and topic. Ambiguous legacy routes are quarantined. Inspect them and explicitly `/bind` again. `/unbind` persists across restarts and suppresses automatic recreation for that WeChat target.
* `/forum` controls automatic routing. Use `/forum migrate` in the owner chat to preview changes for existing bindings. Use `/fold` or `/popout` to move individual chats. Adding `sync` copies paged history with per-destination checkpoints. Check membership before copying. Unknown copy results stop the transfer for reconciliation.
* `/creategroup` creates a WeChat group. Use `/createtggroup` for a Telegram group. `/orphans` lists unbound basic groups containing only the owner and bot. Removing a group requires an explicit confirmation.
* `/moments` and `/savemoments` support text, photo archives and one-post navigation in a bound conversation. Daily sync is opt-in per contact and observes a persistent 24-hour interval. Videos and full historical reconstruction are not guaranteed. Large documents need Bot MTProto and writable space under `STORAGE_DIR/transfer`. Unrenderable stickers fall back to files.
* Transcription uses the native WeChat service. MQTT and history expiration are opt-in.

## Delivery and recovery

A Telegram connection failure before sending, or a 429 rate limit, keeps the
delivery queued. Multi-part text resumes at the first unconfirmed part. A 5xx,
a connection reset after writing, or a missing receipt leaves delivery status
unknown. Check the destination before explicitly requesting another send. A
WeChat recall cancels a queued original. WeChat JSON send retries are limited
to connection establishment and never repeat a write after a read timeout.

The WebUI polling status records the last attempt, successful response,
failures and request duration. It does not infer delivery from a working HTTP
listener. An explicit emoji check uses the owner's private chat and attempts
to remove the control message afterward.

## Regression checks

Run from the repository root with Rust, a C toolchain and libclang available.

```sh
cargo build --workspace --locked
cargo test --workspace --locked
python3 scripts/test_bridge.py target/debug/wechat2tg-rs
python3 scripts/test_backlog.py target/debug/wechat2tg-rs
python3 scripts/test_delivery.py target/debug/wechat2tg-rs
PREPARE_STATE="$PWD/target/debug/prepare-state" python3 scripts/test_switch_state.py
(cd webui && npm install && npm run build)
```

The Python tests use disposable SQLite and loopback API servers. They check routing after rebind, durable unbind, reply mentions, idempotent HTTP sends and skipped Telegram deliveries. PostgreSQL, ffmpeg rendering and serving a prebuilt frontend have separate opt-in tests.
