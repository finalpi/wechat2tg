# syntax=docker/dockerfile:1.7

FROM node:22-alpine AS webui-builder
WORKDIR /webui
COPY webui/package.json ./
RUN npm install --no-audit --no-fund
COPY webui ./
RUN npm run build

FROM rust:1-alpine3.21 AS rust-builder
ARG TARGETARCH
RUN apk add --no-cache musl-dev gcc clang-dev
ENV RUSTFLAGS="-C target-feature=-crt-static"
WORKDIR /build

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN --mount=type=cache,id=cargo-registry-${TARGETARCH},target=/usr/local/cargo/registry \
    --mount=type=cache,id=cargo-target-${TARGETARCH},target=/build/target \
    cargo build --release --bin wechat2tg-rs --bin wechat-webui && \
    cp /build/target/release/wechat2tg-rs /usr/local/bin/wechat2tg-rs && \
    cp /build/target/release/wechat-webui /usr/local/bin/wechat-webui

FROM alpine:3.21 AS runtime
RUN apk add --no-cache ca-certificates tzdata ffmpeg libgcc
ENV TZ=Asia/Shanghai \
    RUST_LOG=info \
    WEBUI_STATIC_DIR=/app/webui/dist \
    STORAGE_DIR=/app/storage \
    SAVE_FILES_DIR=/app/save-files
WORKDIR /app

COPY --from=rust-builder /usr/local/bin/wechat2tg-rs /usr/local/bin/wechat2tg-rs
COPY --from=rust-builder /usr/local/bin/wechat-webui /usr/local/bin/wechat-webui
COPY --from=webui-builder /webui/dist /app/webui/dist
RUN mkdir -p /app/storage /app/save-files

EXPOSE 8056 17863
ENTRYPOINT ["/usr/local/bin/wechat2tg-rs"]
