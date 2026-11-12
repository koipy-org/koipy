# koipy-rust 交接文档

> 面向接手本项目的下一个 AI agent。**先读这份，再读 `MIGRATION_PLAN.md`。**
> 最后更新：2026-11-10（第十一轮实机修复 + 绘图性能优化轮；功能轮次见 §3）

---

## 0. 一句话现状

**迁移矩阵除 SEC-02（许可证，负责人要求暂缓）外全部 DONE（2026-11-03 同步）。**

代码层面（2026-11-03，**本轮未编译**，以下为 2026-10-12 的最后一次实测基线）：

- `cargo clippy --workspace --all-targets -- -D warnings`：**0 告警**。
- `cargo test --workspace -j 2 --no-fail-fast`：829 passed（30 个测试 target 全绿）。
  `utils/tests/perf_bench.rs`（需要 `PERF_CONFIG` 的临时手工基准）**已于 2026-11-03 删除**，
  该红不再是问题。
- `cargo fmt --all -- --check`：CRLF 问题已修复；本轮改动需重跑确认。

功能层面：核心链路（配置、订阅、Telegram 全指令、miaospeed 协议与调度、绘图、Web API、
运维与打包）已全部移植并有 Python oracle 差分。**2026-10-11 ~ 10-12 经负责人实机实测，
修掉了一批「已实现但没接线 / 实现有偏差」的问题**（选择器按钮全失效、进度与编辑队列、
ResultCleaner、pyrogram 兼容的 Markdown 解析等），并做了绘图性能优化与一轮跨语言性能基准。

覆盖 Python 源码约 **34,676 行中的绝大部分**。

---

## 1. 必读文件（按顺序）

| 文件 | 作用 |
| --- | --- |
| `HANDOFF.md`（本文） | 现状、约定、下一步 |
| `MIGRATION_PLAN.md` | **权威迁移规范**：P0 兼容契约、crate 边界、8 个 Phase 的 gate、功能矩阵（第 8 节） |
| `docs/compat/known-issues.md` | 已知缺陷（KI）、非显而易见行为（OB）、待补缺口（GAP）、已批准差异（AD）、实机修复记录（FIX） |
| `docs/adr/0001-telegram-library.md` | Telegram 库选型决策与限制 |
| `docs/perf/README.md` | Python vs Rust 性能基准（测量数据 + 结论） |
| `README.md` | 构建/运行命令、进度、设计改进清单 |

原项目在 `E:\Project\koipy`（Python，当前检出分支 `build`）。**它是行为基线，只读不改。**

> 例外（2026-10-26）：负责人要求修 `KI-002`（topo 地区列在 CN 入口之后错位），
> 原版 `utils/cleaner.py` 已同步改掉那一处重复 append（未提交，工作区改动）。
> 除这一处外，原版仍是只读基线。

---

## 2. 环境与工具链（踩过的坑）

| 项 | 事实 |
| --- | --- |
| Rust | `stable` 通道，实测 1.93.1。**`rust-toolchain.toml` 不要钉具体版本号**。 |
| git | `koipy-rust` **未初始化 git**。`cargo clippy --fix` 要加 `--allow-no-vcs`。 |
| crates.io | REST API 403，**sparse index 通**：`https://index.crates.io/<前2字符>/<次2字符>/<crate>`。 |
| 网络 | **本机直连 Telegram 不通**，必须走 `bot.proxy`（`socks5://127.0.0.1:11112`）。 |
| 依赖缺陷 | `grammers-crypto 0.10` 与 `glass_pumpkin 2.0.0-rc1` 冲突 → `bot/Cargo.toml` 钉 `=2.0.0-rc0`。 |
| **内存** | 本机 16 GB。默认高并行度跑 `cargo test --workspace` 会让 rustc 自己崩（`STATUS_STACK_BUFFER_OVERRUN`），**必须加 `-j 2`**。 |
| **磁盘** | **E 盘容易被 cargo 产物塞满**（曾两次 100%，2026-10-11 又到 95%，2026-10-31 又满过一次）。满了报 `LNK1106/LNK1108` 或 `rustc-LLVM ERROR: IO failure on output stream: no space on device`。处理：删 `target/debug/{incremental,dist,examples}` 与 `deps/*.pdb`；`deps`/`release` 删了要全量重编，**先问负责人**。 |
| **debug 信息** | 2026-10-31 起 `[profile.dev] debug = "line-tables-only"`（完整 DWARF 会让 `target/debug` 涨到 20G+）。同一测试目标的 `.pdb` 从 163M 降到 32M。**要断点调试**时用 `cargo build --profile debugging`（`inherits = "dev"` + `debug = true`）。 |
| Python 基线 | `E:\Project\koipy\.venv\Scripts\python.exe`（3.11.12，无 pytest）。 |
| 编译缓存 | 项目内（`AGENTS.md` 要求）。 |

