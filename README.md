<p align="center">
  <img src=".github/assets/koipy.png" width="960" alt="koipy · Rust · Telegram Network Tests">
</p>

<h1 align="center">koipy · Rust 重构版</h1>

<p align="center">
  在 Telegram 里选择测试后端、比较节点表现，生成可分享的测速与拓扑报告。
</p>

<p align="center">
  <a href="#报告预览">报告预览</a> ·
  <a href="#快速开始">快速开始</a> ·
  <a href="#常用指令">常用指令</a> ·
  <a href="#重构对比">重构对比</a> ·
  <a href="resources/config.example.yaml">配置示例</a>
</p>

**koipy** 是一个 Telegram 节点测试机器人。这个版本用 Rust 重构了订阅处理、任务调度和报告绘制。机器人负责交互与出图，实际网络测试由一个或多个 **miaospeed** 后端执行。

## 报告预览

### 延迟测试

![延迟测试报告，展示本地 SOCKS5 节点的 MAX RTT、TLS RTT、HTTPS 延迟和 RTT 标准差](.github/assets/latency.png)

### 节点拓扑

![节点拓扑报告，展示一个香港入口与 12 个出口的地区、网络运营商、AS 编号和 IP 协议栈](.github/assets/topology.png)

| 想了解什么 | 在 koipy 中怎么做 |
| --- | --- |
| 哪些节点更适合日常使用？ | 在 `/test` 中选择延迟、速度和服务可用性等测试项，按关注的指标排序。 |
| 不同节点是否共用入口？ | 用 `/topo` 查看入口、出口和 IP 协议栈，按入口编号归组比较。 |
| 同一节点换个测试地点表现如何？ | 选择多个后端，把同一节点的各地测量结果放在一起看。 |
| 订阅还有多少流量？ | 用 `/subinfo` 查看订阅服务返回的用量、总量和到期时间。 |

## 快速开始

准备好 Telegram Bot Token、自己的 Telegram 数字 ID，以及可用的 miaospeed 后端。运行机器人无需安装 Python。导出视频时还需要 `ffmpeg`。

### 1. 准备程序

| 平台 | 架构 | 发布包 |
| --- | --- | --- |
| Linux | AMD64 / ARM64 | `.tar.gz` |
| Windows | AMD64 | `.zip` |

解压后保留可执行文件旁的 `resources/` 目录，以下命令都在解压目录中运行。

<details>
<summary>从源码构建</summary>

使用 Rust stable，在仓库根目录运行以下命令。

```bash
cargo build --release --locked -p koipy
```

构建产物位于 `target/release/`。从仓库根目录启动时，将下文的 `./koipy` 换成 `./target/release/koipy`，Windows 使用 `.\target\release\koipy.exe`。这样程序可以直接读取根目录下的 `resources/`。

</details>

### 2. 填写配置

将 [resources/config.example.yaml](resources/config.example.yaml) 复制为工作目录下的 `config.yaml`。已有配置时请先备份。

| 配置项 | 首次启动前要做的事 |
| --- | --- |
| `admin` | 将示例 ID 替换为自己的 Telegram 数字 ID。若管理员列表为空，首位符合条件的私聊用户会成为管理员。 |
| `bot.bot-token` | 填写机器人的 Token。 |
| `slaveConfig.slaves` | 替换示例后端，核对地址、路径、连接口令和 TLS 设置。 |
| `bot.proxy`、`network.httpProxy`、`network.socks5Proxy` | 按需设置代理，直连时删除示例代理项。 |
| `license` | 按部署要求填写。当前版本尚未接入许可证解析。 |

> [!IMPORTANT]
> 只在私聊中发送订阅链接或文档。分享配置、日志和报告前，请移除令牌、订阅地址及其他私密信息。

### 3. 自检并启动

**Linux**

```bash
./koipy --check-config
./koipy --probe
./koipy
```

**Windows · PowerShell**

```powershell
.\koipy.exe --check-config
.\koipy.exe --probe
.\koipy.exe
```

`--check-config` 在本地检查配置，`--probe` 登录 Telegram 后退出，不消费消息。两项通过后，运行最后一条命令，让机器人保持在线。

**Docker（Linux AMD64 / ARM64）**

从 Python 版迁移时，可以继续把配置文件挂载到 `/app/config.yaml` 或 `/app/config.yml`。容器以 `koipy`（UID 1000）运行，请确保该用户可读取配置；要通过 Bot 或 Web API 保存修改，还需授予写权限。

```bash
IMAGE=koipy/koipy:rust
docker pull "$IMAGE"
docker run --rm --mount "type=bind,src=$PWD/config.yaml,dst=/app/config.yaml" "$IMAGE" --check-config
docker run -d --name koipy --restart unless-stopped \
  --mount "type=bind,src=$PWD/config.yaml,dst=/app/config.yaml" "$IMAGE"
```

只读部署可在 `--mount` 参数末尾加 `,readonly`。单文件挂载保存时会先备份，再原地写入；备份在容器内，宿主机只同步挂载的配置文件。需要原子保存并持久化备份、日志和报告时，改用下面的目录挂载方式。

```bash
mkdir -p ./data
cp -n ./config.yaml ./data/config.yaml
sudo chown -R 1000:1000 ./data
sudo chmod -R u+rwX,go-rwx ./data
docker run --rm -v "$PWD/data:/app/data" "$IMAGE" --check-config
docker run -d --name koipy --restart unless-stopped -v "$PWD/data:/app/data" "$IMAGE"
```

