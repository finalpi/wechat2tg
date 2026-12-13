# wechat2tg-rs（`rs-v6`）

中文 | [English](README.md)

轻量级、自托管的 **Rust** 微信与 Telegram 双向消息桥接工具 —— 直接对接 Go 版协议服务端（`wx2tg-server`），与 Node.js `v6` 分支保持完整功能对齐，并支持零丢失双向平滑切换。

## 为什么选择 `rs-v6`（Rust 版）

- **极致轻量**：单个裁剪静态 musl 二进制（约 19 MB），**约 40 MB** Alpine 3.21 多架构镜像（自编译精简 FFmpeg，原生支持 `linux/amd64` 与 `linux/arm64`），常驻 `docker stats` 内存仅 **~5–10 MiB**（`VmRSS` 约 16–22 MB）。
- **无中间胶水层**：将 `wx2tg-puppet` 直接吸收进 `crates/wechat-pad`；SILK v3 语音编解码（`silk-codec`）、TGS/WebP 贴纸光栅化（`rasterlottie` + `image`）以及 Bot/User 双 MTProto 会话（`grammers 0.12`）全部进程内原生运行。
- **统一持久化存储**：单库模式同时支持 **SQLite（WAL）** 与 **PostgreSQL**（`sqlx`），挂载同一 `./config:/app/storage` 目录即可在 `v6` 与 `rs-v6` 之间自动安全交接数据与会话。
- **抗风控设备指纹稳定**：绝不随机伪造 `DeviceID` / `DeviceName`，跨重启完整保留服务端缓存的真实设备信息，并支持免重复扫码恢复。
- **功能对齐 `v6` 并持续增强**：原生 Telegram Bot API 10.1+ 富媒体卡片、完整话题群（Forum Topics）模式及单聊双向 `/fold` / `/popout` 迁移、黑名单管理、文字/图片/视频原位防剧透撤回、Telegraph Instant View、类微信风格 WebUI 与 Telegram Mini App、11 个增强版 MCP 工具、Open API 以及内嵌 JS 自动化引擎。

## 警告信息