---

## 3. 已完成的切片（全部有代码 + 测试 + 证据）

### 3.1 迁移主体（2026-10-09 收口）

| ID | 内容 | 证据 |
| --- | --- | --- |
| ARCH-01 | workspace / 质量门 / 最小体积 release profile | 全绿 |
| BASE-02 | Python oracle runner | fixture 可复现 |
| CFG-01/02/03 | 配置类型树、YAML 路径 CRUD、reload hooks/apply_patch | 配置差分 8 + 字段树 3 + 模型 24 + 导出 16 |
| I18N-01 | 本地化解析/语言包/颜色 | 34 单测 |
| SEC-01 | age X25519 解密 + fernet/xor + geoip 解混淆 | 官方 `age` crate 加密回环差分 8 项 |
| SUB-01 | 订阅拉取/黑名单/subinfo/网络测量 | oracle 差分 + 20 单测（reqwest 0.13 + rustls） |
| SUB-02 | 13 协议订阅解析 | 34 URI + 6 文档逐字节对齐 |
| SUB-03 | Clash 清洗与转换 | **103 例 oracle 差分**（抓到 sort 非法值真实偏差并修复） |
| TG-01 | grammers 接入、登录、更新循环 | `--probe` 实跑登录成功 |
| TG-02 | 过滤器/权限/flood/license gate | oracle 差分 + 接入 `decide()` |
| TG-03 | 全部指令（23 条完整 + 7 条框架） | bot 单测 |
| TG-04 | 选择器/分页/按钮/callback | **81 例 callback 差分**（64 字节限制/legacy 兼容） |
| TG-05 | 队列/cron/消息生命周期/文档与图片发送 | 单测 + 接线 |
| MS-01/02 | miaospeed 类型/签名/msr-v1 帧/传输层 | **118 样本双向差分** + CPython 私网表复刻 |
| MS-03/04 | 单后端执行、4 种调度、geo 聚类、结果合并 | 23 差分 case + **回环 fake server 6 用例** |
| DRAW-01/02 | KoiDraw/Pro/Topo 全量绘图 | 布局逐值差分 13 项 + 渲染结构断言 6 项 |
| DRAW-03 | `/checkslaves` 的 text/image/json 三形态 | `NetworkMetricsDraw` 5 单测 + 命令层 2 单测 |
| DRAW-04 | emoji/logo/水印/ffmpeg 视频 | 7 差分 + 7 渲染断言 |
| WEB-01/02 | 9 个配置 API 路由 + 鉴权/锁定/CORS/安全头/TLS | webapi 25 单测（含锁定状态机） |
| OPS-01 | 文件日志（`logs/`）、系统信息、优雅退出 | 单测 + main 接线 |
| OPS-02 | 运维工具（version/substore/miaospeed/release/claude-region） | xtask 33 测试 + 3 差分 |
| PKG-01 | CI（linux amd64/arm64 + windows amd64）+ Dockerfile + xtask release-pack | workflow/Dockerfile 已就位 |

资源已全量复制：`resources/`（字体、emoji 30 MB、scripts、certs、image、sub-store bundle），
7,512 文件 md5 双向校验一致。

### 3.2 第四轮：补全未移植模块 + 接线（2026-10-11）

把「模块盘点」查出的缺失模块全部补齐，再按原版把它们接进真实路径：

- 规则解析 + task profile（`miaospeed/task_builder.rs`）、提交流水线（`miaospeed/submit.rs`）、
  缓存体系（`types/cache.rs`、`cache.rs`、`cache_invite.rs`）、实时/停止测速（`query/{realtime,stopspeed}.rs`、
  `miaospeed/ui.rs`）、guest 判定、`miaospeed://` 深链（`command/impls/schemes.rs`）、
  born（`command/impls/born.rs`）、后台任务（`background.rs`）、文本助手（`text_utils.rs`）、
  miu logo（`logo/miu.rs`）。
- 接线点：born / `miaospeed://` / 停止测速（含 `TaskSessionRepository` 的真实实现）/
  回复消息 URL 兜底（`MessageContext.reply_text`）/ 报告「过滤器」行 / 默认规则名。
- GAP-012（`/test` 的指令选项 + 位置参数过滤器）**5 项缺口全部闭环**。

### 3.3 第五轮：实机报障修复 + 性能（2026-10-11 ~ 10-12）

负责人在 TG 前端实跑，逐条报障，逐条修复（全部登记在 `docs/compat/known-issues.md`）：

