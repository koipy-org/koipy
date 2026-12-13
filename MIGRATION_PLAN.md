# Koipy Python -> Rust 完整迁移方案

> 本文是后续实现 agent 的执行规范，不是高层愿景。所有“完成”均须由可重复的兼容测试证明。

## 0. 文档元数据

| 项目 | 值 |
| --- | --- |
| 原项目 | `E:\Project\koipy`（本地只读对照） |
| Rust 项目 | `E:\Project\koipy-rust` |
| 审计日期 | 2026-07-21 初版；2026-11-12 重锚 2.1.1；2026-12-13 增量核对（§8.1） |
| 本轮源码对照 | Python `dev` `abcbfe2`（`utils/config.py`：`2.1.2-dev`）与 Rust `rust` `2d0f208`（workspace：`3.0.0`） |
| 原项目差分基线 | `build` `dbb7160`（2.1.1 正式版）；API v4 和订阅注释的基线例外见 §8 |
| 历史基线 | `65dd63f` / `2.0.2-dev`（2026-07-21 初版审计，仅用于对照历史结论） |
| 包元数据版本 | `pyproject.toml` 中的 `2.0.1` |
| `version.txt` | `1.12.1`（与运行版本不一致，迁移时必须统一版本来源） |
| 初版审计规模 | Git 跟踪的生产 Python 文件 120 个，约 19,252 行；跟踪测试 3 个，约 257 行 |
| 目标 Rust 工具链 | Rust stable，基线机器为 `rustc/cargo 1.93.1`；在 `rust-toolchain.toml` 固定已验证版本 |

### 0.1 基线与范围来源

1. 功能基线必须以原仓库上述提交的 **Git 跟踪文件** 为准，而不是工作区所有文件。
2. `o/`、`logs/`、`results/`、`key/`、`*.session`、`.env`、真实 `config.yaml*`、下载后的 Twemoji/Bun/Sub-Store/gojajs 等是构建或运行数据，不得直接复制进新仓库。
3. 原仓库 `.gitignore` 把 `tests/`、`utils/tools/`、`.github/` 和部分 `resources/` 整体忽略，但其中有一些历史上已被 Git 跟踪的文件。必须以 `git ls-files` 判断基线，不能仅凭 `.gitignore`。
4. 工作区中未跟踪的测试和工具可用于发现边界，但不自动构成交付契约。要采用其中的行为，先将其净化为无密钥、无个人绝对路径的 fixture，并记录决策。
5. 所有凭据、Bot Token、API Key、许可证、代理、证书私钥、Telegram session 均不得写入文档、fixture、日志或提交。

## 1. 目标和完成定义

目标是在 `E:\Project\koipy-rust` 用 Rust 重写 Koipy，保持用户可见行为、外部协议、配置和数据兼容，并最终让发布物不需要 Python 解释器或 Python 包。

“完全重写”具体指：

- 生产进程、核心库、测试工具和 Git 跟踪的 Python 运维工具均由 Rust 实现；工具可作为 workspace binary 或 `xtask` 子命令。
- `resources/scripts/**/*.js` 是发送给 miaospeed 或外部 JS runtime 的业务资源，不属于 Python 实现，必须原样保留。不要为了“纯 Rust”改写这些脚本。
- `ffmpeg`、Bun/Node、miaospeed、Sub-Store、subconverter 仍可作为明确声明的外部进程/服务依赖；Rust 进程本身不得在运行时导入或启动 Python。
- 目标目录尽量保持原项目的认知结构，但 Rust 模块必须遵守 crate 边界，禁止逐文件机械翻译和循环依赖复刻。
- 默认配置路径、资源路径、命令名、callback data、HTTP API、miaospeed JSON/WebSocket 协议、图片/JSON 输出语义和许可证读取能力保持兼容。

只有同时满足以下条件才可宣称迁移完成：

1. 本文所有功能矩阵项均有 owner、测试和证据，状态为 `DONE` 或经项目负责人书面批准的 `N/A`。
2. 所有 `P0` 兼容门均通过；不存在 `TODO`、`unimplemented!()`、空 handler、静默降级或 Python fallback。
3. Rust 单元、集成、契约、快照、真实后端 smoke、Telegram staging E2E、Windows/Linux 构建全部通过。
4. 同一脱敏输入在 Python 基线与 Rust 实现上的规范化结果一致；允许差异必须写入 `docs/compat/approved-differences.md`。
5. 新二进制可读取现有 `config.yaml` 和旧许可证，可连接已部署的 miaospeed，并可在不修改独立前端的情况下服务 Web 配置 API。
6. 经过至少 7 天 staging soak；无任务丢失、死锁、无限重连、内存持续增长或 Telegram flood 异常回归。
7. 发布包和容器经过 `cargo auditable`/SBOM、许可证、漏洞和 secret scan；运行时镜像不含 Python。

## 2. 不可妥协的兼容契约（P0）

### 2.1 配置和文件系统

- 启动查找顺序保持：`config.yaml` -> `config.yaml.backup` -> `config.yml` -> 同时存在的 `KOIPY_LICENSE` + `KOIPY_BOT_TOKEN`。
- 继续支持 `KOIPY_BOT_PROXY`、`SSL_CERT_FILE`，并盘点所有 CI/工具环境变量后冻结清单。
- YAML 键名保持，包括连字符转下划线规则（例如 `bot-token` <-> `bot_token`）和 camelCase 字段。
- 保持默认值、数字兼容规则、`None/null` 处理、未知顶层字段保留、保存时去空值以及保存前 `.backup` 行为。
- `RuntimeCFG` 的“全局默认 + rule/命令局部非空覆盖”语义必须逐字段相同。
- 配置更新必须采用同目录临时文件、flush/fsync、原子 rename；失败不得截断原配置。原版行为可兼容，但 Rust 版可在不改变 API 的前提下提高崩溃安全性。
- 资源相对路径按**可执行文件/显式工作目录策略**统一处理，不能隐式依赖调用者当前目录。为兼容旧部署，默认从启动工作目录寻找 `config.yaml` 和 `resources/`，同时允许 CLI 覆盖。
- `logs/`、`results/` 首次启动创建；结果保存开关、文件名可用字符、清理策略保持一致。
- Web API 和导出配置必须遮蔽：license、Bot Token/API hash、age secret key、slave token/buildtoken、callback URL 中凭据、代理认证和证书私钥路径等敏感数据。建立集中 `Secret<T>`/redaction 机制。

### 2.2 Telegram 行为

