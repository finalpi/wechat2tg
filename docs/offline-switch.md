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
  --prepare-state ./target/debug/prepare-state --output /snapshots/rs-storage
```

4. 每次只会生成新目录。新目录中的 wechat2tg.db 供 Rust 使用，db 子目录是 v6 文件。Rust 运行时不要再设置 V6_SQLITE_DIR。用独立环境验证绑定数量、重叠对象实际目的地、模板、令牌角色、历史、媒体和登录状态后，再决定是否用该目录接管。配置、数据库、Telegram 会话及媒体均含敏感信息，限制文件权限。每次回切都要从当前运行版本最新的完整停机快照开始。

```sh
python scripts/switch_state.py --storage /snapshots/rs-after-use --to v6 --output /snapshots/v6-return
python scripts/switch_state.py --storage /snapshots/v6-after-use --to rs \
  --prepare-state ./target/debug/prepare-state --output /snapshots/rs-return
```

- 输出目录不得与输入重叠。缺少身份、存在未完成投递、未处理 WAL、旧分支修改了非活动库或目的群冲突时停止。工具先复制到同一父目录下的私有暂存区，再更新目标数据并核对，校验通过才发布。需要能容纳一份完整副本及事务日志的空间。
- 已确认记录按真实收件人和 Telegram 群及话题同步。删除绑定写入停用标记，新一代由当前活动数据库决定。旧消息的 0 回执不作为成功证据。失败及未知操作只保留供核查，不重跑旧发送、转账或红包请求。不要将未决请求换个请求号重发。
- 当前无需扫描的身份核对不能替代真实 Telegram 授权。不会从 Rust 密钥反向伪造 GramJS 登录，也不会自动重新授权。首次使用的 GramJS 目录在原 storage 路径内保留。如果登录失效、切换账号或授权被撤销，需要先核对并重新建立正确会话。开关、静态挂载、代理、回调地址和端口仍以部署环境为准。
- v6 旧媒体记录随 SQL 和 storage 目录交接。过期微信媒体、缺失附件、旧回调令牌、微信认证和未转成 v6 可用格式的业务状态，不能由数据库迁移重新生成。若切换前已经产生未知结果，保留原快照及外部回执人工核对。

## PostgreSQL

PG 路径使用 scripts/switch_postgres.sql。只在停止客户端后，先对专用离线恢复副本演练。要求 v6 公共表和 Rust 私有 schema 都已初始化，首次以 v6 为主且 Rust 活动路由、停用标记为空。不要混用微信 Pad 消息数据库。连接参数通过本机 psql 安全配置提供。不要把密码写到命令行或日志。

```sh
psql -X -v target=rs -v mode=off -f scripts/switch_postgres.sql
psql -X -v target=rs -v mode=off -v apply=true -f scripts/switch_postgres.sql
psql -X -v target=v6 -v mode=off -v apply=true -f scripts/switch_postgres.sql
```

默认仅执行预检并回滚。显式设置 apply 时才提交。脚本读取 v6 公共绑定、论坛与 Rust 活动绑定，检查数据库客户端、身份、停机任务及历史代次。共享收件箱、配置和黑名单不需要再次复制。手动改动非活动路由、未初始化目标论坛、账号不符、绑定冲突均应先排查。PG 会话锁需直连或会话级连接池。交换命令不会迁移媒体目录或登录凭据。运行成功后仍需用独立账号完整演练双向发送和切回。

## 回归

- 将 PREPARE_STATE 指向已构建的 prepare-state 后，执行 python scripts/test_switch_state.py。
- scripts/test_switch_postgres.sql 仅在全新、可销毁的本机空库上构造测试表。使用 psql -X -v ON_ERROR_STOP=1 -f scripts/test_switch_postgres.sql。该测试创建数据，禁止在业务库、真实恢复副本或已有表的数据库上执行。