| 项 | 根因 | 修复 |
| --- | --- | --- |
| `/test` 第一步就挂 | `build_task_request` 把指令 token 当订阅地址（off-by-one） | `args.first()` → `args.get(1)` |
| 选择器按钮全部无效（`cache_not_found`） | 发选择器用了 `respond` 而非 `reply`，消息没有 `reply_to`，缓存键不一致 | `send_reply_with_markup` 改 `message.reply` |
| 进度条不更新 / 编辑队列空转 | 进度观察者从未被构造，没人往 `edit_queue` put | 新增 `EditQueueProgressSink` + 服务注入 core label |
| 延迟无 `ms` / 速度不换算 / 每秒速度色块全错 | `ResultCleaner` 没移植（用的 `IdentityCleaner`） | 新增 `cleaner/result.rs::ResultCleaner`，oracle 差分 14 用例 |
| `/help` 等 Markdown 未解析（含编辑/caption） | 原版 `parse_mode=MARKDOWN` 是全局的；grammers 的 CommonMark 不兼容 | 新增 `localization/markdown.rs`，逐行复刻 pyrogram 管线，oracle 22 用例 |
| 删除队列 `revoke` 没透传 | cron 丢字段，grammers 恒 revoke=true | `MessageOps::delete_message` 加 `revoke`，复刻 pyrogram peer 分支 |
| 任务流程多余编辑 | 原版没有那三条进度文案 | 删除；复刻「图片入队后立即删回执」 |
| 页脚耗时 `81.929999` | 原版 `str(int(...))` 只到整数秒 | 新增 `format_duration_bare/format_duration` |
| 日志文件名不对 | 原版 `koipy_{time}.log`（每次启动一个新文件） | 改 `rolling::never(...)` |

性能（2026-10-12 首轮，**历史数据**）：

- **绘图 logo 缓存**（当时是 `KoiDraw.logo_cache` + `logo_for()` 记忆化）：
  KoiDraw `render()` 619 ms → **215.6 ms**；相对 Python(PIL) 的 3700 ms 约 **17×**。
- **跨语言性能基准**（见 `docs/perf/README.md`）：渲染 18×、logo 绘制 20×、配置加载 16×；
  但 `logo_resize`（CatmullRom 降采样）Rust 比 PIL **慢约 1.7×**（已知，未优化）。

性能（2026-11-10 绘图优化轮，**当前 `opt-level=3` 口径**，详见 `docs/perf/README.md`）：

- 30 节点 × 9 列生产出图链路 **165.6 ms → 76.6 ms（−54%）**；300 节点长图约 **806 ms**
  （2412×19825，RGBA 单缓冲 191 MB，耗时随像素量线性、无超线性瓶颈）。
- 三轮零像素改动：进程级字体 / emoji / 栈图 / 协议 logo 缓存、`Canvas` 行切片、
  纯色块快速路径；第四轮加 emoji 分词剪枝。`default`/`gradient` 两场景像素指纹
  恒为 `c255141b050cc3dd`，逐字节未变。同进程 A/B：`fill_rect` 2×、`to_nodes` 8.4×。
- **更正旧结论**：旧文档「PNG 编码 179 ms」是 `opt-level="z"` 时代的数字；当前生产
  `canvas.to_png()` 30 节点约 18 ms、300 节点约 176 ms。RGBA→RGB 路径经实测**更慢**
  （整图拷贝 121 ms > 编码省的 22 ms），已否决；`Fast/Sub` 省约 4 ms 但体积 +47%，
  **已决定保持 `Fast` + RGBA**（负责人 2026-11-10 拍板，体积不作为约束）。
- `logo_resize` 仍比 PIL 慢 1.7×，但进程级缓存让它在稳态出图里不再出现。

---

### 3.4 第六轮：实机报障修复（2026-10-27）

负责人又报了三处「配置/交互没生效」，均已修复并加了回归守卫（细节见
`docs/compat/known-issues.md` 的 FIX-005 ~ FIX-008）：

| 项 | 根因 | 修复 |
| --- | --- | --- |
| 绘图水印配置完全不生效 | `draw_watermark` 用 `draw_str` 在透明底上画字，只写 RGB、alpha 恒 0 → 合成不出任何东西 | 新增 `Canvas::draw_str_rgba`（覆盖率 × alpha 写入 alpha 通道，对齐 PIL 实测行为） |
| `endColorsSwitch: false` 仍然渐变 | `KoiDraw::end_color_flag` 读了但没人用，5 处色块一律 `gradient_block` | 新增 `Canvas::c_block_grad/color_block`，5 处调用点全部接线 |
| 进度期间没有「🛑中止测试」 | `SubmitTask` 发的是无键盘的「⏳任务已提交」；观察者照搬 guest 的 `contain_speed()` 判断；多后端传 `None` | 先 plan 再按原版发 submission 文案+键盘；`with_stop_button` 恒 true；多后端按 is_speed 传 `STOP_IKM` |
| （排查中发现）拓扑表行序反了 | `sort_value_desc` 用「反转字符串后升序」近似降序，方向整体反 | 改用 `cmp_value_desc` 比较器；FIX-004 的回归测试随之转绿 |