- 保持命令、别名、大小写规则、handler 优先级/传播停止、私聊/群组限制、管理员/用户/游客权限、license gate、anti-group、strict/bypass 模式、invite 群组覆写。
- 内建任务命令：`test`、`analyze`/`topo`、`speed`、`invite`、`uspeed`；保留配置自定义命令和别名组启停逻辑。
- 其他命令/别名：`help`、`version`、`id`、`killme|kill`、`restart|reboot`、`system`、`nightshift`、`setantigroup|leave`、`re`、`reload`、`grant|ungrant`、`log|logs`、`license`、`panel`、`start`、`checkslave|checkslaves`、`subinfo|traffic|流量查询`、`rule|new`、`get|set|del`、`remove`、`lang`、`about`、`demo`。
- 保持动态 Bot command pin/reset、自定义命令的 `enable/pin/rule/text/attachToInvite` 行为。
- 保持消息回复、编辑、删除、图片/文档、保护内容、按钮、callback answer、实时进度、停止与重复任务的用户可见状态机。
- 保持 callback data 64-byte 限制、现有 `/api/...` 常量、`koipy:` URI 形式和 legacy 拼接解析。
- 保持 flood/队列策略：消息编辑去重、同消息最短编辑间隔 2 秒、群每分钟 20 次、批量图片每周期最多 3 张、队列容量/丢弃日志和优先级 FIFO。
- Telegram 库选型必须先做能力探针。原版 Kurigram/Pyrogram 是 MTProto client；`teloxide` 的 Bot API 语义并不天然等价。候选为 `grammers`、TDLib binding 或 Bot API adapter。必须验证：Bot 登录、更新过滤、skip old updates、按钮、文件下载/上传、protected content、chat action、FloodWait、parse mode、自定义 emoji、session 重连、原始 Ping/DC 信息。
- 不承诺 Python SQLite `my_bot.session` 可直接由 Rust 使用。优先做一次重新登录/新 session 的运维迁移；若要求无感迁移，必须单独实现并审计转换器，不得让两个进程同时写同一 session。

### 2.3 miaospeed 和任务协议

- WebSocket endpoint、普通 WS/TLS/mWSS 路径、代理、SNI、CA、`skipCertVerify`、客户端证书/私钥（mTLS）行为保持一致。
- 固定 CA bundle 默认使用 `resources/certs/tls-ca-bundle.pem`；`SSL_CERT_FILE` 覆盖语义保持。
- `SlaveRequest`/`SlaveResponse` 及嵌套结构的字段名、大小写、enum 表示、缺省/省略策略和紧凑 JSON 必须字节级或规范化等价。
- 保持 `RandomSequence`、`Challenge`、`hash_ms(buildtoken, token, request)` 的签名流程；建立捕获帧 golden，不可凭类型定义猜协议。
- 保持文本帧进度/结果、binary 帧处理、close code、超时、重试、取消、实时进度、错误消息和资源关闭行为。
- 保持矩阵类型和项目：下载/上传平均、最大、每秒，HTTP/TCP RTT/最大/标准差/总延迟，HTTP code、丢包、UDP 类型、入口/出口 GEOIP、脚本、劫持检测。
- 保持 runtime 合并到后端 option 的优先级、`DYNAMIC:ALL`、DNS server、mihomo DNS token 注入、API version patch 和版本比较逻辑。
- 保持单后端和多后端调度：`pipeline`/`sequential`、speed gate、每后端进度、结果合并、节点对齐、后端标签、geo clustering 和失败后端语义。
- 继续兼容 `miaospeed://` scheme 的生成/解析以及版本 4.7.2 所需 mTLS 能力。

### 2.4 Web 配置 API

保持以下路由、方法和 payload envelope：

| 方法 | 路由 | 关键行为 |
| --- | --- | --- |
| GET | `/api/health` | `{"ok":true,"data":{"status":"ok"}}` 形态 |
| GET | `/api/config` | 返回脱敏后的运行配置 |
| PUT | `/api/config` | 整体校验并更新内存工作副本 |
| POST | `/api/config/validate` | 只校验，不产生副作用 |
| PATCH | `/api/config/path` | `get/set/del`，路径语法兼容 |
| GET | `/api/config/paths` | 路径枚举、`root`/`maxDepth` 参数兼容 |
| POST | `/api/config/apply` | `memory_only/save/save_reload/discard_reload` |
| GET | `/api/config/schema` | 动态 schema 形态兼容 |
| GET | `/api/config/export` | `application/x-yaml`、下载文件名 `config.yaml` |

还必须保持：

- 除 health/OPTIONS 外要求 `X-Access-Password`；常量时间比较。
- 单客户端 60 秒窗口内最多 8 次认证失败，锁定 300 秒；429 带 retry 信息/头。
- 明确 allowlist CORS，不允许 `*`；credentials、methods、headers 与原版一致。
- OPTIONS 204；JSON 成功/失败 envelope、HTTP status 和错误文本兼容。
- 安全头：`nosniff`、`no-referrer`、Permissions-Policy、CSP，以及原版设置的其他 header。
- TLS 文件解析、证书+独立 key 或证书内 key、bind address（含 IPv6）语义一致。
- 所有配置事务使用单写锁；并发 GET/PATCH/APPLY 需通过 race/linearizability 测试。

### 2.5 订阅获取、解析和转换

- HTTP/HTTPS 拉取、HTTP/SOCKS5 代理、UA、TLS、重定向、超时、最大 50 MiB、订阅信息 header、标题/站点解析、缓存 TTL 和黑名单保持。
- age X25519 ASCII armor：配置公钥 header、官方向量解密、错误分类、非 age passthrough；binary age 当前明确拒绝。
- 支持 Clash YAML/JSON、base64 订阅、纯 URI 和平台行格式。
- URI 至少覆盖 `ss`、`ssr`、`vmess`、`vless`、`trojan`、`hysteria`、`hysteria2/hy2`、`tuic`、`anytls`、`socks/socks5(+tls)`、`http/https`、`wireguard`，以及传输/TLS/Reality/plugin/platform options。
- 解析器的 strict/lenient、无效节点跳过/报错、名字生成、IPv6 host:port、百分号编码、base64 padding、布尔/数字规范化保持。
- producer 支持 `ClashMeta` 和 JSON；输出字段、顺序和 metadata 保持。
- 转换模式 `builtin`、`subconverter`、`substore`；模板变量大小写别名、URL 编码、默认 host/port/scheme/target 和非 HTTP URI 行为保持。
- Sub-Store/Bun 安装和启动工具要迁移为 `xtask substore ...`；它们仍是可选外部依赖。

### 2.6 输出、绘图、视频和本地化

- 输出至少支持当前实际路径：`image`、`json`、`video`；`checkslaves` 的 `text/image/json`。未被生产代码实现的 CSV/HTML 常量不能误报为已支持。
- 保持普通测速、拓扑入站/出站、Pro 多后端、网络健康检查、实时动画/视频的内容与布局语义。
- 保持排序、过滤、颜色区间/渐变、背景/网格/字体、水印、UID trace、invert、压缩、像素阈值、协议 logo、IPv4/IPv6/no 图标、emoji、unsafe backend 提示、流量/耗时/版本/线程 footer。
- 初期允许像素存在抗锯齿/字体栅格差异，但尺寸、文字、表格行列、色块、logo/emoji、水印、排序必须一致；以 perceptual hash、SSIM/像素阈值和 OCR/结构快照共同验收。最终阈值由负责人从 golden diff 批准。
- 字体继续使用 `resources/alibaba-Regular.otf`；确认字体许可证允许随包分发。
- Twemoji 运行时下载和本地查找保持；下载必须校验来源/版本，可选固定 commit 与 checksum。
- 视频继续可调用系统 `ffmpeg`，但必须有显式探测、超时、stderr 日志、失败回退图片和临时帧清理。
- 本地化保留 `zh-CN`、`en-us` YAML，语言代码 `-`/`_` 兼容，`%1` 占位符、`%%`、颜色标签、语义按钮色、嵌套 scope、`TG_E` custom emoji 和无效标记原样保留。

