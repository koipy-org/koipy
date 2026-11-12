# THIRD-PARTY-LICENSES — 第三方依赖许可清单

本文件由 `/about` 指令内嵌在 rich message 的折叠块中展示。

版本以 `Cargo.lock` 为准；许可证取自各 crate 发布包 `Cargo.toml` 的 `license` 字段。

## 主要直接依赖

- 运行时 / 网络 / TLS：`tokio` 1.53.2 (MIT)、`futures-util` 0.3.34、`reqwest` 0.13.5、`hyper` 1.12.0、`hyper-util` 0.1.21、`http-body-util` 0.1.5、`bytes` 1.12.1 (MIT)、`tokio-tungstenite` 0.30.0 (MIT)、`rustls` 0.23.45 (Apache-2.0 OR ISC OR MIT)、`tokio-rustls` 0.26.6、`rustls-pemfile` 2.2.0、`rustls-native-certs` 0.8.4
- Telegram：`grammers-client` 0.10.0 与 `grammers-tl-types` / `grammers-mtproto` / `grammers-mtsender` / `grammers-session` / `grammers-crypto` 0.10.0（MIT OR Apache-2.0）；`glass_pumpkin` 2.0.0-rc0 (Apache-2.0，上游缺陷 workaround)
- 配置 / CLI / 日志：`serde` / `serde_json` / `serde_yaml`、`indexmap`、`clap`、`anyhow` / `thiserror`（MIT OR Apache-2.0 或 Apache-2.0 OR MIT）、`tracing` / `tracing-subscriber` / `tracing-appender` (MIT)、`chrono`、`regex` / `url` / `percent-encoding` / `zip`
- 绘图：`image` 0.25.10 (MIT OR Apache-2.0)、`ab_glyph` 0.2.32 (Apache-2.0)、`color_quant` 1.1.0 (MIT)
- 协议 / 加密：`rsa` / `aes` / `cbc` / `chacha20poly1305` / `hkdf` / `sha1` / `sha2` / `hmac` / `base64` / `rand`（MIT OR Apache-2.0）；`x25519-dalek` / `subtle` (BSD-3-Clause)；`zeroize` (Apache-2.0 OR MIT)

## 资源与致谢

- 上游 [koipy](https://github.com/koipy-org/koipy)（Python 原版）、[fulltclash](https://github.com/airportr/fulltclash)（BSD 2-Clause）
- [miaospeed](https://github.com/AirportR/miaospeed) 测速后端
- 订阅转换可对接 [Sub-Store](https://github.com/sub-store-org/Sub-Store) / [subconverter](https://github.com/tindy2013/subconverter)
- [阿里巴巴普惠体](https://www.alibabafonts.com/)（字体）、[Twemoji](https://github.com/twitter/twemoji)（emoji）、节点协议图标
- 内置脚本 `resources/scripts/builtin/`（`Claude.js` — @caleb 等）与 GEOIP 公共查询接口（ip.sb、ip-api.com、ipleak.net等）
- [GitHub Actions](https://github.com/features/actions)（CI/CD）与 [Docker](https://www.docker.com)（容器化）
