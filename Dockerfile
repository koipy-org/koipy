# syntax=docker/dockerfile:1

# 多阶段构建：rust:1-slim（bookworm）编译 → debian:12-slim 运行。
# TLS 全栈为 rustls（无 openssl 链接依赖），运行镜像只需 ca-certificates。
# 与原版（ubuntu:24.04 + Nuitka 产物 300-450 MB）相比，
# 本镜像约 130 MB（debian slim ~75 MB + 二进制 ~4 MB + resources ~42 MB）。

FROM rust:1-slim AS builder

WORKDIR /build

# 构建期元数据注入：bot crate 的 option_env!("KOIPY_COMMIT") /
# option_env!("KOIPY_BUILD_TIME") 会读入 /version 指令。
ARG KOIPY_COMMIT=unknown
ARG KOIPY_BUILD_TIME=unknown
ENV KOIPY_COMMIT=${KOIPY_COMMIT} \
    KOIPY_BUILD_TIME=${KOIPY_BUILD_TIME}

# workspace 成员必须齐全才能解析 Cargo.toml（xtask 也要，哪怕不参与构建）。
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY app ./app
COPY bot ./bot
COPY utils ./utils
COPY xtask ./xtask

RUN cargo build --release -p koipy

FROM debian:12-slim

RUN apt-get update && \
    apt-get install --no-install-recommends -y ca-certificates tzdata && \
    apt-get clean && \
    rm -rf /var/lib/apt/lists/*

# 运行必需资源（字体 / emoji / scripts / localization / certs 等，约 42 MB）完整打进镜像。
COPY --from=builder /build/target/release/koipy /app/koipy
COPY resources /app/resources

# 非 root 运行（MIGRATION_PLAN.md 11 节发布清单要求容器非 root）。
RUN useradd --system --uid 1000 koipy && \
    mkdir -p /app/data && \
    chown -R koipy:koipy /app

USER koipy
WORKDIR /app

ENV TZ=Asia/Shanghai \
    LANG=C.UTF-8

# 配置 / 日志 / 结果都放数据卷；config.yaml 由用户挂载进 /app/data/。
VOLUME ["/app/data"]

ENTRYPOINT ["/app/koipy"]
CMD ["--data-dir", "/app/data", "--resources-dir", "/app/resources"]