### 2.7 安全与许可证兼容

- 旧许可证的 RSA-OAEP-SHA256 解密、URL-safe base64、签名 `hash_ms`、旧 `ag: bool` 到整数语义、bot id 绑定、过期、standard/sponsor 判断必须保持。
- 许可证生成私钥/嵌入密钥材料属于高风险设计。迁移只要求读取现有许可证；生成工具必须先由负责人确认是否仍应存在，并进行独立安全审计。
- age 建议使用成熟 Rust crate（如 `age`）而非手写协议，但需用原官方向量和错误用例证明行为一致。
- 所有 URL、日志、异常、callback payload、配置 API 都必须走统一脱敏；禁止 Debug 自动打印 secret wrapper。
- 限制下载体积、解压路径 traversal、图片尺寸/解压炸弹、JSON/YAML 深度、WebSocket 帧大小、callback body 大小和并发任务数。
- TLS 的“不验证证书”只在配置显式允许时启用，并在结果中保留 unsafe 提示；不要全局关闭验证。

## 3. 推荐 Rust workspace 结构

保持顶层 `bot/`、`utils/`、`resources/`、`tests/` 的认知对应，同时用 workspace 防止耦合。建议结构：

```text
koipy-rust/
|-- Cargo.toml
|-- Cargo.lock
|-- rust-toolchain.toml
|-- rustfmt.toml
|-- clippy.toml
|-- deny.toml
|-- README.md
|-- CHANGELOG.md
|-- LICENSE
|-- Dockerfile
|-- MIGRATION_PLAN.md
|-- bot/
|   |-- Cargo.toml                 # crate: koipy-bot，Telegram adapter/handlers
|   `-- src/
|       |-- lib.rs
|       |-- api.rs
|       |-- callbacks.rs
|       |-- check.rs
|       |-- cron/
|       |-- impls/                 # Rust 关键字限制，不使用目录名 impl
|       |   |-- command/
|       |   |-- query/
|       |   `-- schemes/
|       |-- init/
|       |-- filters/
|       |-- queue/
|       |-- telegram/
|       `-- webapi/
|-- utils/
|   |-- Cargo.toml                 # crate: koipy-core，纯领域/协议/绘图
|   `-- src/
|       |-- lib.rs
|       |-- blacklist.rs
|       |-- cache.rs
|       |-- cleaner.rs
|       |-- collector.rs
|       |-- config/
|       |-- crypto/
|       |-- export/
|       |-- localization/
|       |-- logo/
|       |-- miaospeed/
|       |-- parser/
|       |-- subconvet/
|       |-- transport/
|       `-- types/
|-- app/
|   |-- Cargo.toml                 # crate: koipy，可执行入口/依赖注入/生命周期
|   `-- src/main.rs
|-- xtask/
|   |-- Cargo.toml                 # 构建、版本、发布、登录/部署等工具
|   `-- src/
|-- resources/                     # 原跟踪资源按路径复制并校验 hash/license
|-- tests/
|   |-- fixtures/
|   |-- contracts/
|   |-- golden/
|   |-- integration/
|   `-- e2e/
|-- docs/
|   |-- adr/
|   |-- compat/
|   |-- protocol/
|   `-- runbooks/
`-- .github/workflows/
```

依赖方向必须固定为：`app -> koipy-bot -> koipy-core`，`app -> koipy-core`；`koipy-core` 不能依赖 Telegram crate。Web API 若需要独立测试，可拆为 `koipy-webapi`，但不要在没有循环依赖/编译时间证据前继续细拆。

### 3.1 初始 crate 候选（必须锁版本并做 ADR）

| 能力 | 候选 | 注意事项 |
| --- | --- | --- |
| async/runtime | `tokio`, `tokio-util` | 使用 `CancellationToken`、`JoinSet`，禁止遗失后台 task |
| errors/logging | `thiserror`, `anyhow`（仅 app 边界）, `tracing` | domain error 必须可分类，日志统一脱敏 |
| config/data | `serde`, `serde_yaml`, `serde_json`, `serde_with` | YAML round-trip/未知字段保留需自建 raw overlay 测试 |
| HTTP/Web API | `reqwest`, `axum`, `tower`, `tower-http` | SOCKS、TLS identity、CORS、body limit、proxy 均需验证 |
| WebSocket | `tokio-tungstenite` 或 reqwest compatible stack | TLS/mTLS、proxy、frame/close 语义做探针 |
| TLS | `rustls`, `rustls-pemfile` | 若选 native-tls 需解释跨平台差异；支持 client cert |
| Telegram | `grammers` / TDLib / Bot API adapter | 必须先做 POC；不要未经验证直接锁 `teloxide` |
| crypto | `age`, `rsa`, `sha2`, `hmac`, `base64`, `subtle`, `secrecy` | 旧 license golden、constant-time compare、zeroize |
| regex/url | `regex`, `url`, `percent-encoding` | Rust regex 不支持 lookaround/backref；逐条迁移 RE2 pattern |
| image/text | `image`, `imageproc`, `ab_glyph`/`rusttype`, `resvg` | 字体 shaping/emoji/alpha/抗锯齿必须 POC；可能需 `cosmic-text` |
| cache/concurrency | `moka` 或受控 `lru`, `dashmap`, Tokio channels | TTL、容量、last-updated 和排序语义必须明确 |
| CLI/system | `clap`, `sysinfo`, `directories` | 保持 Windows/Linux/macOS info 行为 |
| test | `insta`, `proptest`, `wiremock`, `testcontainers`, `image-compare` | fixture 全部脱敏、确定性、可离线 |

禁止仅凭上表添加依赖。每个关键依赖必须检查维护状态、MSRV、license、Windows/Linux 支持和跨编译能力，并写入 `docs/adr/`。

## 4. Python -> Rust 模块映射