> 质量门：`cargo clippy --workspace --all-targets -D warnings` 0 告警；
> `cargo test --workspace -j 2` 仅剩既有的 `perf_bench_all`（需 `PERF_CONFIG`）为红。

---

### 3.5 第七轮：实机报障修复（2026-10-31）

| 项 | 根因 | 修复 |
| --- | --- | --- |
| 绘图文字偏上/偏小 | `KoiFont::scaled()` 用 ab_glyph 的 `as_scaled`（PxScale=ascent+descent 高度），字号只有 PIL 的 71%、baseline 高 12px | 按 PIL 的 em 语义换算 `scale = size × height/units_per_em`；实测与原版差 1px |
| 中止后后端仍在测 | 取消时直接 drop socket，没发 WebSocket Close 帧（原版 `ws.close(GOING_AWAY)`） | `IncomingMessage::Cancelled` + `close_going_away` 后再收尾 |
| 实时渲染按钮时机 | 提交回执就挂按钮、进度编辑又抹掉 | 回执只留中止；第一条进度帧按「单后端 + 测速 + image/video + 节点额度」决定是否补按钮，开关状态进程级记录 |

> 仍未接：实时图片渲染（`RealtimeHook` 桩）、`/demo` 示例图。

---

### 3.6 第八轮：补齐接线 + 配置模板审计（2026-10-31）

负责人要求「未接线的功能全接上 + 验证配置模板每一项是否可用」。本轮接线：

| 项 | 做法 |
| --- | --- |
| `image.pixelThreshold` | 新增 `koipy_core::export::delivery::requires_document`（对应 `ImageDeliveryPolicy`），任务出图与 `/checkslaves` 报告图都按尺寸选「照片 / 文件」；`Action::SendImage` 补 `force_document` |
| `bot.cacheTime` | `SUB_CACHE` 改为存订阅正文 + 时间戳，`load_cleaner` 命中即跳过网络拉取（`is_reload` 语义，含 0/负数特例） |
| `slaveConfig.healthCheck.*` | `visible_slaves` 接上最近一次体检结果：`showStatusStyle`（default/number/emoji）+ `autoHideOnFailure`；新增 `latest_check_slave()` |
| `callbacks.onMessage/onPreSend/onResult`（CB-01） | 新增 `bot/src/callbacks.rs`：JSON POST + UA/代理 + 60s 超时；`onMessage`/`onPreSend` 是否放行，`onPreSend` 可 patch runtime，`onResult` 的 JSON 合并进 `result.data`；响应按 Content-Type 回文本/图片/文件 |
| `/demo` 示例图 | 新增 `bot/src/demo.rs`（假数据 + `KoiDraw` 渲染，固定种子可复现），`/demo` 回两行按钮（示例图 / 配色站），新增 `CallbackRoute::DemoImage` |
| 实时渲染 | 新增 `bot/src/miaospeed/realtime.rs`：`ResultAccumulator::snapshot` → `ResultCleaner` → 渲染 → `edit_media` 就地换图；`MiaoSpeedTaskService::with_realtime_factory` 由 `install_task_executor` 注入（离线/示例传 `None`） |

配置审计：`docs/config-audit.md`（228 项 → 211 可用 / 13 原版即无效 / 4 未实现）。

另外把 `[profile.dev]` 的 `debug` 降为 `line-tables-only`（并新增 `--profile debugging`），
用于压制 `target/debug` 的体积（同目标 `.pdb` 163M → 32M）。

---

### 3.7 第九轮：guest 内联模式接线（2026-11-01）

| 改动 | 内容 |
| --- | --- |
| `bot/src/telegram/mod.rs` | 更新循环新增 `Update::Raw` 分支，匹配 `tl::enums::Update::BotGuestChatQuery` |
| `bot/src/telegram/guest.rs`（新，~400 行） | `handle_guest_query` / `handle_guest_button`：TL 消息 → 上下文 → 建请求 → `SetBotGuestChatResult` 应答 → 会话表 → 执行 → `EditInlineBotMessage` 回结果 |
| `bot/src/query/guest_view.rs`（新） | guest 四阶段视图（后端/排序/脚本/就绪）的文本 + 内联键盘 |
| `bot/src/telegram/callback.rs` | `CallbackRoute::Guest` 从空桩接到 `guest::handle_guest_button` |

调研记录（含证据链：为什么不用 fork、`OUT_DIR/generated_enums.rs` 才是真正参与编译的代码）
见 `docs/grammers-guest.md`。

---

