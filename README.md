# koipy-rust

`koipy`（Telegram 节点测速/连通性测试机器人）的 Rust 重写版。

- 交接文档（**接手先读这个**）：[`HANDOFF.md`](./HANDOFF.md)
- 迁移规范与兼容契约：[`MIGRATION_PLAN.md`](./MIGRATION_PLAN.md)（**动手前必读**）
- 兼容性已知问题与已批准差异：[`docs/compat/known-issues.md`](./docs/compat/known-issues.md)
- Telegram 库选型：[`docs/adr/0001-telegram-library.md`](./docs/adr/0001-telegram-library.md)
- 性能基准（Python vs Rust + 绘图优化轮）：[`docs/perf/README.md`](./docs/perf/README.md)

## 目标

保持用户可见行为、外部协议、配置与数据兼容，同时去掉 Python 解释器与全部 Python 依赖：

| 指标 | Python 版 | Rust 版（当前，实测） |
| --- | --- | --- |
| 启动耗时 | 裸解释器 127 ms；`import bot` 约 **4.58 s** | `--version` 19 ms；`--check-config` **28 ms** |
| 运行期常驻内存 | 裸解释器 20 MB；`import bot` 峰值约 101 MB（瞬时可达 489 MB） | `--check-config` 峰值工作集 **12.6 MB** |
| 交付产物 | Nuitka standalone 目录 + `ubuntu:24.04` 镜像，约 300–450 MB | `koipy.exe` **约 8.2 MB**（release，含 grammers，未含资源） |
| 运行时依赖 | Python 3.11 + 14 个第三方包 | 无（单静态二进制） |

> 进程级/跨语言数据来自 2026-11-01 的基准（`opt-level="z"`）；当前 release 是 `opt-level=3`，
> 绘图链路 2026-11-10 优化轮的实测结论见 `docs/perf/README.md`（30 节点出图 165.6 → 76.6 ms，
> 300 节点长图约 806 ms）。两套数字不可直接相减。

## 目录结构

依赖方向固定为 `app -> koipy-bot -> koipy-core`，`app -> koipy-core`。
`koipy-core` **不允许**依赖任何 Telegram 库。

