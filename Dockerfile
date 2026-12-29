# syntax=docker/dockerfile:1

# ---- Build stage ----
FROM rust:bookworm AS builder
WORKDIR /src

# Cache dependency compilation separately from application sources.
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
RUN mkdir -p src \
    && printf 'pub fn placeholder() {}\n' > src/lib.rs \
    && printf 'fn main() {}\n' > src/main.rs \
    && cargo build --release --locked \
    && rm -rf src

COPY src ./src
RUN touch src/main.rs src/lib.rs && cargo build --release --locked && strip target/release/devop-loss

# ---- Runtime stage ----
FROM debian:bookworm-slim AS runtime

LABEL org.opencontainers.image.title="devop-loss" \
      org.opencontainers.image.description="Terminal-first observability and monitoring platform" \
      org.opencontainers.image.licenses="MIT" \
      org.opencontainers.image.source="https://github.com/Erico-MR/devop-loss"

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates gosu \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 devop-loss \
    && useradd --system --uid 10001 --gid 10001 --create-home --home-dir /home/devop-loss --shell /usr/sbin/nologin devop-loss \
    && mkdir -p /home/devop-loss/.config/devop-loss /var/lib/devop-loss \
    && chown -R devop-loss:devop-loss /home/devop-loss /var/lib/devop-loss

COPY --from=builder /src/target/release/devop-loss /usr/local/bin/devop-loss
COPY docker/entrypoint.sh /usr/local/bin/docker-entrypoint.sh
RUN chmod 0755 /usr/local/bin/docker-entrypoint.sh

# The container starts as root only long enough for the entrypoint to detect the
# host Docker socket group and add the devop-loss user to it. It then drops to
# the non-root user and runs devop-loss as PID 1 (TTY-friendly signal handling).
ENV HOME=/home/devop-loss
WORKDIR /home/devop-loss

ENTRYPOINT ["/usr/local/bin/docker-entrypoint.sh"]
CMD []