### 3.8 第十轮：guest 三缺口补齐 + 基准轮收尾（2026-11-03）

> 本轮按负责人要求**未编译**，只改代码/测试/文档；质量门（fmt/clippy/test）需负责人跑一遍。
> 所有 grammers API 与 TL 结构体字段均按本机 `grammers 0.10` 生成代码 + `tl/api.tl` 逐个核对。

| 缺口（§4.2 原登记） | 做法 |
| --- | --- |
| 无进度编辑 | 新增 `InlineProgressSink`（guest.rs，编辑内联消息 + 去重 + `MESSAGE_NOT_MODIFIED` 容忍）；`MiaoSpeedTaskService::execute_with_sink`（trait 同名默认方法）把出口接进单/多后端观察者；guest 键盘对齐原版 sink 路径（`STOP_IKM if contain_speed() else None`，`SingleBackendProgressObserver::inline_guest`） |
| 结果只回文本 | `publish_guest_result`：`data["error"]` 优先；image → 渲染 + `editInlineBotMessage` 带 media（photo/document 按 `image.pixelThreshold`），caption/trace 对齐 `ImageDeliveryPolicy`；否则/失败 → `_compact_text` 等价实现（`publishing::guest_compact_text`，带 3 项单测） |
| 回复文档订阅未取 | 构造期 `messages.getMessages` 取回复消息 text/document；执行期 `tg://` → `download_guest_subdoc`（10MB 上限、临时文件下载、错误文案对齐）；`job.rs` 抽出 `cleaner_from_raw` 复用 |

另外（详见 `docs/compat/known-issues.md` FIX-012）：

- §4.1 收尾：`utils/tests/perf_bench.rs` 已删（基准数据已采集），`manifest.sha256` 同步移除该条目；
  `utils/src/export/config.rs` 的 CRLF 早已修复（全仓扫描无 CRLF）。
- **矩阵同步**：`BASE-01` 实际早已收口（`xtask/src/manifest.rs` + `manifest.sha256`，xtask 带单测），
  `CB-01` 已于 §3.6 完成 —— 矩阵两行 `TODO/DOING → DONE`（MIGRATION_PLAN §8）。
- 反向连接池：工作区已有实现（`utils/src/miaospeed/reverse_pool.rs` +
  `utils/tests/reverse_pool_loopback.rs` + `bot/tests/reverse_client_loopback.rs`），
  本 HANDOFF 的「未实现」登记过时；实现按 `docs/reverse-pool-plan.md` 的 1→4 步落地，待负责人 review。

### 3.9 第十一轮：实机报障修复（2026-11-09）

| 问题 | 根因 | 修复 |
| --- | --- | --- |
| `/checkslave` 期间其它指令全无响应 | 更新循环是串行 `await`，而 handler 里 `block_in_place` 做 ping/测量，整条更新流被占住（原版每个 handler 是独立 asyncio task） | 新增 `Action::CheckSlaves(CheckSlavesJob)` 两段式：handler 只做判定 + 占名额，telegram 层先回提示再 `spawn_blocking` 跑 `run_check_job` |
| `/checkslave` 后没有立刻告知前端 | `ws_info9` 提示排在同一次同步体检之后才发出 | 提示在派发后台任务**之前**发送（对齐原版 `await message.reply(lang.ws_info9)`） |
| `/lang` 只有自定义语言 | 遍历的是 `translation.resources`；原版是 `SYS_CONFIG.translation`，恒含内置 `zh_CN` / `en_us` | 新增 `telegram::available_languages`，`/lang` 与 `refresh_language` 共用 |

细节见 `docs/compat/known-issues.md` 的 FIX-013。质量门：fmt / clippy(-D warnings) /
`cargo test --workspace -j 2`（996 passed）全绿。

---

## 4. 未完成 / 未验证

### 4.1 当前工作区状态（2026-11-09）

