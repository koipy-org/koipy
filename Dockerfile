# syntax=docker/dockerfile:1

FROM rust:1-slim-bookworm AS builder
WORKDIR /build

ARG KOIPY_COMMIT=unknown
ARG KOIPY_BUILD_TIME=unknown

COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY app ./app
COPY bot ./bot
COPY utils ./utils
COPY xtask ./xtask
COPY vendor ./vendor
COPY resources ./resources
RUN cargo build --release --locked -p koipy

FROM debian:12-slim AS runtime
RUN apt-get update && \
    apt-get install --no-install-recommends -y ca-certificates tzdata && \
    rm -rf /var/lib/apt/lists/* && \
    useradd --uid 1000 --user-group --no-create-home koipy && \
    install -d -o koipy -g koipy /app /app/data

WORKDIR /app
COPY --chown=koipy:koipy resources /app/resources
USER koipy
ENV TZ=Asia/Shanghai LANG=C.UTF-8 \
    KOIPY_DATA_DIR=/app/data KOIPY_RESOURCES_DIR=/app/resources KOIPY_CONFIG_FALLBACK_DIR=/app
VOLUME ["/app/data"]

# Resolve relative resource paths in mounted configurations.
ENTRYPOINT ["/bin/sh", "-ec", "if [ ! -e /app/data/resources ]; then ln -s /app/resources /app/data/resources; fi; exec /app/koipy \"$@\"", "koipy"]

# CI reuses the verified musl binaries from this release.
FROM runtime AS release
ARG TARGETARCH
COPY --chmod=755 docker-bin/${TARGETARCH}/koipy /app/koipy
RUN ["/app/koipy", "--version"]

# Local builds compile from source by default.
FROM runtime AS local
COPY --from=builder /build/target/release/koipy /app/koipy
RUN ["/app/koipy", "--version"]
