# 固定多架构基础镜像，使相邻飞连版本共用系统层。更新 Debian 时一起更新此摘要。
FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS debian

FROM rust:1-bookworm AS source
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY vendor ./vendor
# 单核小型 Colima 也可以构建；独立构建机可提高并行度。
ARG BUILD_JOBS=1
ENV CARGO_BUILD_JOBS=$BUILD_JOBS

FROM source AS build
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    cargo build --release --locked -p feilian-cli && install -s target/release/feilian-cli /usr/local/bin/corplink

FROM debian AS runtime
LABEL io.wayloom.corplink.password-file="1"
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libssl3 && rm -rf /var/lib/apt/lists/*
COPY --from=build /usr/local/bin/corplink /usr/local/bin/corplink
COPY LICENSE NOTICE.md /usr/share/doc/corplink/
COPY vendor/boringtun/LICENSE.md vendor/boringtun/FEILIAN.md /usr/share/doc/corplink/vendor/boringtun/
WORKDIR /data
ENTRYPOINT ["/bin/sh", "-c", "umask 077; exec /usr/local/bin/corplink \"$@\"", "corplink"]
CMD ["/data/config.json"]

FROM source AS unit
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    CARGO_PROFILE_TEST_DEBUG=0 cargo test --locked --workspace && \
    CARGO_PROFILE_TEST_DEBUG=0 cargo test --locked -p feilian-tunnel --test identifier --no-default-features

FROM source AS recovery-build
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/src/target \
    CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked -p feilian-cli --no-default-features && \
    CARGO_PROFILE_DEV_DEBUG=0 cargo build --locked -p feilian-testkit && \
    install target/debug/feilian-cli target/debug/feilian-testkit /usr/local/bin/ && \
    CARGO_PROFILE_TEST_DEBUG=0 cargo test --locked -p feilian-tunnel --no-default-features --test gateway \
      --no-run --message-format=json > /tmp/gateway-build.json && \
    bin=$(sed -n 's/.*"executable":"\([^"]*\/gateway-[^"]*\)".*/\1/p' /tmp/gateway-build.json) && \
    install "$bin" /usr/local/bin/feilian-it-tests
FROM debian AS recovery
RUN apt-get update && apt-get install -y --no-install-recommends libssl3 iproute2 wireguard-tools && rm -rf /var/lib/apt/lists/*
COPY --from=recovery-build /usr/local/bin/feilian-cli /usr/local/bin/feilian-testkit /usr/local/bin/feilian-it-tests /usr/local/bin/
COPY tests/gateway.sh /usr/local/bin/feilian-it-gateway