| Python 区域 | Rust 区域 | 职责/验收重点 |
| --- | --- | --- |
| `main.py`, `bot/init/*` | `app/src/main.rs`, lifecycle | 启动顺序、signal、优雅取消、退出码、目录/日志/API 初始化 |
| `bot/config.py`, `utils/types/config.py`, `utils/types/manager.py` | `utils/src/config/*` | 完整 schema、defaults、raw overlay、safe copy、原子保存/回滚 |
| `bot/init/loader.py`, `bot/myfilters/*` | `bot/src/telegram/router.rs`, `filters.rs` | 命令/回调注册表、group priority、权限/flood/license filters |
| `bot/impl/command/*` | `bot/src/impls/command/*` | 每个命令一个行为测试；共用 service，不直接抓全局状态 |
| `bot/impl/query/*`, `button.py`, `bot/api.py` | `bot/src/impls/query/*`, `api.rs` | 选择器状态机、分页、callback URI/64-byte、legacy 兼容 |
| `bot/impl/task.py` | `bot/src/task/*` | 命令/rule/invite -> TaskSpec，锁、缓存、订阅/后端/脚本选择 |
| `bot/backend.py` | `utils/src/miaospeed/client.rs`, `scheduler.rs`, `merge.rs`; bot presenter | WS 协议、并发、取消、合并；Telegram 展示与协议层解耦 |
| `utils/types/miaospeed.py`, `transport.py` | `utils/src/miaospeed/types.rs`, `transport/*` | serde 精确字段、TLS/mTLS endpoint、捕获帧 replay |
| `bot/queue/*`, `bot/cron/*` | `bot/src/queue/*`, background workers | bounded channel、去重、速率限制、优先级、公平性、shutdown drain |
| `bot/callbacks.py` | `utils/src/callbacks.rs` + bot response adapter | onMessage/onPreSend/onResult payload、HTTP content type/状态处理 |
| `bot/webapi/config_api.py` | `bot/src/webapi/*` | 9 个 endpoint、auth lockout、CORS、TLS、配置事务 |
| `utils/collector.py`, `blacklist.py`, `cache.py` | `utils/src/collector/*`, `cache.rs` | 订阅/header/age/limit/cache、黑名单并发拉取、网络 metrics |
| `utils/cleaner.py`, `parser.py` | `utils/src/cleaner/*`, `parser/*` | Clash/result 清洗、命令 option、YAML path CRUD/validation |
| `utils/subconvet/*` | `utils/src/subconvet/*` | 全协议 parser/producer、strict、base64、builtin/external modes |
| `utils/export.py`, `utils/logo/*`, `myemoji.py` | `utils/src/export/*`, `logo/*`, `emoji/*` | golden image、字体/logo/emoji、水印、Pro/topo/video |
| `utils/localization/*`, `types/translation.py` | `utils/src/localization/*` | YAML resource、placeholder/markup AST、button style/custom emoji |
| `utils/safe.py`, `types/license.py` | `utils/src/crypto/*`, `license.rs` | age、旧 license、redaction、错误分类、known-answer tests |
| `utils/mihomo_dns.py`, `resolve.py` | `utils/src/mihomo_dns.rs`, `resolve.rs` | token 编码、DNS 注入次序、geo script resolution |
| `patch.py`, `utils/tools/*`, `.github/*` | `build.rs`/env metadata, `xtask`, Rust CI | 版本单一来源、登录/安装/发布/资源更新工具，不依赖 Python |

## 5. 领域架构约束

### 5.1 状态和依赖注入

建立显式 `AppState`，至少包含：

- `ArcSwap<ConfigSnapshot>` 或等价原子配置快照；写入走 `ConfigService` 事务。
- Telegram trait (`TelegramClient`)；生产 adapter 与 fake adapter 共用契约测试。
- `SubscriptionService`、`MiaoSpeedClientFactory`、`Renderer`、`CallbackClient` traits。
- 有界任务 registry、invite/cache、blacklist、health cache、rate limiter。
- `CancellationToken` 根令牌和受监督的 `JoinSet`。
- `Clock`、`IdGenerator`、`FileStore` 抽象仅用于可确定测试，不要过度泛化业务对象。

不得使用可变 `static`、散落的 `Arc<Mutex<HashMap<...>>>` 或隐式模块初始化。锁不得跨 `.await`；锁顺序写入文档并用 Loom/压力测试覆盖关键状态。

### 5.2 任务状态机

统一任务阶段：

```text
Received -> Authorized -> ResolvedRule -> CollectedSubscription
-> SelectedBackends/Scripts/Sort -> Prepared -> Queued -> Running
-> Rendering/Serializing -> Delivering -> Completed
                               \-> Failed
任何可取消阶段 -----------------> Cancelling -> Cancelled
```

每个 transition 必须幂等或有唯一 ownership；取消要向订阅 HTTP、WebSocket、renderer、ffmpeg 和 Telegram progress worker 传播。任务结束必须清理临时文件、缓存关联、callback 状态和后台 task。

### 5.3 兼容优先于“顺手修复”

发现原版缺陷时：

1. 写最小复现和 Python 基线结果。
2. 在 `docs/compat/known-issues.md` 登记。
3. 默认先复刻用户可见行为；安全漏洞、数据损坏、明显不确定排序等可提出修复。
4. 任何有意差异必须经负责人批准，记录旧/新行为、迁移影响、回滚方法和测试。

## 6. 分阶段执行计划

每个阶段完成时，agent 必须更新第 10 节追踪表、运行阶段 gate、附命令与结果。不要在一个大 PR 中同时实现多个高风险垂直域。

### Phase 0：冻结基线与建立契约（P0，先做）

交付：

- 保存基线 commit、tracked manifest、资源 SHA-256、依赖/许可证清单。
- 从 Python 提取 config defaults/schema、命令/handler/callback 常量、miaospeed JSON/frame、Web API 响应、订阅输入输出、localization AST、绘图结构。
- 建立 `tests/fixtures`，全部脱敏；禁止真实 token/session/绝对个人路径。
- 为原版现有红灯作决策，不得把红灯当 Rust 回归。
- 建立 Python oracle runner：stdin/fixture -> stdout canonical JSON/file，不访问生产 Telegram。

Gate：fixture 可在干净 clone 离线重放；manifest 中每项有来源文件/行和 hash。

### Phase 1：workspace、质量门与资源（P0）

交付：

- 初始化 workspace、工具链、fmt/clippy/deny/audit/nextest、Windows/Linux CI、Docker 多阶段构建。
- 复制 Git 跟踪资源，保留目录/大小写；更新第三方许可证与 SBOM。
- 建立统一版本来源（建议 workspace package version + build metadata），替代 `patch.py` 和三个冲突版本。
- CLI：`--config`、`--resources-dir`、`--data-dir`、`--check-config`、`--version`；默认保持旧路径。

Gate：空壳二进制在 Windows/Linux 启停、signal 退出，无 Python；`cargo fmt --check`、`clippy -D warnings`、测试和 license gate 全绿。

### Phase 2：配置、类型、本地化、crypto（P0）

交付：

- 完整 `KoiConfig` 类型树、默认值、overlay、unknown field、safe copy、save/reload/backup。
- YAML path parser 与 `get/set/del/list/schema` 纯逻辑。
- localization parser/renderer。
- age 和旧许可证读取兼容；集中 redaction。

Gate：对至少 20 组配置 fixture 做 Python/Rust canonical diff；官方 age 向量与 malformed corpus 通过；旧 license golden 通过；property/fuzz 不 panic。

### Phase 3：订阅和转换（P0）

交付：

- collector、proxy、TLS、cache、age header/decrypt、subinfo、blacklist。
- Clash cleaner、命令 options、YAML/JSON/base64/URI/platform parsers。
- ClashMeta/JSON producer，builtin/subconverter/substore URL 构造。
- mihomo DNS token/inject。

Gate：每种协议正反样本、Unicode/IPv6/percent/base64/property fuzz；Python/Rust 节点 canonical JSON diff 全绿；HTTP mock 验证 header/proxy/limit/timeout。