```text
koipy-rust/
|-- Cargo.toml            # workspace，含 release 最小体积 profile
|-- rust-toolchain.toml   # 跟随 stable（已验证 1.93.1）
|-- app/                  # crate: koipy        可执行入口、CLI、生命周期
|-- bot/                  # crate: koipy-bot    Telegram 适配层、命令、Web API
|-- utils/                # crate: koipy-core   领域层：配置/订阅/协议/绘图
|-- xtask/                # crate: xtask        构建与运维工具（替代 utils/tools/*.py）
|-- resources/            # 从原仓库复制并校验 hash 的静态资源
|-- docs/                 # adr / compat / protocol / runbooks
`-- tests/                # fixtures / contracts / golden / integration / e2e
```

## 构建与质量门

```bash
cargo build                      # debug
cargo build --release            # 最小体积产物
cargo test --workspace           # 单元 + 契约测试
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
```

发布 profile 配置：`opt-level = 3`、`lto="fat"`、`codegen-units=1`、
`panic="abort"`、`strip="symbols"`（早期曾用 `opt-level="z"`，2026-11-10 的性能数据均以 3 为准）。

## CLI

```bash
koipy --version
koipy --check-config                      # 只做配置校验，不连接 Telegram
koipy --probe                             # 登录 Telegram 自检后退出（不消费更新）
koipy                                     # 启动机器人
koipy --config <path>                     # 默认按原版顺序查找 config.yaml 等
koipy --resources-dir <path>              # 默认 <data-dir>/resources
koipy --data-dir <path>                   # 默认当前工作目录（logs/、results/）
```

`--probe` 只调用 `bot_sign_in`，**不调用 `stream_updates`**，因此不会触发
`updates.getDifference`，可以和正在运行的实例并存、不会抢消息。

## 当前进度

**矩阵已重锚到原版 2.1.1（`dbb7160`）：除 SEC-02（许可证，`BLOCKED`）外全部 DONE。**
差分基线由 `tests/oracle/regen_2_1_1.py` 从该提交离线重生成；`BASE-01` 已于 2026-10-31 收口。
详见 `MIGRATION_PLAN.md` 第 8 节功能矩阵、`HANDOFF.md` 第 3/4 节。

- **质量门**（2026-10-12 实测）：`cargo clippy --workspace --all-targets -- -D warnings` **0 告警**；
  `cargo test --workspace -j 2 --no-fail-fast` → **829 passed / 0 failed**（30 个 target）。
  ⚠️ 当前工作区因性能基准轮的临时文件，`cargo fmt --check` 与 `cargo test --workspace` 会报错
  （见 `HANDOFF.md` 4.1，非代码回归）。release 二进制约 8 MB（含 grammers，未含资源）。
- **配置 / 本地化**（CFG-01/02/03、I18N-01）：44 结构体 / 235 字段类型树、YAML 路径 CRUD、
  重载钩子与 `apply_patch`、行内标记与语言包、**pyrogram 兼容的 Markdown→entities**。
- **订阅链路**（SUB-01/02/03、SEC-01）：age X25519 解密、13 协议解析、Clash 清洗与转换、
  订阅拉取/黑名单/流量信息 —— 均有 Python oracle 逐字节/逐值差分。
- **Telegram**（TG-01~05）：grammers 0.10 接入（登录/更新循环/优雅退出）、过滤器与权限、
  **41 条指令**（23 条完整移植 + 7 条依赖后端的指令已接通真实执行体）、
  选择器/按钮/callback、队列/cron/消息生命周期、文档与图片发送。
- **miaospeed**（MS-01~04）：协议类型/签名/msr-v1 帧、TLS/mTLS 传输、单后端执行、
  4 种调度模式、geo 聚类与多后端结果合并 —— 118 样本双向差分 + 回环 fake server 验证。
- **绘图**（DRAW-01~04）：KoiDraw/Pro/Topo 全量移植（布局公式经 PIL 度量注入做到逐值精确一致）、
  emoji/协议 logo/水印/ffmpeg 视频、`/checkslaves` 的 text/image/json 三形态；
  结果清洗 `ResultCleaner`（单位换算/排序/每秒速度缩放）经 14 例 oracle 差分。
- **Web API**（WEB-01/02）：9 个配置路由、`X-Access-Password` 鉴权与失败锁定、CORS、TLS、安全头。
- **运维与打包**（OPS-01/02、PKG-01）：文件日志/系统信息/优雅退出、xtask 运维工具、
  CI（linux amd64/arm64 + windows amd64）与 Dockerfile（镜像约 125–140 MB，原版 300–450 MB）。

**2026-10-11 ~ 10-12 实机报障修复**（负责人 TG 前端实跑逐条报障）：`/test` 首步 off-by-one、
选择器按钮全失效（`respond` ≠ `reply`）、进度与编辑队列空转、`ResultCleaner` 未接、
Markdown 未解析（含编辑/caption）、删除队列 `revoke` 未透传、页脚耗时格式、日志文件名 —— 全部修复。
绘图加 logo 记忆化缓存，`render()` 619 ms → 216 ms（相对 Python 约 17×）—— 这是
2026-10-12 的历史数字；2026-11-10 优化轮把 30 节点出图链路压到 76.6 ms（−54%），
300 节点长图约 806 ms，见 `docs/perf/README.md`。

实跑证据：`koipy --check-config` 用真实配置加载成功（7 个后端、41 条指令注册、token 脱敏显示）；
`koipy --probe` 登录 Telegram 成功；`bot/examples/e2e_task.rs` 走真实订阅 + 本地 miaospeed 出图成功。

### 相对原版的设计改进

渲染默认不启动内存采样线程。排查内存问题时，可在 Rust 配置的 `image` 下添加 `memoryMonitor: true`，日志会记录渲染期间的进程 RSS 采样值。

1. **命令是纯函数**。签名 `fn(&MessageContext, &AppState) -> Vec<Action>`，
   内部不做 I/O，只产出「要发什么」。网络发送由 telegram 层统一执行。
   → 每条命令都能在无网络、无账号的情况下单测（原版 handler 直接持有全局 `app` 并做 I/O）。
2. **显式生命周期**。原版在 import 期就构造 `Client`、读配置、建目录；这里全部收在 `main` 里。
3. **配置以不可变快照共享**（`Arc<KoiConfig>`）。命令执行期间拿到的是不会中途变化的副本，
   避免原版「handler 读配置时另一处正在原地改写」的竞态。
4. **指令分发是可判定的**。`decide()` 返回 `Decision::Handle/Ignore(reason)`，
   私聊/群组 @ 提及规则、未知指令、发给别的 bot 的指令全部有明确分支和单测。
5. **凭据类型自带脱敏**。`BotCredentials::redacted_token()` 保证日志里不会漏 token。

### 差分测试怎么用

差分/契约测试（基线由 `tests/oracle/*.py` 在 Python 原项目下生成，带 `input_sha256` 防漂移）：

| 测试 | 覆盖 | 数量 |
| --- | --- | --- |
| `utils/tests/config_differential.rs` | 键名规范化、空值清理、深度改名（**逐字节**） | 8 |
| `utils/tests/config_fields.rs` | `KoiConfig` 字段树与 Python dataclass 逐路径比对 | 3 |
| `utils/tests/config_model.rs` | 字段解析、默认值、`post_load`、YAML 往返 | 24 |
| `utils/tests/config_export.rs` | 导出形态（slaves 合并、字体回退） | 16 |
| `utils/tests/subconvet_differential.rs` | 订阅解析（34 条 URI + 6 份文档） | 4 |
| `utils/tests/cleaner_differential.rs` | Clash 清洗与转换 | 103 用例 / 11 测试 |
| `utils/tests/collector_differential.rs` | 订阅拉取与 SubInfo | 23 用例 / 4 测试 |
| `utils/tests/miaospeed_differential.rs` | 协议类型/签名/帧（**双向**） | 118 样本 / 9 测试 |
| `utils/tests/export_differential.rs` | 绘图布局（注入 PIL 度量） | 13 |
| `utils/tests/age_differential.rs` | age 解密（官方 `age` crate 加密回环） | 8 |
| `utils/tests/markdown_differential.rs` | pyrogram 兼容 Markdown→entities（纯文本 + 实体） | 22 用例 |
| `utils/tests/result_cleaner_differential.rs` | 结果清洗（单位/排序/每秒速度缩放） | 14 用例 |
| `bot/tests/filters_differential.rs` | 过滤器判定 | 2 |
| `bot/tests/callback_differential.rs` | callback URI（64 字节限制/legacy） | 14 |
| `bot/tests/backend_differential.rs` | 后端调度/合并/聚类 | 23 |
| `bot/tests/loopback_fake_server.rs` | msr-v1 协议回环（真 ws server） | 6 |

```bash
cargo test --workspace -j 2                     # 全部（829 个；本机务必 -j 2）
cargo test -p koipy-core --test config_fields   # 只看字段树差分
```

重新生成基线（原项目改了 `config.example.yaml` 或配置逻辑时）：

```bash
cd E:\Project\koipy
for f in config_normalize_oracle config_fields_oracle; do
  cp E:\Project\koipy-rust\tests\oracle\$f.py .
  ./.venv/Scripts/python.exe $f.py > E:\Project\koipy-rust\tests\fixtures\${f#config_}_baseline.json
done
```

已知兼容缺口、已批准差异与实机修复记录见 `docs/compat/known-issues.md`（KI / OB / GAP / AD / FIX）。

## 未决事项（需负责人拍板）

1. **SEC-02 许可证实现（BLOCKED）**：读取需要把原版内嵌 RSA 私钥搬进 Rust，且生成工具属
   高风险设计，等负责人定策略；过滤器里的 license gate 仍是可插拔桩（当前放行 + 告警）。
2. **实机端到端验证**：真实 Telegram 消息往返、真实 miaospeed 后端、有 ffmpeg 的视频编码
   （见 `docs/compat/known-issues.md` 的 GAP-008~010）。
3. **绘图性能取舍已定**：生产 PNG 保持 `Fast` + RGBA，体积不作为约束（负责人 2026-11-10 拍板）；
   `logo_resize` 换降采样算法会改像素，仍需批准 —— 见 `docs/perf/README.md` 第 5、6 节。
4. **grammers 上游能力缺口**：http 代理（GAP-005/007）、`TG_E` 自定义 emoji 发送侧（GAP-006）
   需要上游或自定义实现，见 `docs/compat/known-issues.md`。
