# v6 与 Rust 的离线状态交接

本工具面向 v6.1.2-dev.45 的已初始化数据库。完整交接需要暂停输入、停止旧进程、检查身份和队列、切换、回读。一次只运行一个微信与 Telegram 消费者。不能让 v6 和 Rust 同时轮询。数据库锁只协调接入同一锁协议的 Rust 主进程。

## SQLite

1. 停止写入并做好一致性备份。使用经检查点处理的完整 storage 快照，保留 db、TG 会话、webui-media、moments、脚本设置和上次切换生成的隐藏清单。另行保留 save-files、微信服务端和相关配置。不要只复制运行中的 .db 文件或手工删除 WAL。
2. 使用 Python 3.10+ 和 SQLite 3.38+。首次从 v6 开始，目录应包含 db/wx2tg.db、db/webui-messages.db、db/puppet.db。首次不接受同一目录中已存在且无基准的 wechat2tg.db。出现独立分叉的数据时应先人工对账。内部工具 prepare-state 根据当前工作区实际 Rust 存储结构初始化目标，不直接接收在线数据库参数。
3. 先省略 --output 预览。报告只含身份摘要、数量和模式。若生产有外部模式覆盖，显式传入实际 --mode off、official_only、categorized 或 unified。四种模式分别对应关闭聚合、只聚合公众号、分类论坛、统一论坛。预览不替代实际输出校验。

```sh
cargo build --locked -p bridge-storage --bin prepare-state
python scripts/switch_state.py --storage /snapshots/v6/storage --to rs --mode off
python scripts/switch_state.py --storage /snapshots/v6/storage --to rs --mode off \
  --prepare-state ./target/debug/prepare-state --rehearse
python scripts/switch_state.py --storage /snapshots/v6/storage --to rs --mode off \
  --prepare-state ./target/debug/prepare-state --output /snapshots/rs-storage
```

4. 建议先运行上面的 --rehearse 命令。工具会在临时目录执行一次切入和一次切回，校验身份、实际目的地、历史总数与游标。它不启动 Bot，也不会发布新目录。预览和演练都要使用已经停写的快照。历史附件数量、找不到缓存的附件数量及旧队列中不确定的消息数会出现在报告中，缺失的原文件仍需单独核对。

5. 正式输出只会生成新目录。新目录中的 wechat2tg.db 供 Rust 使用，db 子目录是 v6 文件。Rust 运行时不要再设置 V6_SQLITE_DIR。用独立环境验证绑定数量、重叠对象实际目的地、模板、令牌角色、历史、媒体和登录状态后，再决定是否用该目录接管。配置、数据库、Telegram 会话及媒体均含敏感信息，限制文件权限。每次回切都要从当前运行版本最新的完整停机快照开始。

```sh
python scripts/switch_state.py --storage /snapshots/rs-after-use --to v6 --output /snapshots/v6-return
python scripts/switch_state.py --storage /snapshots/v6-after-use --to rs \
  --prepare-state ./target/debug/prepare-state --output /snapshots/rs-return
```

