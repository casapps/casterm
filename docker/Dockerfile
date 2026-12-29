ARG PROJECT_ORG
ARG PROJECT_NAME

FROM --platform=$BUILDPLATFORM casjaysdev/rust:latest AS builder

ARG PROJECT_ORG
ARG PROJECT_NAME
ARG RUST_TARGET
ARG TARGETARCH
ARG VERSION=devel
ARG COMMIT_ID
ARG BUILD_EPOCH

WORKDIR /app
ENV VERSION=${VERSION}
ENV COMMIT_ID=${COMMIT_ID}
ENV BUILD_EPOCH=${BUILD_EPOCH}

COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY IDEA.md askama.toml ./
COPY .cargo ./.cargo
COPY src ./src
COPY xtask ./xtask
COPY build.rs ./
COPY assets ./assets

RUN set -eu; \
    target="${RUST_TARGET:-}"; \
    if [ -z "$target" ]; then \
        case "$TARGETARCH" in \
            amd64) target=x86_64-unknown-linux-musl ;; \
            arm64) target=aarch64-unknown-linux-musl ;; \
            *) echo "unsupported Docker target architecture: $TARGETARCH" >&2; exit 64 ;; \
        esac; \
    fi; \
    if [ "$target" = aarch64-unknown-linux-musl ]; then \
        cargo --config .cargo/release-paths.toml zigbuild --release --target "$target" --bin "${PROJECT_NAME}"; \
    else \
        cargo --config .cargo/release-paths.toml build --release --target "$target" --bin "${PROJECT_NAME}"; \
    fi && install -m 0755 "target/$target/release/${PROJECT_NAME}" "/usr/local/bin/${PROJECT_NAME}"

FROM alpine:latest

ARG PROJECT_ORG
ARG PROJECT_NAME

ENV PROJECT_NAME=${PROJECT_NAME} \
    CONFIG_DIR=/config/${PROJECT_NAME} \
    DATA_DIR=/data/${PROJECT_NAME} \
    DATABASE_DIR=/data/db/sqlite \
    CACHE_DIR=/data/${PROJECT_NAME}/cache \
    LOG_DIR=/data/log/${PROJECT_NAME}

RUN apk upgrade --no-cache && \
    apk add --no-cache git curl bash tini tzdata ca-certificates

COPY --from=builder "/usr/local/bin/${PROJECT_NAME}" "/usr/local/bin/${PROJECT_NAME}"
COPY docker/rootfs/ /

RUN chmod 0755 /usr/local/bin/entrypoint.sh

STOPSIGNAL SIGRTMIN+3

EXPOSE 80

HEALTHCHECK --start-period=10m --interval=5m --timeout=15s --retries=3 \
    CMD /usr/local/bin/$PROJECT_NAME --server system --status

ENTRYPOINT ["tini", "-p", "SIGTERM", "--", "/usr/local/bin/entrypoint.sh"]
CMD ["/bin/sh", "-c", "exec \"/usr/local/bin/$PROJECT_NAME\" --server system"]
