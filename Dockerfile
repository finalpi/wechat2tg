# syntax=docker/dockerfile:1.7

FROM node:22-alpine AS webui-builder
WORKDIR /webui
COPY webui/package.json webui/package-lock.json* ./
RUN npm install --no-audit --no-fund
COPY webui ./
RUN npm run build

FROM rust:1-alpine3.21 AS rust-deps
RUN apk add --no-cache musl-dev gcc clang-dev
ENV RUSTFLAGS="-C target-feature=-crt-static"
WORKDIR /build

COPY Cargo.toml Cargo.lock ./
COPY crates/bridge-core/Cargo.toml crates/bridge-core/Cargo.toml
COPY crates/bridge-storage/Cargo.toml crates/bridge-storage/Cargo.toml
COPY crates/wechat-pad/Cargo.toml crates/wechat-pad/Cargo.toml
COPY crates/telegram/Cargo.toml crates/telegram/Cargo.toml
COPY crates/telegram-mtproto/Cargo.toml crates/telegram-mtproto/Cargo.toml
COPY crates/bridge-media/Cargo.toml crates/bridge-media/Cargo.toml
COPY crates/bridge-automation/Cargo.toml crates/bridge-automation/Cargo.toml
COPY crates/bridge-mcp/Cargo.toml crates/bridge-mcp/Cargo.toml
COPY crates/bridge-webui/Cargo.toml crates/bridge-webui/Cargo.toml
COPY crates/wechat-webui/Cargo.toml crates/wechat-webui/Cargo.toml
COPY crates/bridge-app/Cargo.toml crates/bridge-app/Cargo.toml

# Pre-fetch and compile all third-party crates into this Docker layer so GitHub Actions
# `type=gha,mode=max` caches both `/usr/local/cargo/registry` and `/build/target`.
RUN for dir in bridge-core bridge-storage wechat-pad telegram telegram-mtproto bridge-media bridge-automation bridge-mcp bridge-webui; do \
      mkdir -p "crates/$dir/src" && echo "" > "crates/$dir/src/lib.rs"; \
    done && \
    for dir in wechat-webui bridge-app; do \
      mkdir -p "crates/$dir/src" && echo "fn main() {}" > "crates/$dir/src/main.rs"; \
    done && \
    mkdir -p crates/bridge-storage/src/bin && echo 'fn main() {}' > crates/bridge-storage/src/bin/prepare-state.rs && \
    cargo build --release --locked --bin wechat2tg-rs --bin wechat-webui --bin prepare-state

FROM rust-deps AS rust-builder
COPY crates ./crates
RUN rm -rf target/release/.fingerprint/bridge-* target/release/.fingerprint/telegram* target/release/.fingerprint/wechat* && \
    find crates -name '*.rs' -exec touch {} + && \
    cargo build --release --locked --offline --bin wechat2tg-rs --bin wechat-webui --bin prepare-state && \
    cp /build/target/release/wechat2tg-rs /usr/local/bin/wechat2tg-rs && \
    cp /build/target/release/prepare-state /usr/local/bin/prepare-state && \
    cp /build/target/release/wechat-webui /usr/local/bin/wechat-webui

FROM alpine:3.21 AS runtime
# TGS is rasterized in Rust, so no glibc Lottie executable is needed on musl.
RUN apk add --no-cache ca-certificates tzdata ffmpeg libgcc \
    && ffmpeg -hide_banner -filters 2>/dev/null | grep -q palettegen \
    && ffmpeg -hide_banner -decoders 2>/dev/null | grep -q libvpx-vp9
ENV TZ=Asia/Shanghai \
    RUST_LOG=info \
    WEBUI_STATIC_DIR=/app/webui/dist \
    STORAGE_DIR=/app/storage \
    SAVE_FILES_DIR=/app/save-files
WORKDIR /app

COPY --from=rust-builder /usr/local/bin/wechat2tg-rs /usr/local/bin/wechat2tg-rs
COPY --from=rust-builder /usr/local/bin/wechat-webui /usr/local/bin/wechat-webui
COPY --from=rust-builder /usr/local/bin/prepare-state /usr/local/bin/prepare-state
COPY --from=webui-builder /webui/dist /app/webui/dist
# Retain v6 custom static-file bind mounts in addition to the new asset root.
RUN mkdir -p /app/dist/webui/public
RUN mkdir -p /app/storage /app/save-files

EXPOSE 8056 17863
ENTRYPOINT ["/usr/local/bin/wechat2tg-rs"]