### Phase 4：miaospeed 协议与调度（P0）

交付：

- 精确 serde types、签名、WS/TLS/mWSS/mTLS transport。
- 单后端执行、进度、取消、重试、health metrics。
- 多后端 pipeline/sequential、speed gate、结果合并/聚类。
- fake miaospeed server 和捕获帧 replay；真实 staging backend smoke。

Gate：golden request/response、close/error/timeout/cancel、证书矩阵、单/多后端差分通过；无 task/socket 泄漏。

### Phase 5：绘图与输出（P0）

交付：

- ResultCleaner、颜色/单位/排序/过滤。
- KoiDraw、Topo inbound/outbound、Pro、多后端、NetworkMetrics。
- logo、Twemoji、自定义字体、水印、invert/compress/save/threshold。
- JSON 输出和 ffmpeg video/fallback。

Gate：固定字体/资源/时间/id 的 golden；结构断言 100%，批准的图像 diff 阈值内；极长节点名、emoji、RTL/中文、超大节点数不溢出/不 OOM。

### Phase 6：Telegram adapter、命令与交互（P0）

交付：

- 先完成 Telegram POC ADR，再实现 adapter。
- filters/router、所有命令、callback URI/buttons/selectors/pagination。
- invite/rules/config CRUD/lang/license/panel/system/log/reload/power。
- queue workers、rate limit、实时/停止/重复、文件下载、结果发送。
- callback hooks `onMessage/onPreSend/onResult`。

Gate：fake Telegram event transcript diff；每条命令权限矩阵；callback 全表；staging bot 完整 E2E（私聊、群组、FloodWait、重连、图片/文档/protect content）。

### Phase 7：Web API、运维工具与打包（P0/P1）

交付：

- 9 路由、auth lockout、CORS、安全头、TLS、config transaction。
- `xtask` 移植所有 Git 跟踪工具：版本、Telegram 登录/session 初始化、miaospeed installer、Sub-Store deploy、release、Claude region update；仅构建遗留工具可按 ADR 合并/淘汰。
- Docker/zip 发布、amd64/arm64、资源定位、ffmpeg/Bun 可选依赖说明。
- upgrade/rollback runbook；日志 rotation、health/readiness、metrics 可观测性。

Gate：独立前端对 Rust API 的 contract/E2E 不需改动；容器非 root、最小运行镜像、无 Python；安装/升级/回滚演练通过。

### Phase 8：双跑、灰度、切换（P0）

由于同一个 Bot Token 不应由两个 consumer 同时抢 updates，采用以下策略：

1. 离线 shadow：生产输入脱敏录制后重放到 Rust，不发送 Telegram/外部 callback。
2. staging Bot + staging miaospeed：全流程 E2E。
3. 维护窗口停止 Python，备份 config/session/results，启动 Rust；失败立即停 Rust 并恢复 Python。
4. 小范围允许用户/群组灰度，观察 24h；扩大后至少 7 天 soak。
5. 切换期配置只允许一个实现写入；禁止双写 `config.yaml` 和 session。

Gate：第 11 节发布清单全部签字；回滚时间目标（建议 <= 5 分钟）实测达成。

## 7. 测试与验收策略

### 7.1 当前 Python 测试事实（2026-07-21 实跑）

- Git 跟踪测试命令：
  `uv run --with pytest --no-sync python -m pytest -q tests/test_age_crypto.py tests/test_config.py tests/test_draw.py`
- 结果：`7 passed, 1 failed`。失败是 `tests/test_draw.py` 未导入 `KoiConfig` 导致 `NameError`。
- 选取本机未跟踪但可独立的补充测试运行：`60 passed, 4 failed`。
- 补充红灯：多后端 topology inbound backend 顺序 1 项；启动测试引用当前不存在的 `get_koipy_ssl_context`/`bot.impl.command.registry` 3 项。
- `test_draw_pro.py` 在 import/collection 时执行并依赖 `C:\Users\magic\Desktop\...json`，不可作为可移植 gate。
- 因此不能用“原 pytest 全绿”定义完成。Phase 0 必须先建立可移植 oracle 和 approved baseline。

### 7.2 测试金字塔

| 层 | 内容 | 要求 |
| --- | --- | --- |
| unit | config merge、URI、callback、sort、color、crypto、localization | table + property tests；无网络/时间不确定性 |
| serialization contract | miaospeed/callback/Web API/config JSON/YAML | golden + canonical diff；字段缺省/顺序明确 |
| component | collector、renderer、queue、API | fake clock/filesystem/http/telegram/backend |
| integration | TLS/mTLS WS、SOCKS/HTTP proxy、ffmpeg、resource paths | Windows/Linux；错误矩阵与 timeout/cancel |
| differential | Python oracle vs Rust | 同 fixture，规范化动态字段后 diff |
| E2E | staging Telegram + miaospeed + Web frontend | 用户 transcript、产物、日志、资源清理 |
| soak/perf | 300 节点、多后端、并发用户、实时更新 | 内存/CPU/FD/task/flood 预算；7 天 soak |
| fuzz/security | parsers、YAML path、age、WS/HTTP payload、image metadata | 无 panic/OOM/traversal/secret leak |

### 7.3 规范化规则

只允许规范化真正非确定字段：时间戳、随机序列、临时路径、Telegram message id、任务 id、构建 commit。节点顺序、JSON key 省略、错误类型、文字、按钮、颜色、图片尺寸不能被粗暴忽略。每条 normalizer 需说明原因并有反例测试，防止把回归洗掉。

### 7.4 性能预算（先测 Python，再冻结）

Phase 0 用相同机器测量并记录：

- 冷启动到 bot ready、RSS、空闲 CPU。
- 10/100/300 节点订阅解析与单后端任务准备。
- 单/多后端 300 节点结果合并和绘图耗时/峰值内存。
- Web API p50/p95、消息队列 backlog、取消延迟。

Rust 版不得在关键路径比 Python p95 慢 10% 以上，峰值 RSS 不得更高；若未达到，必须有 profile 和批准，而不是以“Rust 应该更快”代替测量。

## 8. 功能迁移矩阵

状态仅允许：`TODO`、`DOING`、`BLOCKED`、`DONE`、`N/A(approved)`。