- 重复执行同一命令时，仅当源快照、目标代次、生效模式和目标文件摘要均未变化，才会返回 unchanged=true。若目标已投入使用或发生变化，工具拒绝覆盖。请从最新的停机副本重新生成另一目录。
- 若 SQLite 消费者持有 wechat2tg.db.consumer.lock，或者 Telegram 入站日志尚未处理完，工具会拒绝切换。遗留的空锁文件本身不表示进程还在运行。检查只覆盖 Rust 的锁和持久日志，v6 进程及挂载在其他位置的消费者要另行停用。
- 输出目录不得与输入重叠。缺少身份、存在未完成投递、未处理 WAL、旧分支修改了非活动库或目的群冲突时停止。工具先复制到同一父目录下的私有暂存区，再更新目标数据并核对，校验通过才发布。需要能容纳一份完整副本及事务日志的空间。
- 已确认记录按真实收件人和 Telegram 群及话题同步。删除绑定写入停用标记，新一代由当前活动数据库决定。旧消息的 0 回执不作为成功证据。失败及未知操作只保留供核查，不重跑旧发送、转账或红包请求。不要将未决请求换个请求号重发。
- 当前无需扫描的身份核对不能替代真实 Telegram 授权。不会从 Rust 密钥反向伪造 GramJS 登录，也不会自动重新授权。首次使用的 GramJS 目录在原 storage 路径内保留。如果登录失效、切换账号或授权被撤销，需要先核对并重新建立正确会话。开关、静态挂载、代理、回调地址和端口仍以部署环境为准。
- v6 旧媒体记录随 SQL 和 storage 目录交接。过期微信媒体、缺失附件、旧回调令牌、微信认证和未转成 v6 可用格式的业务状态，不能由数据库迁移重新生成。若切换前已经产生未知结果，保留原快照及外部回执人工核对。

### 回切时需要特别核对的内容

- 原始联系人名与备注、群名与群备注分开处理。只更新 v6 通讯录中有明确映射的字段，保留头像以外的 SDK 字段和群成员原始记录。刷新 Rust 端时会清理旧目录中已经不存在的缓存对象。新版本独有且没有 v6 字段的资料仍需保留在原快照中。
- 旧版 Telegram 消息时间允许秒或毫秒，回切时按 v6 秒级时间写消息映射。只采信正数回执。转出的消息会尽可能补齐原始类型、文本、发送人和撤回所需的微信回执，不会用占位消息号冒充可撤回。
- 遇到只有附件文件和历史引用的旧记录，工具会生成 v6 需要的 SQL 元数据。非 UUID 文件名使用确定性别名，保留原文件。原有大小或 SHA-256 校验不一致时中止交接。没有实际缓存的文件仅报告数量，不会在迁移时访问外部地址。
- 旧队列中的不确定记录不自动重试。已撤回的待发消息会取消，不能被延迟返回的成功或重试结果重新加入队列。确需重发的不确定任务，先在 Telegram 核对，再由 WebUI 明确确认。

## PostgreSQL

PG 路径使用 scripts/switch_postgres.sql。只在停止客户端后，先对专用离线恢复副本演练。要求 v6 公共表和 Rust 私有 schema 都已初始化，首次以 v6 为主且 Rust 活动路由、停用标记为空。不要混用微信 Pad 消息数据库。连接参数通过本机 psql 安全配置提供。不要把密码写到命令行或日志。

```sh
psql -X -v target=rs -v mode=off -f scripts/switch_postgres.sql
psql -X -v target=rs -v mode=off -v apply=true -f scripts/switch_postgres.sql
psql -X -v target=v6 -v mode=off -v apply=true -f scripts/switch_postgres.sql
```

默认仅执行预检并回滚。PG 用同一套公共收件箱保存完整正文和源记录，另在回切时给 v6 的 message 表补入有效 Telegram 回执、摘要和媒体类型。若同一 TG 群和消息号已有不同微信会话、话题或消息号，事务会停止。显式设置 apply 时才提交。脚本读取 v6 公共绑定、论坛与 Rust 活动绑定，检查数据库客户端、身份、停机任务及历史代次。共享收件箱、配置和黑名单不需要再次复制。手动改动非活动路由、未初始化目标论坛、账号不符、绑定冲突均应先排查。PG 会话锁需直连或会话级连接池。交换命令不会迁移媒体目录或登录凭据。运行成功后仍需用独立账号完整演练双向发送和切回。

## 回归

- 将 PREPARE_STATE 指向已构建的 prepare-state 后，执行 python scripts/test_switch_state.py。
- scripts/test_switch_postgres.sql 仅在全新、可销毁的本机空库上构造测试表。使用 psql -X -v ON_ERROR_STOP=1 -f scripts/test_switch_postgres.sql。该测试创建数据，禁止在业务库、真实恢复副本或已有表的数据库上执行。