第十轮那批改动已提交（`fb23523`）；本轮（第十一轮）改动停在工作区，未提交。
收工前需跑质量门：

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -j 2
cargo run -p xtask -- manifest gen   # 工作区有代码变动，manifest 需重新生成
```

### 4.2 未完成功能

| 项 | 状态 | 说明 |
| --- | --- | --- |
| SEC-02 许可证 | **TODO** | 负责人明确「先不做，可能会改实现」。过滤器里的 license gate 是**可插拔桩**（当前总是放行 + 告警）。 |
| BASE-01 tracked 清单 + SHA-256 manifest | **DONE（2026-10-31）** | `xtask/src/manifest.rs`（gen/verify，离线可重放，带单测）+ 仓库根 `manifest.sha256`。工作区变动后需 `manifest gen` 重新生成。 |
| CB-01 callback hooks（`onMessage/onPreSend/onResult`） | **DONE（2026-10-31）** | 见 §3.6；`message` 字段是精简结构（grammers 无 pyrogram 等价序列化），`slaveRequest` 同样精简。 |
| guest（游客）模式 | **DONE（2026-11-01 接线 + 2026-11-03 补齐缺口）** | §3.7 + §3.8；三缺口（结果图、进度编辑、回复文档订阅）已按原版移植，**Telegram 往返待实机验证**；内联文本 entities 未解析（原版走全局 MARKDOWN，遗留）。 |
| 反向连接服务端（`reverse.py`） | **已实现，待 review + 实机验证** | `utils/src/miaospeed/reverse_pool.rs`（监听/会话池/泵）+ 回环测试两份；`MiaoSpeedReverseTransport::connect` 已接。scale（控制链动态调池）与真实 TLS 未实机验证。计划见 `docs/reverse-pool-plan.md`。 |

### 4.3 接线缺口（2026-10-12 已接一批）

**本轮已接（2026-10-12）**：

| 项 | 做法 |
| --- | --- |
| **`/subinfo` 流量查询** | 补 `SubInfo::pretty_str` / `expstr`（`utils/src/types/subinfo.rs`），`sub.rs::subinfo` 经 `block_in_place` 调 `SubCollector::get_sub_traffic` 并渲染 |
| **任务 `?output=`** | `publishing.rs::effective_output` 分派：`image`（默认）/ `video`（`KoiAnimeDraw`，走 `spawn_blocking`）/ `json`（文档）；`job.rs::publish_result` 统一发布，两条执行路径共用 |
| **`/leave` 真退群** | 新增 `Action::LeaveChat`，telegram 层经 `TelegramOps::leave_chat`（grammers `delete_dialog`）执行 |
| **报告 footer `线程=↓N`** | `TaskRequest` 新增 `configs`（服务层回填执行时的 `SlaveRequestConfigs`），`build_draw_config` 从它取 `DownloadThreading`/`UploadThreading` |
| **`/checkslave(s)` 的 `slaves=`** | **核对后确认早已接上**（`sub.rs::checkslaves` 读 `cmd_opt["slaves"]`）——原 HANDOFF 该条过时 |
| **`/panel` → 配置浏览页** | 新增 `bot/src/query/config_selector.rs`（对应原版 `selector.py::ConfigSelector`：路径提取 / 路径显示文本 / 条目渲染 / 分页键盘 / 进入子项 / 返回上一级）+ `callback.rs` 接上 `CfgPage`/`CfgContent`/`CfgComeback`/`CfgDel`/`CfgEdit`；「修改配置」的**等待用户下一条消息**（原版 `receiver`，60s 超时）落在 `AppState::pending_input`（oneshot 通道），由 `handle_update` 在指令分发**之前**投递 |
| **`/re` 快速重测** | `SLAVE_REQ_CACHE` 补上**写入点**（`run_task_job` / `run_selected_task_job` 在 `prepare_for_execution` 之后、`execute` 之前按 `creator` 写，对应 `submit.py:184`）；`task.rs::repeat_task` 取出 → `clone_new_task()` → 按选项覆盖 runtime → 重解析订阅地址 → 经新增的 `Action::SubmitPreparedTask` 提交 |
| **三个启动期后台任务** | 新增 `bot/src/background_tasks.rs`，对应原版 `init_bot.py::main` 里的三个 `BACKGROUND_TASKS.create(...)`：`sync_bot_commands`（`test.py::pin_cmd` → `bots.getBotCommands`/`setBotCommands`）、`log_latency`（一次 `Ping` 记耗时）、`init_sub_blacklist`（拉黑名单写进进程级 `BlackList`）。在 `telegram::run` 里用 `BackgroundTaskManager` 托管，退出时 `cancel_all` |

**仍未接**：

| 缺口 | 现象 / 原因 |
| --- | --- |
| ~~`/demo` 示例图~~ | **已接（2026-10-31，§3.6）** |

> `SelectOk`（`Api::SELECT_OK`）在原版里是**死代码**（`OKButton2` 按钮从未被创建，
> `curd_callback` 的 else 分支直接弹「未知回调」）—— Rust 侧保持同样行为，不单独处理。

### 4.4 未验证（需要真实环境）

| 项 | 说明 |
| --- | --- |
| 真实 Telegram 消息往返 | 登录与更新循环已实跑（`--probe`）；完整「收到消息 → 执行 → 回复」需人工发消息（双跑同 token 会抢 updates）。 |
| 真实 miaospeed 服务器帧 | 回环 fake server 已覆盖协议全流程；真实后端需部署环境（2026-10-09 曾用本地 4.7.4 联调，修了 FIX-001~003）。 |
| ffmpeg 视频真实编码 | 本机无 ffmpeg；命令构造有单测，错误路径已测。 |
| HTTP 代理拨号 | grammers 只支持 socks5（GAP-005）；MS 拨号工厂暂无 http 代理通道（GAP-007）。 |

---

## 5. 已知差异与缺口（详见 `docs/compat/known-issues.md`）

- **GAP-004**：群组里「回复 bot 的消息」识别不了（grammers 0.10 的 `MessageReplyHeader`
  只有 `reply_to_msg_id` / `reply_to_peer_id`，**没有 `from_id`**，已核对源码）。
- **GAP-005 / GAP-007**：http 代理不支持（grammers 只支持 socks5；MS WS 拨号无代理通道）。
- **GAP-006**：`TG_E` 自定义 emoji 未接到发送侧（解析已支持）。
- **GAP-008/009/010**：ffmpeg 视频、真实 miaospeed 服务器、真实 Telegram 往返未验证。
- **有意偏离（已批准，需知悉）**：
  1. 版本号单一来源 = workspace `Cargo.toml`（弃用 `version.txt`/`patch.py` 双源）——AD-003。
  2. 命令是纯函数（`fn(&MessageContext, &AppState) -> Vec<Action>`），零 I/O，可离线单测。
  3. 配置是不可变快照（`Arc<KoiConfig>`）。
  4. `NetworkMetrics.unsupported` 用独立字段记录「不支持」文案（原版改写数值字段）——AD-002。
  5. `NetworkMetricResult.slaves` 保存 JSON 形态——AD-005。
  6. 运维破坏性命令默认 dry-run + `--yes`——AD-004。
  7. 绘图栅格非像素级一致（感知阈值；布局公式逐值精确）。
  8. `reqwest` 代理是 client 级（原版 aiohttp 是 per-request）。
  9. AD-001：命令值推断实现路径不同，输入集合相同（**待负责人确认**）。
- **原版 bug 忠实复刻未修**：`cleaning_geo` CN 地区 Region 双 append、`TaskResult.endTime` 缺类型注解等。

## 5.1 启动可观测性（2026-10-09 补）

- 日志**同时**输出到控制台与 `logs/koipy_<时间戳>.log`（与原版 loguru 同名、每次启动一个新文件）。
  **已知差异**：loguru 的 7 天轮换未复刻。
- 启动成功会打印横幅（版本 / 数据目录 / 配置来源 / 日志路径 / 状态），一眼可判断是否就绪。
- `app/src/main.rs` 在 **16 MB 栈的专用线程**上跑 runtime（Windows 主线程默认只有 1 MB，
  深层 async 状态机曾导致 `thread 'main' has overflowed its stack`）。**新写的 async 入口不要退回 `#[tokio::main]`。**