> [!WARNING]
> **推荐使用 iPad 或 Mac 协议。** 本项目目前同时维护 **iPad**（`DEVICE_TYPE=ipad`）与 **Mac**（`DEVICE_TYPE=mac`）客户端协议；从 `wx2tg-server:v6.0.41` 起（强烈建议 `v6.0.44+`，已根治原生语音转文字）均支持指定客户端协议版本预设：`WECHAT_IOS_PROTOCOL_PRESET`（默认 `8.0.75`，可选 `8.0.75` / `8.0.81`）、`WECHAT_MAC_PROTOCOL_PRESET`（默认 `4.1.1`，可选 `3.8.10` / `4.1.1` / `4.2.1`），详见[协议版本预设切换说明](#登录提示--106你的应用版本过低怎么办)。其他协议请谨慎选择；据用户反馈，Windows 协议存在封号风险，请勿使用。
>
> 本项目不是微信官方客户端，仅供技术研究和学习，严禁用于非法用途。微信可能拒绝登录、使会话失效或限制账号；能登录不代表能一直在线。
>
> 请妥善保管 Bot Token、WebUI Token、Telegram / 微信会话、密码、验证码和登录二维码。未绑定的 Bot 会把第一个在私聊发送 `/login` 的人设为主人（或通过 `TG_OWNER_ID` 预先锁定）。默认 Compose 会对外开放 WebUI 的 `17863` 端口，请限制来源或在公网使用 HTTPS 反向代理。

## 使用前需要准备什么

| 需要什么 | 用途 |
|---|---|
| Telegram 机器人及 `BOT_TOKEN` | 通过 [@BotFather](https://t.me/BotFather) 创建，用于认证机器人。 |
| Telegram `API_ID` 和 `API_HASH` | 在 [my.telegram.org](https://my.telegram.org/) 创建应用获取（`API_ID`/`API_HASH` 与 `TG_API_ID`/`TG_API_HASH` 两种变量名均兼容）。这两个值用于标识应用，不等于个人账号已登录。 |
| Telegram 个人账号 | `/login` 会在没有可用会话时通过纯 Rust MTProto 先登录个人账号（若目录中已有旧版 `v6` 的 `storage/tg-user-session` 与 `tg-session` 会自动导入），用于建群、拉 Bot 进群、整理文件夹、自动归档及话题群管理。 |
| 微信账号和主力设备 | 完成 Telegram 登录后，用微信扫码或确认登录。`DEVICE_TYPE`（`WX_DEVICE_TYPE`）是服务端协议类型，与主力设备型号/版本无关。 |
| 部署主机 | 推荐 Docker Compose v2；本地开发需 Rust 1.85+ 与 Node.js 22+。标准部署包含 `wechat2tg-rs`、`wx2tg-server` 和 Redis，`BASE_API`（`WX_SERVER_URL`）指向微信服务端 API。 |

**登录顺序：** 配好 Bot → 在机器人私聊发送 `/login` → 按提示完成 Telegram 个人账号登录（已有可用会话会自动跳过）→ 扫码或确认微信登录。Telegram 要求输入验证码不代表 `BOT_TOKEN` 或 `API_ID`/`API_HASH` 填错了。大文件收发（超 20 MiB / 50 MiB，最高 2 GiB）走 Bot 自己的 MTProto 会话，不消耗个人账号通道。

镜像发布通道（原生支持 `linux/amd64` 与 `linux/arm64`）：
- **正式版**（推送标签 `rs-v6.<minor>.<patch>`，如 `rs-v6.1.0`）：`finalpi/wechat2tg:rs-v6.1.0`、`finalpi/wechat2tg:rs-v6`、`finalpi/wechat2tg:rs-latest`（自动创建 GitHub Release）
- **开发预览版**（推送标签 `rs-v6.<minor>.<patch>-dev.<n>`，如 `rs-v6.1.0-dev.1`，或推送 `rs-v6` 分支）：`finalpi/wechat2tg:rs-v6-dev`、`finalpi/wechat2tg:rs-dev`（打标签时同步发布版本标签与 GitHub Pre-release）

推荐搭配服务端：**`finalpi/wx2tg-server:v6-latest`**（`v6.0.44+`）。交流群：[Telegram 用户群](https://t.me/+AD02MEZa-og3ZGY1)。

## 目前能做什么、不能做什么

### 微信登录兼容性

推荐使用重点维护的 iPad 或 Mac 协议（支持通过 `WECHAT_IOS_PROTOCOL_PRESET` / `WECHAT_MAC_PROTOCOL_PRESET` 切换客户端版本预设），但无法保证所有账号都能成功登录。如果微信更新策略导致登录被拒，请尝试切换新版预设或等待服务端更新；更换 Telegram 凭证无法解决微信侧拒登问题。

如遇登录失败，欢迎提交 [微信登录失败统计](https://github.com/finalpi/wechat2tg/issues/new?template=wechat-login.yml)，写明**主力设备型号和微信准确版本**、`DEVICE_TYPE`、`wx2tg-server` 具体版本、`rs-v6` 镜像摘要/提交号及卡在哪一步。切勿公开账号、凭证、二维码或原始日志。

### 主要功能

1. 双向收发微信单聊、微信群聊、公众号以及企业微信（WeCom）消息
2. 灵活的单聊/群聊消息屏蔽与完整 `/blacklist` 黑名单管理（支持增删改查）
3. 多种 Telegram 会话路由模式：独立群模式（默认）、仅公众号话题模式、全量话题群（Forum Topics）模式，并支持单会话 `/fold` 与 `/popout` 双向迁移
4. 7 天无活跃自动归档，新消息收发时自动移出归档
5. 基于当前微信聊天上下文生成 AI 回复建议（`/ai`）
6. 内置类微信风格 WebUI & PWA（支持 Telegram Mini App）、SSE 实时推送、浏览器桌面通知、群/好友管理、消息模板实时预览及热更新配置
7. 11 个增强版微信 MCP 工具（`/mcp`），支持分页、增量拉取、精简模式、结构化 `@` 信息及只读/读写分离 Token
8. 独立权限隔离的 Open API（`/api/open/*`）、内嵌 QuickJS（`rquickjs`）自动化脚本及可选 MQTT 掉线告警

### 支持的消息类型

#### 微信 → Telegram

- [x] 文本消息与表情（支持 [WeChatPack](https://t.me/addemoji/WeChatPack) 行内自定义表情）
- [x] 企业微信（WeCom）消息
- [x] 微信表情包（静态与动态 WebP/GIF；TGS/WebP 进程内直接光栅化）
- [x] 图片消息与视频消息（支持高清封面抽帧与旋转角度识别）
- [x] 语音消息（进程内 SILK v3 ↔ OGG/Opus 转码，点击 **微信语音转文字** 原地更新语音文字说明，不再多发冗余气泡）
- [x] 文件消息（磁盘流式大文件收发：Telegram → 微信最高 1 GiB，微信 → Telegram 超 50 MB 自动走 Bot MTProto 并带实时进度条；超 1 MiB 出箱媒体自动落盘避免内存飙升）
- [x] 合并转发聊天记录（Plan 3 富文本排版、多层嵌套展开、`datatype=37` 自定义表情与流式附件下载）
- [x] 视频号消息（展示封面预览卡片，按需解密并转发视频）
- [x] 链接与公众号文章消息（支持可选 Telegraph Instant View 即时预览）
- [x] 群聊消息与原生 `@`（微信 → Telegram 自动将 `@所有人`/`@你` 转为 Telegram `@你`；Telegram → 微信支持引用回复发 `@ 内容`、直接输入 `@昵称 内容`/`@所有人` 及 `/at` 多选面板，发送后贴 `👌` 确认）
- [x] 好友申请与新好友名片（展示头像名片并附一键 **✏️ 修改备注** 按钮）
- [x] 位置消息（原生 Telegram 地点卡片，支持 `/location` 还原可转发位置）
- [x] 撤回消息（文字原位编辑为 `<tg-spoiler>` 剧透遮罩，图片/视频/动图原位加上原生 `has_spoiler: true` 模糊遮罩并标记 `↶`）
- [x] 红包消息（机器人主人确认后手动领取并回显金额，不支持自动抢红包）
- [x] 群接龙消息（支持一键 **参与接龙**、`/join` 自定义内容参与、`/solitaire` 发起接龙）
- [x] 音视频通话（仅通知提醒）
- [ ] 小程序交互运行（目前展示摘要卡片）

#### Telegram → 微信

- [x] 文本消息、引用回复与群聊原生 `@`
- [x] 贴纸表情（静态 WebP、动态 TGS、透明通道 VP9 WebM 自动转微信 GIF）
- [x] 图片、视频、文件（流式最高 1 GiB）及语音（OGG/Opus 进程内直转 SILK v3）
- [x] 位置 / 地点消息（微信端收到原生位置卡片）
- [x] 撤回消息：引用回复发 `/revoke`，**或直接在 Telegram 删除自己刚发的消息**（超级群与普通基础群均支持，在微信撤回时限内自动同步撤回）

### 会话路由模式：独立群与话题群（Forum Topics）

`rs-v6` 默认使用**独立群模式**（每个微信联系人/群对应一个 Telegram 私有群），并按账号上限自动分配到 `WeChat`、`WeChat 2`、`WeChat 3` 等聊天文件夹。

同时可通过 `/forum` 或 `/settings` 按需开启：

- **仅公众号/服务号话题模式**（`OFFICIAL_ACCOUNT_FORUM_ENABLED=true` / `OFFICIAL_ACCOUNT_TOPICS_ENABLED=true`）：把所有公众号集中到一个私有话题群中，每个公众号占一个独立 Topic，个人和群聊继续保持独立群。
- **全量话题群模式**（`/forum`）：所有聊天收拢至单个统一话题群，或按联系人 / 群聊 / 公众号分群管理。
- **共存与单会话互转**：
  - `/fold [sync]`：把当前独立群折叠进话题群（加 `sync` 可分页同步历史）。
  - `/popout [sync]`：把当前话题提取回独立群（若之前存在已归档独立群会自动复用）。
- **7 天自动归档与活跃移出**：超过 `AUTO_ARCHIVE_DAYS`（默认 `7` 天）无互动的绑定群自动归档，一旦收发新消息自动移出归档。

### 微信行内自定义表情

`WECHAT_CUSTOM_EMOJI_ENABLED=true`（默认自动模式开启）会将 `[微笑]`、`[捂脸]` 等原生表情渲染为 [WeChatPack](https://t.me/addemoji/WeChatPack) 行内自定义表情（需机器人主人具备 Telegram Premium 或 Fragment 资格），不满足条件时自动降级兼容展示。可通过 `/display` 或 WebUI 查看与覆盖展示模式（`auto` / `enhanced` / `compatible`）。

### WebUI、PWA 与 Telegram Mini App

WebUI 随程序默认启动在 TCP `17863`（`http://<服务器地址>:17863/`），与 MCP（`/mcp`）共用端口：

- **类微信聊天界面**：回车发送、SSE 实时推送（无轮询）、浏览器桌面通知、群聊/好友管理（创建群聊、邀请成员、改群名/群公告、退群、删好友）以及 Telegram 同步状态追踪。
- **可视化控制台（`/manage`）**：配置 Telegram / 微信连接、代理、消息模板（带实时预览与一键重置）、AI 模型拉取与连通性测试、MCP 凭证和自动化规则；消息模板与 `OPEN_API_KEY` 保存后立即热生效。
- **Telegram Mini App**：配置 `WEBUI_MINI_APP_URL=https://你的域名/` 并重启，即可从机器人私聊菜单直接打开控制台；后端通过 Telegram `initData` 签名校验且**仅放行已绑定的机器人主人**。
- **登录凭证**：配置 `WEBUI_TOKEN`（至少 16 位），或通过以下命令查看自动生成的访问令牌：
  ```bash
  docker compose exec wechat2tg-rs wechat2tg-rs --webui-token
  ```
- **独立纯 WebUI 模式**：可通过 `docker compose --profile standalone-webui up -d wechat-webui` 启动不含 Telegram 桥接的独立 WebUI（复用 `17863` 端口前请先停止主容器）。

> [!IMPORTANT]
> WebUI 消息记录来自本项目已保存/同步的数据，而非全量微信云端历史；常见图片、语音（含转文字）、视频、文件、公众号文章、合并转发与红包均已支持，复杂小程序卡片与实时通话仍仅做摘要展示。

### MCP 接入（`/mcp`）

可在 WebUI **MCP 接入**页面即时开关 MCP，并分别查看或轮换只读令牌（`MCP_READ_TOKEN`）和读写令牌（`MCP_TOKEN`）。全部 11 个工具在 `rs-v6` 中均已做上下文效率优化（支持 `limit`、`after` 增量拉取、`compact` 精简模式、入站结构化 `mentions`/`mentionsMe`、`wechat_status` 返回自身昵称以及本地可读时间戳）：

| 工具 | 用途 |
|---|---|
| `wechat_status` | 查询微信/Telegram 在线状态与当前登录账号昵称 |
| `wechat_search_contacts` | 搜索联系人与群聊 |
| `wechat_get_group_members` | 搜索群成员并获取原生 `@` 所需成员 ID |
| `wechat_list_conversations` | 按最近活跃列出已保存会话（支持 `limit`） |
| `wechat_read_messages` | 检索与分页读取会话历史（支持 `limit`、`before`、`after`、`compact`） |
| `wechat_get_new_messages` | 基于持久化游标拉取最新入站消息 |
| `wechat_send_text` | 幂等发送文本（支持 `requestId`、同时传 `replyToId` 与原生 `mentions`） |
| `wechat_revoke_message` | 显式确认后撤回自己刚发出的可撤回消息 |
| `wechat_send_media` | 发送已上传附件或经本地 stdio 桥接发送本地文件 |
| `wechat_download_attachment` | 下载普通消息或合并转发记录中的附件 |
| `wechat_get_send_status` | 查询微信侧提交回执与 Telegram 同步状态 |

### Open API（`/api/open/*`）

如需外部脚本接入，可在 WebUI **设置 → 高级**或环境变量配置独立 `OPEN_API_KEY`（至少 16 位，保存后免重启热生效），通过 `X-API-Key: <key>` 或 `Authorization: Bearer <key>` 认证，权限严格隔离在 `/api/open/*`：

- `GET /api/open/capabilities`：查询开放能力
- `GET /api/open/official/accounts?q=<关键词>&limit=<数量>`：搜索已关注公众号
- `POST /api/open/official/send`：向指定公众号（`gh_*`）发文本，支持 `waitReply` 等待即时回复
- `GET /api/open/official/messages?wxId=<gh_*>&limit=<数量>`：读取公众号最近消息

---

## 安装与部署

### Docker Compose（推荐）

`finalpi/wechat2tg:rs-v6`（正式版）/ `finalpi/wechat2tg:rs-dev`（开发版）与 `finalpi/wx2tg-server:v6-latest` 均原生发布 **`linux/amd64`** 与 **`linux/arm64`** 多架构镜像。

```bash
test -e .env || cp .env.example .env
mkdir -p conf
# 准备 conf/app.conf，并将 redislink 指向 wx2tg-redis:6379
docker compose pull
docker compose up -d
```

示例 `docker-compose.yml`（仓库完整版见 [docker-compose.yml](docker-compose.yml)）：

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
      # 数据库后端：留空默认使用 SQLite（./config/wechat2tg.db），或填写 PostgreSQL DSN
      BOT_POSTGRES_DSN: "${BOT_POSTGRES_DSN:-}"
      BOT_POSTGRES_AUTO_MIGRATE: "${BOT_POSTGRES_AUTO_MIGRATE:-false}"
      MESSAGE_STORE_POSTGRES_DSN: ""
    volumes:
      - ./config:/app/storage
      - ./save-files:/app/save-files
    ports:
      - "${WEBUI_BIND_ADDRESS:-0.0.0.0}:${WEBUI_PORT:-17863}:${WEBUI_PORT:-17863}"
      # - "8056:8056" # 同网络回调通过 wechat2tg 别名直连，仅跨主机回调时再取消注释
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
      # 登录报 -106 时可切换新版协议预设（默认：8.0.75 / 4.1.1）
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

**消息接收模式：** `.env.example` 默认 `MODE=callback`（`CALLBACK_PORT=8056`），Compose 网络别名 `wechat2tg` 可让 `wx2tg-server` 直接回调 `http://wechat2tg:8056/message/callback/{0}`，无需对外暴露 `8056` 端口。若想改用轮询，设 `MODE=polling`（或 `WX_RECEIVE_MODE=polling`）并在 `conf/app.conf` 中关闭 `msgpush` 和 `syncmessage`。

| 宿主机端口 | 服务 | 默认暴露范围 |
|---|---|---|
| TCP `17863` | WebUI 与 MCP（`/mcp`） | 全部网卡（可设 `WEBUI_BIND_ADDRESS=127.0.0.1` 仅限本机） |
| TCP `8058` | `wx2tg-server` 微信协议接口 | 按 Compose 配置 |
| TCP `16379` | Redis（容器内 `6379`） | 按 Compose 配置 |
| TCP `8056` | 可选 `callback` 监听端口 | 默认仅 Compose 内部网络可达 |

### 数据库后端：SQLite 与 PostgreSQL

- **SQLite（默认，开箱即用）**：所有数据统一保存在 `./config/wechat2tg.db`（WAL 模式）。
- **PostgreSQL（可选）**：设置 `DATABASE_URL` 或 `BOT_POSTGRES_DSN`（`DATABASE_URL` 优先），可通过 `PG_MAX_CONNECTIONS` 调整连接池大小（默认 `4`，另占 1 条会话用于 `pg_advisory_lock`）。

### 在 `v6` 与 `rs-v6` 之间平滑切换

- **同目录直接换镜像（共用 `./config:/app/storage`）**：先正常停止旧容器（切勿同时运行 `v6` 与 `rs-v6` 消费同一微信账号），将镜像在 `finalpi/wechat2tg:latest` 与 `finalpi/wechat2tg:rs-dev` 之间替换后启动即可。内置自动交接逻辑会安全执行 WAL checkpoint、迁移会话/绑定/通讯录/历史消息及 MTProto 会话，支持往返切换。
- **离线快照 / PostgreSQL 切换**：参见 [离线切换与迁移指南](docs/offline-switch.md)。切换前建议先备份 `./config` 与 `.env`。

### 关闭机器人隐私模式

在 [@BotFather](https://t.me/BotFather) 发送 `/mybots` → 选择你的 Bot → `Bot Settings` → `Group Privacy` → `Turn off`，确保机器人能接收绑定群内的全部消息。

### 本地开发与回归测试

需要 Rust（edition 2024 / 1.85+）、C 工具链与 `libclang`、`ffmpeg`，以及 Node.js 22+（构建 WebUI）：

```bash
cp .env.example .env
(cd webui && npm ci && npm run build)
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --bin wechat2tg-rs

# 离线端到端回归测试（临时 SQLite + 本地 mock 服务，不发真实微信消息）
python3 scripts/test_bridge.py target/debug/wechat2tg-rs
python3 scripts/test_backlog.py target/debug/wechat2tg-rs
python3 scripts/test_delivery.py target/debug/wechat2tg-rs
PREPARE_STATE="$PWD/target/debug/wechat2tg-rs" python3 scripts/test_switch_state.py
```

---

## Bot 指令列表

### 登录与基础设置
- `/start`：欢迎页、初始化引导与快捷入口
- `/login`：按需完成 Telegram 个人账号 MTProto 登录并启动微信登录（`/login force` 保留 `deviceId` 强制重新初始化会话）
- `/relogin`：意外掉线后尝试使用缓存凭证二次登录
- `/logout`：退出登录并清理缓存会话
- `/settings`：交互式设置面板（公众号接收、表情链接、自己发的消息、启动同步、语音转文字、UI 图标、合并连续发送人、7 天自动归档等）
- `/display [global] auto | enhanced | compatible | inherit`：查看或设置 Telegram 富媒体展示模式与主人会员状态
- `/help`：查看指令帮助

### 通讯录、绑定与会话管理
- `/user [关键词]`：搜索/列出个人微信联系人，建群或绑定到当前群
- `/room [关键词]`：搜索/列出微信群聊，建群或绑定到当前群
- `/official [关键词]`：搜索/列出微信公众号，建群或绑定到当前群
- `/contacts [关键词]`：只读通讯录查询（含企业微信）；在已绑定单聊群内直接查看该联系人详情
- `/info`（别名 `/member`）：查看当前聊天或话题绑定的微信资料（群聊含分页成员列表）
- `/members [关键词]`：只读分页浏览指定微信群的成员列表与资料
- `/sync`：立即从微信接口全量同步联系人、群聊与群成员
- `/unbind`：解除当前群/话题的绑定（持久化生效，不会自动重建）
- `/quit`：删除并解绑当前 Telegram 群（**不会**退出微信群）
- `/orphans`：扫描并清理未绑定的 2 人孤儿 Telegram 群

### 话题群与消息屏蔽
- `/forum`：管理话题群模式（独立群 / 仅公众号话题 / 全量话题群）及批量迁移预览
- `/fold [sync]`：把当前独立群折叠进话题群（加 `sync` 可同步历史消息）
- `/popout [sync]`：把当前话题提取回独立群（优先复用之前归档的独立群）
- `/message`：开关当前会话的微信消息转发
- `/blacklist`：黑名单管理（新增、编辑、移除、搜索屏蔽会话）
- `/forward`：开关是否转发群内其他 Telegram 成员/机器人的消息到微信

### 消息互动、群聊与好友管理
- `/at [关键词] [消息]`：在绑定的微信群中发送原生 `@`（支持多选面板、`/at 名字 内容`、引用回复 `@ 内容` 及直接输入 `@昵称 内容`/`@所有人`）
- `/revoke`：引用回复消息并撤回（也可直接在 Telegram 删除自己发出的消息触发同步撤回）
- `/location`：回复位置卡片还原为可转发的 Telegram 地点消息
- `/collect`：回复图片或表情将其收藏到个人 Telegram 贴纸包
- `/remark [新备注]`：设置或清空绑定好友备注（传 `-` 清空）
- `/nick [新群昵称]`：设置或清空自己在当前微信群的群昵称（传 `-` 恢复默认；需 `wx2tg-server:v6.0.42+`）
- `/add <手机号>`：通过手机号添加微信好友
- `/creategroup`：勾选好友创建新的微信群聊
- `/group`：群聊/好友管理菜单（改群名、改群公告、邀请成员、退出微信群、删除好友）
- `/invite`：邀请好友加入当前微信群
- `/announce`：编辑当前微信群公告（需群主/管理员权限）
- `/quitgroup`：退出当前微信群（需二次确认）
- `/follow [二维码链接]`：通过二维码图片或链接关注公众号
- `/getqr`：获取个人微信二维码名片

### AI、接龙与朋友圈
- `/ai [提示词]`：结合近期微信上下文生成回复建议（`/ai context 30` 保存默认条数；`/ai -n 30 ...` 单次覆盖）
- `/solitaire 标题 | 第一条 | 底部说明`：在绑定群发起微信接龙
- `/join <内容>`：用自定义文本参与当前群接龙
- `/moments`：查看绑定联系人的朋友圈及本地归档
- `/savemoments`：归档该联系人当前可见的全部朋友圈

> 群内均支持带 `@你的机器人` 后缀触发，例如 `/user@your_bot 张三`、`/room@your_bot 研发群`。

---

## 主要环境变量

完整模板见 [.env.example](.env.example)。**优先级：非空环境变量 > 数据库配置 > 内置默认值**，同时兼容 `rs-v6` 与 `v6` 变量名。

| 变量名（兼容 `v6` 别名） | 必填 | 说明 |
|---|---|---|
| `BOT_TOKEN` | 桥接必填 | [@BotFather](https://t.me/BotFather) 颁发的机器人 Token；留空或 `TG_ENABLED=false` 可仅运行 WebUI |
| `TG_API_ID`（`API_ID`）、`TG_API_HASH`（`API_HASH`） | 桥接必填 | [my.telegram.org](https://my.telegram.org/) 申请的 Telegram API 凭证 |
| `TG_OWNER_ID` | 推荐 | 机器人主人数字 UID（不填时由首次 `/login` 自动绑定或从 `v6` 导入） |
| `WX_SERVER_URL`（`BASE_API`） | 是 | `wx2tg-server` 完整 API 地址，如 `http://wx2tg-server:8058/api` |
| `WX_DEVICE_TYPE`（`DEVICE_TYPE`） | 是 | 微信登录协议：`ipad` / `mac`（推荐维护），其余 `car`/`pad`/`win`/`ipadX` 慎用 |
| `MODE`（`WX_RECEIVE_MODE`）、`CALLBACK_PORT` | 否 | 接收模式：`callback`（默认，端口 `8056`）或 `polling`（`WX_POLL_INTERVAL_MS`，默认 `1500`） |
| `DATABASE_URL`（`BOT_POSTGRES_DSN`） | 否 | 留空默认 SQLite（`storage/wechat2tg.db`）；填写 PostgreSQL URI 启用 PG |
| `TG_PROXY`（`PROXY_*`） | 否 | Telegram 代理（支持 `socks5://...`/`http://...` 或 `v6` 的 `PROXY_PROTOCOL`/`PROXY_HOST`/`PROXY_PORT`） |
| `WX_PROXY_IP`（`WX_PROXY_HOST`）、`WX_PROXY_USER`、`WX_PROXY_PASSWORD` | 否 | 微信独立 SOCKS 登录代理 |
| `WEBUI_ENABLED`、`WEBUI_PORT`、`WEBUI_BIND_ADDRESS`、`WEBUI_TOKEN` | 否 | WebUI/MCP 监听设置（默认 `true`/`17863`/`0.0.0.0`），Token 至少 16 位（留空自动生成） |
| `WEBUI_MINI_APP_URL` | 否 | 公网 HTTPS 根地址（`https://你的域名/`），启用 Telegram Mini App 控制台 |
| `OPEN_API_KEY` | 否 | 仅限 `/api/open/*` 的最小权限密钥（至少 16 位），WebUI 保存后热生效 |
| `MCP_ENABLED`、`MCP_TOKEN`、`MCP_READ_TOKEN` | 否 | MCP 开关及独立的读写 / 只读令牌 |
| `AI_API_URL`、`AI_API_KEY`、`AI_MODEL`、`AI_CONTEXT_LIMIT` | 否 | `/ai` 回复建议使用的 OpenAI 兼容接口（默认模型 `gpt-4o-mini`，上下文 `20` 条） |
| `VOICE_TRANSCRIPT_PROVIDER`、`TENCENT_SECRET_ID`、`TENCENT_SECRET_KEY` | 否 | 语音转文字通道（默认 `auto` 走微信原生，可选腾讯云 ASR） |
| `OFFICIAL_ACCOUNT_FORUM_ENABLED`（`OFFICIAL_ACCOUNT_TOPICS_ENABLED`） | 否 | 是否将公众号集中到独立话题群（默认 `false`） |
| `AUTO_ARCHIVE_DAYS` | 否 | 绑定群自动归档闲置天数（默认 `7`，填 `0` 关闭） |
| `AUTO_DELETE_OLD_MESSAGES`、`MESSAGE_RETENTION_DAYS` | 否 | 定时清理历史消息（默认 `false` / `7` 天） |
| `TOKIO_WORKER_THREADS` | 否 | Tokio 工作线程数（默认 `2`，兼顾低内存占用） |
| `MQTT_ENABLED`、`MQTT_BROKER_URL`、`MQTT_TOPIC`、`MQTT_NOTIFY_FAIL_COUNT` | 否 | 可选 MQTT 掉线与心跳异常告警 |
| `RUST_LOG`（`LOG_LEVEL`） | 否 | 日志级别，默认 `info` |

---

## 语音转文字

1. 将 `BASE_API`（`WX_SERVER_URL`）指向已登录的 `wx2tg-server`（强烈推荐 **`v6.0.44+`**，已完整修复长语音多分片、本人发出语音及分片下载识别问题）。
2. 机器人主人点击转发语音下方的 **微信语音转文字** 按钮，识别结果会**原地更新到该语音消息的文字说明**中，不会额外多刷一条回复消息。
3. 如需腾讯云 ASR 识别，可在环境变量或 WebUI 填入 `TENCENT_SECRET_ID` / `TENCENT_SECRET_KEY`。

## 获取 `API_ID` 与 `API_HASH`

1. 登录 [my.telegram.org](https://my.telegram.org/)
2. 点击 **API development tools**，填写应用名称与简称（其余可选）
3. 点击 **Create application**，复制 `App api_id` 和 `App api_hash`

## 自定义消息模板

可通过环境变量或 WebUI **消息样式**编辑（保存后立即热生效，支持样例预览与一键恢复默认）：

```dotenv
CONTACT_MESSAGE='<b>#[alias_first]: </b>'
OFFICIAL_MESSAGE='<b>#[name]: </b>'
ROOM_MESSAGE='<b>#[member_name]: </b>'
CONTACT_MESSAGE_GROUP='<b>#[alias_first]: </b>'
OFFICIAL_MESSAGE_GROUP='<b>#[name]: </b>'
ROOM_MESSAGE_GROUP='<b>#[member_name]: </b>'
MESSAGE_DISPLAY='#[identity]#[br]#[body]'
```

可用占位符：`#[alias]`（好友备注）、`#[name]`（微信昵称）、`#[topic]`（群名）、`#[member_name]`（群内昵称，未设置时回退微信昵称，绝不使用私人备注）、`#[alias_first]`（优先备注，无备注显示昵称）、`#[identity]`、`#[body]`、`#[br]`。

---

## 常见问题

### 登录提示 `-106`（“你的应用版本过低”）怎么办？

从 `wx2tg-server:v6.0.41` 起，服务端内置多套协议版本预设，无需重新编译即可配置切换：

1. 将 `wx2tg-server` 升级到 `finalpi/wx2tg-server:v6-latest`（推荐 `v6.0.44+`）。
2. 在 `wx2tg-server` 中指定新版预设（环境变量优先于 `conf/app.conf`）：
   ```yaml
   wx2tg-server:
     environment:
       # iOS / iPad 预设：默认 8.0.75，可选：8.0.75 / 8.0.81
       WECHAT_IOS_PROTOCOL_PRESET: "8.0.81"
       # Mac 预设：默认 4.1.1，可选：3.8.10 / 4.1.1 / 4.2.1
       WECHAT_MAC_PROTOCOL_PRESET: "4.2.1"
   ```
3. 重建服务端（`docker compose up -d wx2tg-server`）并通过 `curl http://127.0.0.1:8058/api/Tools/ProtocolVersion` 确认生效预设。
4. 给 Telegram 机器人发送 `/login force`（保留原有 `deviceId` 并按新版本重新初始化会话）重新扫码登录。

### 为什么登录时会提示输入验证码？

- **微信二维码出现之前：** `/login` 正在登录你的 Telegram 个人账号 MTProto 会话，按提示填入 Telegram 收到的验证码即可（若开启了两步验证会继续询问密码）。
- **微信侧拦截或拒登：** 请查看微信手机端提示，并确认 `wx2tg-server` 所在网络地区与常用登录地一致。

---

## 工作区模块架构

| Crate | 职责 |
|---|---|
| `crates/bridge-core` | 核心领域模型（`CanonicalMessage`、`Binding`、`Contact`、`Room`）、微信 XML 解析器、Plan 3 富文本与兼容 HTML 渲染、行内自定义表情映射 |
| `crates/bridge-storage` | **SQLite（WAL）** 与 **PostgreSQL** 双后端存储（`sqlx`）、`v6` 自动交接/导入、持久化出箱队列、MTProto 会话存储 |
| `crates/wechat-pad` | 直连 `wx2tg-server` HTTP 客户端与 Axum 回调服务、登录与设备指纹持久化、媒体收发、群/好友/朋友圈/语音转文字接口 |
| `crates/telegram` | 精简 Bot API 10.1+ 客户端、长轮询、富媒体卡片、原位剧透撤回编辑、话题群操作、分会话限速 |
| `crates/telegram-mtproto` | 纯 Rust `grammers 0.12` Bot + User 双 MTProto 会话、建群/文件夹/归档自动化、最高 2 GiB 大文件传输、删消息同步撤回 |
| `crates/bridge-media` | 进程内 SILK v3 编解码、TGS/WebP 光栅化、二维码与图片缩放、精简 `ffmpeg` 封装 |
| `crates/bridge-webui` | 内嵌 React WebUI/PWA 服务、SSE 推送、Mini App HMAC 鉴权、Open API、配置热更新 |
| `crates/bridge-mcp` | Streamable HTTP MCP 服务端，提供 11 个微信工具、Bearer 鉴权与 Origin 校验 |
| `crates/bridge-automation` | 内嵌 QuickJS（`rquickjs`）自动化规则执行引擎 |
| `crates/bridge-app` / `crates/wechat-webui` | 主桥接二进制（`wechat2tg-rs`）与独立 WebUI 入口（`wechat-webui`） |

## 参与开发

1. Fork 仓库并基于 `rs-v6`（Rust 版）或 `v6`（Node.js 维护版）创建功能分支。
2. 提交 Pull Request 前请确保通过 `cargo clippy --locked --workspace --all-targets -- -D warnings` 与 `cargo test --locked --workspace`。

## 开源协议

[MIT](LICENSE)