请仅对 Koipy 专用数据目录执行上述权限命令。`cp -n` 保留已有的 `./data/config.yaml`。

配置优先级为 `--config`、`KOIPY_CONFIG`、`/app/data`、`/app`，最后使用环境变量 `KOIPY_LICENSE` 和 `KOIPY_BOT_TOKEN`。每个目录依次查找 `config.yaml`、`config.yaml.backup`、`config.yml`。可通过 `--check-config` 输出的「配置来源」确认实际使用的文件。

`rust` 分支推送、该分支的手动构建和 Git 标签推送会在 Release 发布成功后更新 `:rust`。发布仓库需配置 `DOCKERHUB_USERNAME` 和 `DOCKERHUB_TOKEN` 两个 Actions Secrets。也可在仓库根目录运行 `docker build -t koipy:rust .` 从源码构建。

### 4. 生成第一份报告

1. 私聊机器人发送 `/demo`，检查字体、图标和图片显示。
2. 发送 `/checkslaves`，确认目标后端可用。
3. 在私聊中发送 `/test 订阅地址`，或回复订阅文档发送 `/test`。按提示选择后端、排序方式和测试项。

## 常用指令

| 指令 | 用途 |
| --- | --- |
| `/help` · `/id` | 查看当前账号可用的命令，查询用户与会话 ID。 |
| `/test` · `/speed` · `/uspeed` | 自选测试项，或直接进行下载、上传测速。 |
| `/topo` · `/analyze` | 生成网络拓扑报告。 |
| `/re` | 使用缓存的请求重复上一次任务。 |
| `/subinfo` · `/traffic` | 查询订阅流量与到期信息。 |
| `/checkslaves` | 查看后端健康状况，支持文本、图片和 JSON 报告。 |
| `/rule` · `/invite` | 管理常用测试规则，或邀请他人提供订阅进行测试。 |
| `/panel` · `/version` | 打开管理员面板，或查看版本和构建信息。 |

可用指令取决于账号权限和机器人配置。使用本地 Twemoji 时，首次启动可能需要下载表情资源。

## 重构对比

| 方面 | koipy · Python | koipy · Rust |
| --- | --- | --- |
| 部署 | Python 环境与依赖包，或 Nuitka 打包目录 | 原生可执行文件与 `resources/` |
| Telegram 交互 | Pyrogram 系客户端，处理器直接操作消息 | grammers 客户端，命令返回动作，由 Telegram 层执行 |
| 启动与退出 | 模块导入期间初始化部分服务 | 入口统一加载配置、启动后台服务并协调退出 |
| 配置更新 | 共享可变配置对象 | 通过 `Arc<KoiConfig>` 共享配置快照，重载时替换 |
| 报告生成 | Pillow 绘图和 PNG 编码 | Rust 绘制与编码，复用已解析字体、缩放图标和协议标识 |

### 300 节点出图实测

![同一份 300 节点报告，Python 出图 30.727 秒，PNG 8.70 MB，Rust 出图 0.763 秒，PNG 15.22 MB](.github/assets/benchmark.png)

在这组历史测试中，Rust 将绘图与编码耗时从 **30.73 秒降到 0.76 秒**。两份报告的尺寸均为 2,412 × 19,825 像素。Rust 使用 RGBA 和快速压缩，输出文件约为 Python 版的 **1.75 倍**，上传大图时需要考虑带宽。

<details>
<summary>测试条件与更多操作对比</summary>

2026 年 11 月 10 日，在 Windows、8 个逻辑核心、16 GB 内存的机器上，使用相同的 300 行 × 9 列数据。Python 3.11.12 使用 Pillow 10.1.0 和 RGB PNG，压缩级别为 6。Rust 使用 `opt-level=3` 和 RGBA PNG，快速压缩。计时范围为本地绘图和 PNG 编码，未计入后端测速、网络等待或 Telegram 上传。

下表为 2026 年 11 月 1 日的独立微基准，Rust 使用 `opt-level="z"`。单次操作耗时越短越好。

| 操作 | Python | Rust |
| --- | ---: | ---: |
| 加载配置文件 | 51.84 ms | **3.146 ms** |
| 解析订阅 | 3.287 ms | **0.530 ms** |
| 解析 Markdown | 1.168 ms | **0.266 ms** |
| 清洗任务结果 | 0.263 ms | **0.107 ms** |
| 单层配置键名规范化 | **0.048 ms** | 0.092 ms |

实际耗时会随硬件、字体、报告列数和编码设置变化。

</details>

## 开发与运维

| 目录 | 职责 |
| --- | --- |
| [app](app/) | 程序入口、启动参数、配置自检与退出流程 |
| [bot](bot/) | Telegram 交互、任务调度、后端管理和 Web API |
| [utils](utils/) | 配置模型、订阅解析、协议和报告绘制，不依赖 Telegram 客户端 |
| [xtask](xtask/) | 版本管理、构建打包与资源维护 |

默认从当前工作目录加载 `config.yaml` 和 `resources/`，并在该目录创建 `logs/` 与 `results/`。可通过 `--data-dir` 更换工作数据目录，或用 `--config`、`--resources-dir` 分别指定配置文件和资源目录。

[配置示例](resources/config.example.yaml) · [发布工作流](.github/workflows/release.yml) · [第三方依赖与致谢](resources/THIRD-PARTY-LICENSES.md)
