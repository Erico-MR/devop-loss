# Docker operations

## Build and smoke test

```bash
docker build -t devop-loss:dev .
docker run --rm devop-loss:dev version
docker run --rm devop-loss:dev system
docker run --rm devop-loss:dev system --output json
docker run --rm devop-loss:dev doctor
```

The image is a multi-stage build:

- **Builder:** `rust:bookworm` with the pinned toolchain from `rust-toolchain.toml`, dependency layer caching, release build with LTO/strip.
- **Runtime:** `debian:bookworm-slim` with `ca-certificates`, a dedicated non-root user `devop-loss` (UID/GID 10001), home directory `/home/devop-loss`, and data directory `/var/lib/devop-loss`.
- **Entrypoint:** `devop-loss` as PID 1 so terminal signals (`SIGTERM`, `SIGINT`) reach the application directly. The TUI handles `Ctrl+C`, `SIGTERM` and restores the terminal on shutdown.

Verify the runtime user:

```bash
docker run --rm --entrypoint id devop-loss:dev
# uid=10001(devop-loss) gid=10001(devop-loss) groups=10001(devop-loss)
```

## Interactive terminal usage

```bash
docker run --rm -it devop-loss:dev
```

The TUI requires a TTY. With Docker Desktop on Windows from Git Bash, use `winpty docker run --rm -it devop-loss:dev` if Docker reports that stdin is not a terminal.

## Configuration and data

Mount a configuration file read-only:

```bash
docker run --rm -it \
  -v "$HOME/.config/devop-loss/config.yaml:/home/devop-loss/.config/devop-loss/config.yaml:ro" \
  devop-loss:dev
```

Environment overrides work as on the host, for example
`-e DEVOP_LOSS_REFRESH_INTERVAL=5s -e DEVOP_LOSS_THEME=light`.

The TUI writes logs to `/home/devop-loss/.local/share/devop-loss/devop-loss.log`
inside the container (or the mounted home directory).

## What the container can and cannot see

A container has its own namespaces by default. With default flags,
`devop-loss system` inside the container reports **container-scoped** data:

- processes visible in the container PID namespace (including the container's own process)
- network interfaces of the container network namespace
- filesystem mounts of the container (often `overlay` and bind-mounted files)
- CPU and memory counters exported by the kernel for the container's cgroup/namespace view

It does **not** automatically report all host processes, host network interfaces or
host disks. On Microsoft Windows and Docker Desktop, containers run on a Linux VM;
even with host namespace flags, the "host" seen from the container is that Linux
VM, not the Windows host.

### Opt-in host namespace sharing (Linux hosts)

To monitor the Linux host from a container, share the required namespaces explicitly:

```bash
docker run --rm -it \
  --pid=host \
  --network=host \
  devop-loss:dev system
```

With `--pid=host --network=host`, the process list and network interfaces come from
the host namespace (in a local Docker Desktop test this increased reported processes
from ~10 to ~159 and exposed the host bridge interfaces). Filesystems still reflect
the container mount namespace; mounting `/proc` or `/sys` read-only does not change
`sysinfo` mount listings unless the matching mount namespace is shared.

Sharing host namespaces reduces isolation and exposes host information. Use it only
when you deliberately want host-level monitoring, and never add privileges that are
not required. `--privileged` is not needed for the commands above and is not
recommended.

### Docker socket (Docker monitoring)

The Docker collector is enabled by default and talks to the Docker Engine API
through `/var/run/docker.sock` (or `DOCKER_HOST` when the default path is
configured). The included `docker-compose.yml` wires the socket by default:

```bash
docker compose up -d
```

On Linux hosts, set the socket group so the non-root container user can read
the socket:

```bash
DOCKER_GID=$(stat -c '%g' /var/run/docker.sock) docker compose up -d
```

Docker Desktop's socket inside the Linux VM is `root:root` (group 0), which is
the default in `docker-compose.yml`. Manual run:

```bash
docker run --rm -it \
  --group-add "${DOCKER_GID:-0}" \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  devop-loss:dev
```

Verify Docker monitoring:

```bash
docker run --rm --group-add "${DOCKER_GID:-0}" \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  devop-loss:dev docker --output table
docker run --rm --group-add "${DOCKER_GID:-0}" \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  devop-loss:dev docker --logs <container>
```

In the TUI, press `5` for the Docker view: the container table is on the left
and a live log pane for the selected container is on the right (last 200 lines,
refreshed every second, `stdout` plain and `stderr` prefixed with `! `). Press
`Tab` to focus the log pane, `Up`/`Down`/`PageUp`/`PageDown`/`Home`/`End` to
scroll, `Esc` to return to the table. `Enter` opens container details and
on-demand logs, `/` filters containers and `r` in the detail overlay reloads
logs. Container inspect and stats run in a bounded parallel pool, so a host
with many containers stays fast.

**Test Prometheus stack with compose:** `docker-compose.yml` also starts
`prometheus` (`http://127.0.0.1:9090`), `node-exporter` (`http://127.0.0.1:9100/metrics`)
and mounts `docker/devop-loss/config.yaml` into the `devop-loss` container. The
config declares the default datasource `prometheus` and the direct exporter
`node-exporter`. Adding `managed_by_datasource: prometheus` to an exporter blocks
direct scraping unless `--direct` is used. See
[observability operations](observability.md#test-with-docker-compose).

**Security warning:** access to the Docker socket can grant effective host-level
control. Mounting it `:ro` does not make the Docker API read-only; devop-loss
itself only sends HTTP GET requests (containers, inspect, stats, logs). Grant
only the socket group, do not expose the socket to untrusted users or containers,
and disable Docker monitoring when it is not wanted:

```yaml
collectors:
  docker:
    enabled: false
```

or `DEVOP_LOSS_DOCKER_ENABLED=false`. Override the endpoint with
`collectors.docker.socket` or `DEVOP_LOSS_DOCKER_SOCKET` (`unix://`, `npipe://`,
`//./pipe/...`, `tcp://host:port` or `http://host:port`; HTTPS/TLS endpoints are
not supported in this build). Missing daemon, missing socket and permission
errors are reported as `UNAVAILABLE` with an actionable message; the rest of the
application keeps running.

## Multi-architecture images

The Dockerfile is architecture-neutral and builds for both `linux/amd64` and
`linux/arm64` with Buildx:

```bash
docker buildx build --platform linux/amd64,linux/arm64 -t devop-loss:dev .
```

Published images are available on Docker Hub as `ercdockercr/devop-loss`, with tags `latest` and the release version (for example `0.1.0`), built and pushed for `linux/amd64` by the release workflow.