- **emoji 资源包按需下载**（对应原版 `Init.init_emoji`）：`resources/emoji`（约 30 MB）**不进 zip/tar.gz 产物**，
  首次启动时由 `koipy_core::export::emoji::ensure_twemoji` 下 `twemoji v14.0.2` zip 解压到
  `resources/emoji/twemoji`（条件 `image.emoji.enable` 且源是 `TwemojiLocalSource`）。
  **Docker 镜像例外**：按负责人要求 emoji 仍完整打进镜像（`Dockerfile` 的 `COPY resources` 不动）。

## 6. 工作约定（来自项目负责人，**必须遵守**）

1. **不要自动 `git commit`。** 负责人会自己手改文件后再提交。改完停在工作区，说清改了什么。
2. **不必完全照搬原版。** 可以做更优的设计 —— 但**做了优化要主动告知**。
3. **汇报要优先展示"能跑起来的东西"。**
4. **差分优先于猜测。** 先写契约测试、跑 Python oracle 拿期望，再写 Rust。**禁止凭 README 猜行为。**
5. **许可证（SEC-02）先不做**。
6. **测试如无必要不要跑速度测试**（下载/上传测速，浪费流量）：起本地后端默认加 `-nospeed`，
   测项用 `ping`/`topo` 预设而非 `all`。
7. 矩阵状态只允许 `TODO / DOING / BLOCKED / DONE / N/A(approved)`；只有证据齐全才能标 `DONE`。
8. 提交/汇报时不要泄露真实 token、session、证书私钥；测试数据必须脱敏。

---

## 7. 建议的下一步

1. **跑质量门**（本轮未编译）：`cargo fmt --all -- --check` + `clippy -D warnings` +
   `cargo test --workspace -j 2`，然后 `cargo run -p xtask -- manifest gen` 刷新 manifest。
2. **实机验证 guest**：`--probe` 自检 → 让 guest 账号走 `/test`，重点看：
   进度条是否在内联消息上更新、结果图是否就地发布、回复文档订阅能否生效
   （`tg://` 下载 + 多后端中止按钮两条路径此前从未实机跑过）。
