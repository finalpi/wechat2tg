# syntax=docker/dockerfile:1.7

FROM rust:1-alpine3.21 AS builder
RUN apk add --no-cache musl-dev
WORKDIR /build

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/build/target \
    cargo build --release --bin wechat2tg-rs && \
    cp /build/target/release/wechat2tg-rs /usr/local/bin/wechat2tg-rs

FROM alpine:3.21 AS runtime
RUN apk add --no-cache ca-certificates tzdata ffmpeg
ENV TZ=Asia/Shanghai \
    RUST_LOG=info \
    DATABASE_URL=sqlite:///app/storage/wechat2tg.db?mode=rwc
WORKDIR /app

COPY --from=builder /usr/local/bin/wechat2tg-rs /usr/local/bin/wechat2tg-rs
RUN mkdir -p /app/storage

EXPOSE 8056
ENTRYPOINT ["/usr/local/bin/wechat2tg-rs"]