> **历史迁移矩阵**：下表的 `DONE` 限于当时的契约与证据，不代表与 Python `dev` 完全一致。
> 当前差异和质量门以 [§8.1](#81-python-dev-增量核对) 为准。`SEC-02` 仍为 `BLOCKED`。
> **差分样本**：`tests/oracle/regen_2_1_1.py` 于 2026-11-12 从 `dbb7160` 离线导出源码并重跑 oracle。
> **API v4 例外**：`miaospeed_frames_baseline.json` 与 `miaospeed_extra_baseline.json`
> 由 `tests/oracle/regen_api_v4.py` 单独重锚到原版 `1c75462`（2026-11-15），因为该提交
> 改变了请求帧的字段集合；其余基线仍锚在 `dbb7160`。
> **注释保留例外**：`subconvet_parsers_baseline.json` 与
> `tests/fixtures/subscription_docs.json` 由 `regen_2_1_1.py --commit 61caf27
> --only subconvet_parsers` 单独重锚到原版 `61caf27`（2026-11-15），因为该提交
> 改变了订阅转换输出（前置 `#!` 注释）。
> `BASE-01` 已于 2026-10-31 收口：`xtask/src/manifest.rs`（gen/verify，离线可重放，带单测）
> + 仓库根 `manifest.sha256`。工作区代码变动后需 `cargo run -p xtask -- manifest gen`。
> `HANDOFF.md`、`docs/`、`tests/` 和 `utils/tests/miaospeed_extra_differential.rs` 由本地维护，
> 不随 Git 检出。补充证据可查本地交接记录，关键结论应同步到本文件。

| ID | 功能 | 优先级 | Python 来源 | 最低证据 | 状态 |
| --- | --- | --- | --- | --- | --- |
| CFG-01 | 完整 KoiConfig/default/raw/save/reload | P0 | `utils/types/config.py`, `manager.py` | config differential suite | DONE |
| CFG-02 | YAML path CRUD/schema/Web apply | P0 | `utils/parser.py`, `webapi/config_api.py` | API + property tests | DONE |
| SEC-01 | age X25519 subscription | P0 | `utils/safe.py`, `collector.py` | official vector + fuzz | DONE |
| SEC-02 | legacy license read/validate | P0 | `types/license.py` | sanitized known-answer | BLOCKED |
| SUB-01 | fetch/cache/proxy/subinfo/blacklist | P0 | `collector.py`, `cache.py` | mock HTTP contracts | DONE |
| SUB-02 | all subscription parsers | P0 | `subconvet/parsers.py` | per-protocol corpus/diff | DONE |
| SUB-03 | builtin/external conversion | P0 | `subconvet/*`, `cleaner.py` | output/URL golden | DONE |
| MS-01 | miaospeed types/signature/frames | P0 | `types/miaospeed.py`, `backend.py` | capture replay | DONE |
| MS-02 | WS/TLS/mWSS/mTLS/proxy | P0 | `transport.py` | certificate matrix | DONE |
| MS-03 | single backend/progress/cancel | P0 | `backend.py` | fake + real backend | DONE |
| MS-04 | multi backend/scheduling/merge | P0 | `backend.py`, `cleaner.py` | deterministic diff | DONE |
| DRAW-01 | speed/script image | P0 | `export.py::KoiDraw*` | golden image/structure | DONE |
| DRAW-02 | topo and multi-backend Pro | P0 | `Topo*` | golden + row alignment | DONE |
| DRAW-03 | health image/text/json | P0 | `checkslaves.py` | output fixtures | DONE |
| DRAW-04 | emoji/logo/watermark/video | P0 | `myemoji.py`, `logo/*`, `KoiAnimeDraw` | visual/video smoke | DONE |
| TG-01 | Telegram adapter/session/update | P0 | `init/*` | POC ADR + staging | DONE |
| TG-02 | filters/permissions/flood | P0 | `myfilters/*` | permission matrix | DONE |
| TG-03 | all commands/custom commands | P0 | `impl/command/*` | transcript table | DONE |
| TG-04 | selectors/buttons/callback legacy | P0 | `impl/query/*`, `api.py` | callback exhaustive test | DONE |
| TG-05 | queues/realtime/send/delete/edit | P0 | `queue/*`, `cron/*` | fake clock/load | DONE |
| CB-01 | onMessage/onPreSend/onResult | P0 | `callbacks.py` | HTTP contract | DONE |
| WEB-01 | 9 API routes/envelopes | P0 | `webapi/config_api.py` | frontend contract | DONE |
| WEB-02 | auth/CORS/TLS/security headers | P0 | same | security matrix | DONE |
| I18N-01 | translation parser/resources | P0 | `localization/*` | AST/text golden | DONE |
| OPS-01 | logs/system/version/shutdown | P1 | `init/*`, `info.py` | cross-platform tests | DONE |
| OPS-02 | tools/release/substore/install | P1 | tracked `utils/tools/*` | xtask smoke | DONE |
| PKG-01 | Windows/Linux amd64/arm64/Docker | P0 | `.github/*`, Dockerfile | release artifacts | DONE |
| ARCH-01 | workspace/quality gates/build metadata | P0 | `patch.py`, `.github/*` | fmt+clippy+test 全绿 | DONE |
| BASE-01 | tracked source/resource manifest + SHA-256 | P0 | 全仓库 | manifest 可离线重放 | DONE |
| BASE-02 | Python oracle runner（离线、脱敏） | P0 | 无（新工具） | fixture 可复现 + Rust 差分 | DONE |
| CFG-03 | reload hooks / apply_patch / safe_copy | P0 | `manager.py` | 单元测试 | DONE |
| TG-00 | Telegram 库选型 ADR | P0 | 无 | ADR + 真实登录验证 | DONE |
| V211-01 | miu:// 协议解析 + 白名单 | P0 | `4f65a21`, `parsers.py::_parse_miu_uri` | 36 条 URI 差分 + 协议覆盖断言 | DONE |
| V211-02 | 规则回调分页 + 配置文档上传重载 | P0 | `rule.py`, `reload.py::reload_from_webapi` | 路由单测 + 键盘单测 | DONE |
| V211-03 | 回复授权 / 群组回复 bot | P0 | `loader.py`, `grant.py` | `get_reply()` 回填 + `decide` 单测 | DONE |
| V211-04 | 配置解析定位 + 原子保存 | P0 | `3fc0613`, `manager.py` | `config_parse_error` 3 单测 | DONE |
| V211-05 | 2.1.1 尾批行为（列宽/IPv6 掩码/订阅代理/CA） | P0 | `080f0b3`/`c522e9d`/`0b00bc8`/`57b7638`/`b2c990c` | draw/backend/collector 差分 + 资源 hash | DONE |
| V300-01 | API v4 protocol extras（ninja / pass-info / Extra 载荷） | P0 | `1c75462`, `cleaner.py`/`types/miaospeed.py`/`types/task.py`/`request.py`/`submit.py` | `miaospeed_extra_differential` 5 组差分 + cleaner/request/submit 单测 | DONE |
| V300-02 | 订阅转换保留 `#!` 注释 | P0 | `61caf27`, `subconvet/{converter,parsers,producers}.py` | `subconvet_differential` 6 组差分（含转换输出逐字节） | DONE |

### 8.1 Python dev 增量核对

**2026-12-13，Rust `2d0f208` 对照 Python `abcbfe2`。** 本轮按本地 Git 提交核对 `61caf27..abcbfe2`
的行为变更和 Rust 调用链，未将历史 fixture 重锚到 `dev`，也未对所有旧功能重新双跑。Python 工作区另有
`PingResult`、`ping_result()` 和反向连接等未提交改动，未计入下表。比较后续版本时先固定新的提交。

#### 已有实现与证据

| 范围 | 可确认的行为 | 代码与复测入口 |
| --- | --- | --- |
| 指令别名（`c646f6f`） | 登录时收集主用户名和激活别名。普通命令匹配完整目标，Guest 匹配独立提及，均忽略 ASCII 大小写。 | `bot/src/telegram/mod.rs`；`group_commands_accept_bot_aliases`、`guest_commands_accept_only_complete_mentions_from_the_profile` |
| 停滞判定（`9d78d03`、`b7e6381`） | 默认 180 秒；测速按启用方向取 `max(180, 2 × 时长之和 + 30)`。仅新增已确认节点续期；同名节点需 `Grouping` 唯一匹配请求节点。Rust 在读帧和等待观察者时检查截止时间，Python 使用独立协程。 | `bot/src/miaospeed/client.rs`、`results.rs`；`watchdog_only_renews_when_completion_count_increases` |
| 结果恢复（`a43ef62`） | 仅停滞、非 Geo、节点全部确认且结果列完整时按订阅顺序恢复。取消、普通断线、显式错误不走恢复；Rust 还重排样式列并关闭超时连接。 | `bot/src/miaospeed/results.rs` 的 `recovery_tests`；`client.rs::run_session`。现有单测不等于真实后端丢失终帧的联调。 |
| 编辑终态（`d7f2c7b`） | 普通和选择器任务先 `finish_message`，清理待发进度并等在途编辑结束。终态文本可保留重试期限，慢速模式按聊天隔离。Guest 内联更新由独立 worker 处理。 | `bot/src/queue/message.rs` 的终态与慢速模式测试；`bot/src/miaospeed/job.rs`、`bot/src/telegram/{mod,guest}.rs` |
| 反向缓冲与运行指标（`e4b7e0e`） | 每条反向连接入站队列限制 32 帧、8 MiB，溢出断开。Python 统计文本和二进制内容，Rust 仅保留二进制帧标记。Rust 记录进程用量、活跃任务及队列指标。 | `utils/src/miaospeed/reverse_pool.rs::reverse_connection_stops_when_receive_buffer_fills`、`bot/src/ops.rs`、`bot/src/command/impls/info.rs` |

#### 待对齐与验收

| ID | 优先级 / 状态 | Python 与 Rust 的差异 | 复测要求 |
| --- | --- | --- | --- |
| DEV-RULE | P0 / TODO | `45dd5d6`、`abcbfe2` 统一 `/rule`、`/new` 的空列表提示与关闭按钮，限制成员且必须是菜单发起者，创建或改 URL 一律转私聊，等待后重新检查权限。Rust 已有所有者检查和群内详情隐藏，但 `rule.rs`、`telegram/callback.rs` 仍按原会话提示和接收，未见专用 `/api/rule/close`。 | 复测有无规则、发起者与其他成员、管理员、私聊不可达、并发输入、取消与超时；群内不收集订阅链接。 |
| DEV-INPUT | P0 / TODO | `telegram/mod.rs` 的更新循环逐条等待 `handle_update`。规则回调内的 `listen_for_text` 等待下一条消息，而 `deliver_pending_input` 也依赖同一循环；按代码路径推断存在等到 60 秒超时的风险。`state.rs` 只按聊天登记等待者。 | 用连续两条更新验证等待期间仍能分发消息、接收本人回复、取消后清理；该项尚未实机复现。 |
| DEV-GEO | P0 / TODO | `de49b31` 后 Python `utils/resolve.py` 直接读 UTF-8；Rust `utils/src/resolve.rs` 仍对 `resources/scripts/geo/geoip.js` 做 XOR 处理。两边资源不可直接互换。 | 脚本与读取逻辑一起迁移，比较最终脚本文本和 Geo 请求；覆盖文件缺失及旧资源升级。 |
| DEV-QUEUE | P1 / DOING | Python `bot/queue/message.py` 用单调时钟选取到期项，编辑和删除遇限流均可延后。Rust `bot/src/cron.rs` 仍按消息日期判断延迟，删除失败没有重试；`submit_fallback` 等待限流时才把终态文本入队。 | 用假时钟比较到期边界、重复删除合并、限流后重试及积压时的终态优先级。 |
| DEV-SUB | P1 / DOING | `2a81b7a` 后 Python 缓存有效的解析结果并按任务复制，使用单调时钟，年龄达到 TTL 即失效。Rust `cache.rs`、`miaospeed/job.rs` 缓存原文并重新解析，使用墙钟，等于 TTL 仍命中。文档缓存独立保留 1,800 秒。 | 对照禁用缓存、TTL 临界点、无效订阅和不同过滤器并发；任务间不得共享可变节点。 |
| DEV-DRAW | P1 / TODO | `203fb3d`、`c671d11` 调整表格文字及 emoji 的垂直居中，新增 `image.fontOffsetY`（默认 0，正值向下）。Rust `ImageCfg` 没有该字段。`image.memoryMonitor` 是另一项 Rust 扩展，默认关闭并省略序列化。 | 比较配置读取和导出，补中英混排、emoji 与正负偏移图样；更新配置基线后再验收。 |
| DEV-NAME | P1 / DOING | `c27d582` 的 `safe_filename` 用 `_`、空名 `image`、按字符截断。Rust `utils/src/export/mod.rs` 用 `-`、空名 `unnamed`、按 UTF-8 字节限长，JSON 的站点和任务名分别清洗。 | 比较标点、保留名、长中文及空名，再决定统一或保留平台差异。 |
| DEV-JOIN | P1 / TODO | Python `bot/init/loader.py` 调用 `join_chat_notify`，`d7053ff` 调整欢迎文案。Rust 有 `/leave`、防拉群开关及 `anti_group_should_leave` 单测，未见入群事件调用该判定或发送欢迎消息。 | 覆盖管理员与普通邀请人、开关两种状态以及中英文欢迎文本。 |
| DEV-ASSET | P2 / TODO | Python `01e9358` 更新 `koipy.ico`，Rust 仓库同名文件仍有差异。Python 独立包的 Nuitka 元数据修复不属于 Rust 运行时。 | 确认图标选用和 Windows 产物；不直接移植 Python 打包脚本。 |

#### 验证边界

- `cargo test --workspace --locked --offline --no-fail-fast -j 2 --target-dir target`：本机含本地 fixture，**1,001 通过，0 失败**。未重跑 Python 全套测试。
- `cargo fmt --all -- --check` 通过。`cargo clippy --workspace --all-targets --locked --offline -j 2 -- -D warnings` 在 `bot/src/miaospeed/client.rs:43` 的 `FrameAction` 报 `large_enum_variant`，严格质量门未通过。
- `bot.proxy` 已传给带 HTTP 代理支持的 grammers 分支；后端主动拨号在 `utils/src/miaospeed/transport.rs` 单独读 `KOIPY_HTTP_PROXY`。两者不是同一个配置入口。
- 本轮未联调真实 Telegram、代理、后端反向池与 TLS、ffmpeg。旧版登录及回环证据不能替代当前版本的完整消息往返。许可证仍由 `PermissiveGate` 占位；`TG_E` 解析不代表自定义 emoji 实体已发送。

任何 agent 新发现功能必须先新增矩阵项，再实现；不得只在 PR 描述中口头提及。

## 9. Agent 工作协议

每个 agent/PR 必须遵循：

1. 开始前读取本文、对应 Python 源码、相关 fixture 和 ADR；记录原基线 commit。
2. 只领取一个可独立验收的纵向切片；在矩阵中标 `DOING` 并写 owner/branch/issue（可扩展列）。
3. 先写/移植契约测试，跑 Python oracle 获取期望，再写 Rust；禁止凭 README 猜行为。
4. 不读取或提交真实 `config.yaml`、`.env`、session、`key/`、logs/results、编译产物。测试数据必须脱敏。
5. 对外 JSON/YAML 不使用默认 Rust enum/tag 形式，必须显式 `serde(rename...)` 并做 golden。
6. 不以 `unwrap/expect` 处理外部输入；panic 仅限不可能的内部 invariant，且要测试。
7. 不在 async 路径做阻塞文件/图片/ffmpeg 工作；使用受控 blocking pool，设置并发上限和取消策略。
8. 新依赖需 ADR/理由/license；优先成熟库，不手写 crypto/TLS/协议解析。
9. 运行最小相关测试和全量 gate；在提交中记录命令、结果、未测环境与剩余风险。
10. 更新本文矩阵或拆到机器可读 `compat-matrix.toml`；只有证据链接齐全才能标 `DONE`。

建议 PR 模板：

```text
Scope/Matrix IDs:
Python source and baseline:
Compatibility fixtures added:
Intentional differences (ADR):
Commands run and results:
Security/secret review:
Cross-platform status:
Remaining risks/follow-ups:
```

## 10. 决策点和已知风险

| 风险/决策 | 严重度 | 默认处理 | 关闭条件 |
| --- | --- | --- | --- |
| Rust Telegram 生态与 Kurigram 不等价 | Critical | Phase 1 POC，adapter 隔离 | staging 能力矩阵全通过 |
| Python session 不可直接复用 | High | 运维重新登录，单 writer | migration runbook 实测 |
| 绘图 2,336+ 行且字体/emoji 栅格差异 | High | 结构 + visual diff，先 POC shaping | golden 阈值批准 |
| miaospeed 协议无正式 schema | Critical | 捕获/脱敏帧 + fake server | request/response/错误全 replay |
| 多后端当前有排序红灯 | High | 先登记，负责人选 freeze/fix | ADR + 双侧测试 |
| 原测试覆盖很低且部分不可移植 | High | Phase 0 oracle/fixture 治理 | clean clone gates 稳定 |
| 配置存在三套版本号 | Medium | workspace 单一来源 | CLI/API/artifact 一致 |
| 许可证内嵌密钥设计 | Critical | 只兼容读取，生成另审 | security approval |
| CA bundle/Twemoji/Bun 外部供应链 | High | 固定版本/hash/SBOM | reproducible build |
| Rust `regex` 与 RE2 语法差异 | High | pattern inventory + corpus | 每条 pattern 测试 |
| YAML round-trip 可能丢注释/格式 | Medium | 保证数据/未知字段；是否保注释 ADR | 产品批准 UX |
| Windows/Linux/macOS system command 差异 | Medium | `sysinfo` crate + platform tests | 三平台或批准支持矩阵 |
| 同 token 双跑会抢 updates | Critical | 离线 shadow + staging token | cutover runbook |
| 原版 import-time 全局副作用 | High | Rust 显式 lifecycle，不复刻实现方式 | 行为兼容且 shutdown tests 通过 |

需要负责人尽早确认，但不阻塞 Phase 0/1 的事项：

- 正式支持平台是否包括 macOS；当前生产打包主要是 Linux amd64/arm64，代码含 Windows/macOS system info。
- 是否要求无感转换 `my_bot.session`，还是允许部署时重新登录。
- 旧许可证生成工具是否保留，还是只保留验证。
- 图片是否要求严格像素级一致，还是批准结构 + 感知阈值。
- 对原版已知红灯和明显缺陷采用 bug-compatible 还是修复策略。

## 11. 发布、切换和回滚清单

### 发布前

- [ ] `cargo fmt --check`
- [ ] `cargo clippy --workspace --all-targets --all-features -- -D warnings`
- [ ] `cargo nextest run --workspace --all-features`
- [ ] doctest、contract、golden、fuzz smoke、audit/deny、secret scan、SBOM 全绿
- [ ] Windows/Linux amd64/arm64 artifact 启动与 `--check-config` 通过
- [ ] 使用旧配置副本、旧许可证、staging Bot/miaospeed/Web frontend 完整演练
- [ ] 图片/JSON/video、callback、Web API、mTLS、proxy、age 全通过
- [ ] 资源 hash、第三方许可证、容器非 root、无 Python 检查通过
- [ ] soak/perf 指标达到预算；告警和 dashboard 可用
- [ ] 配置、session、results 备份与恢复验证；回滚 <= 目标时间

### 切换

1. 宣布维护窗口，阻止配置写入和新任务。
2. 等待在途任务完成或明确取消；停止 Python 并确认进程/端口/session lock 已释放。
3. 备份 `config.yaml*`、session、必要 results 和部署 manifest；记录 hash。
4. Rust `--check-config`，再启动；验证 ready、Telegram ping、Web health、后端 health。
5. 执行 canary：help/id/subinfo、小订阅 test、单后端、多后端、图片/JSON、取消、Web config dry-run。
6. 开放灰度用户，监控 error/flood/queue/task/socket/RSS；逐步扩大。

### 回滚触发

- 丢 update/任务、错误结果、配置损坏、license 误拒绝、后端协议不兼容、图片不可读、持续 FloodWait、无法优雅停止、secret 泄漏或安全告警。

### 回滚步骤

1. 立即停止流量/新任务并停 Rust，确保 session/config writer 释放。
2. 恢复切换前配置/必要 session；不得把未知格式 Rust session 覆盖回 Python。
3. 启动原 commit 对应 Python artifact，执行 health/canary。
4. 保存 Rust 脱敏日志、core/metrics、输入 fixture；建立 incident 和 regression test 后再尝试。

## 12. 首批 agent 可直接领取的任务

1. `BASE-01`：生成 tracked source/resource manifest、SHA-256 和 secret-safe fixture 规则。
2. `BASE-02`：实现 Python oracle CLI（config/URI/callback/localization/miaospeed serde），输出 canonical JSON。
3. `ARCH-01`：初始化 workspace、CI、quality/security gates、build metadata。
4. `POC-TG-01`：比较 grammers/TDLib/Bot API，完成能力矩阵与 staging smoke，不写业务 handler。
5. `POC-DRAW-01`：固定字体绘制中文/emoji/logo/水印表格，评估 shaping 和 golden 阈值。
6. `CFG-01`：完整 config schema/default/overlay/safe copy 与 differential tests。
7. `MS-01`：从脱敏捕获帧建立 miaospeed serde/signature golden 和 fake server skeleton。

优先顺序：`BASE-01/02` 与 `ARCH-01` 可并行；两个 POC 随后并行；未完成契约与 POC 前，不要大规模翻译 command/backend/export 文件。

---

本文随迁移持续维护。若实现与本文冲突，先更新 ADR/兼容矩阵并获得批准，再改代码；不能让代码中的偶然行为成为未记录的新规范。