3. **反向池 review + 实机**：对照 `docs/reverse-pool-plan.md` 的 1→4 步 review
   `reverse_pool.rs` 与两份回环测试；scale（第 5 步）需先确认手上后端版本。
4. **SEC-02**：等负责人定许可证实现后再做，接上现有 license gate 桩。
5. **补 GAP-004/005/006**（grammers 上游能力或自定义实现）。

---

## 8. 常用命令速查

```bash
# 质量门（改完必跑；本机务必加 -j 2）
cd E:\Project\koipy-rust
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -j 2

# 构建与运行
cargo build --release
./target/release/koipy.exe --check-config --config <cfg> --data-dir <dir>
./target/release/koipy.exe --probe        --config <cfg> --data-dir <dir>   # 登录自检，不消费更新
./target/release/koipy.exe                --config <cfg> --data-dir <dir>   # 正式启动

# 本地打包 / 运维工具
cargo run -p xtask -- release-pack
cargo run -p xtask -- version show

# 自动修 clippy / 格式（未初始化 git，必须加 --allow-no-vcs）
cargo clippy --fix --workspace --all-targets --allow-dirty --allow-no-vcs && cargo fmt --all

# 磁盘吃紧时（E 盘曾多次告急）
rm -rf target/debug/incremental     # 纯增量缓存，可自动重建
# 严重时：cargo clean（会全量重建，先问负责人）
```

---

## 9. 文件地图

```text
koipy-rust/
|-- HANDOFF.md                     ← 本文
|-- MIGRATION_PLAN.md              权威迁移规范（矩阵）
|-- README.md                      构建/运行/进度/设计改进
|-- Cargo.toml                     workspace + 最小体积 release profile
|-- rust-toolchain.toml            跟随 stable（不要钉版本号）
|-- Dockerfile / .dockerignore     PKG-01
|-- .github/workflows/release.yml  CI（4 平台产物 + Docker 多架构）
|-- app/src/main.rs                CLI + 生命周期（日志、Web API、优雅退出接线）
|-- bot/                           crate: koipy-bot
|   `-- src/
|       |-- telegram/{mod,ops,callback}.rs   grammers 接入、更新循环、Action 执行、callback
|       |-- command/{mod,builtin}.rs + command/impls/{info,power,grant,langcmd,crud,rule,sub,task,born,guest,schemes}
|       |-- filters/{actor,flood,gate,message}.rs  TG-02
|       |-- query/{api,callback_uri,keyboard,selector,router,realtime,stopspeed}.rs  TG-04
|       |-- queue/{mod,message,ws_message,handler}.rs + cron.rs   TG-05
|       |-- miaospeed/…             MS-03（连接/请求/结果/进度/调度/task_builder/submit/publishing）
|       |-- backend/{geo,merge}.rs  MS-04
|       |-- webapi/{mod,auth,envelope}.rs  WEB-01/02
|       |-- cache.rs / cache_invite.rs     任务会话、slave 请求、invite 缓存
|       |-- background.rs / text_utils.rs  后台任务 / 文本助手
|       |-- ops.rs                  OPS-01 日志/系统信息
|       `-- state.rs                AppState（配置快照 + 语言包 + 目录 + cron hub）
|-- utils/                         crate: koipy-core（**不允许依赖 Telegram 库**）
|   |-- src/
|   |   |-- config/{rename,model,loader,hooks}.rs
|   |   |-- parser/{yaml_path,command}.rs
|   |   |-- localization/{parser,pack,color,markdown}.rs
|   |   |-- subconvet/{util,parsers,converter,producers,yaml_dump}.rs
|   |   |-- cleaner/{clash,result,mod}.rs
|   |   |-- safe/mod.rs + resolve.rs
|   |   |-- collector/{sub,blacklist,download,netmetrics}.rs
|   |   |-- types/{subinfo,ipcheck,items,cache}.rs
|   |   |-- miaospeed/{types,signature,reverse,transport}.rs
|   |   `-- export/{canvas,font,color,data,config,koi_draw,pro,emoji,anime,metrics_draw}.rs + logo/{…,miu}.rs
|   `-- tests/                     差分测试（config/subconvet/cleaner/collector/miaospeed/export/age/markdown/result_cleaner）
|-- xtask/                         运维工具（version/substore/miaospeed/release/claude-region/release-pack）
|-- resources/                     已全量复制（字体/emoji/scripts/certs/image，md5 校验一致）
|-- tests/oracle/*.py              Python 基线生成器
|-- docs/{adr,compat,perf}/
`-- .workbuddy-ai/{memory,tools,tmp}/  记忆、一次性脚本、基准中间数据（非交付物）
```

依赖方向固定：`app -> koipy-bot -> koipy-core`，`app -> koipy-core`。
