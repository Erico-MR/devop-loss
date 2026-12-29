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
- **Runtime:** `debian:bookworm-slim` with `ca-certificates`, `gosu`, a dedicated non-root user `devop-loss` (UID/GID 10001), home directory `/home/devop-loss`, and data directory `/var/lib/devop-loss`.
- **Entrypoint:** starts as root only to read the host Docker socket group, adds `devop-loss` to that group, then drops privileges with `gosu` and replaces itself with `devop-loss` as PID 1. Arguments are passed to the `devop-loss` binary. If the container starts with a non-root `--user`, the entrypoint runs the binary as that user. Terminal signals (`SIGTERM`, `SIGINT`) reach the application directly; the TUI handles `Ctrl+C`, `SIGTERM` and restores the terminal on shutdown.

Verify the runtime user:

```bash
docker run --rm --entrypoint gosu devop-loss:dev devop-loss id
# uid=10001(devop-loss) gid=10001(devop-loss) groups=10001(devop-loss)[, socket group]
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

### Observed results (published image `ercdockercr/devop-loss:0.1.1`)

Test run on a Debian/Ubuntu cloud host with `system --output table`:

| Field | Default container | With host flags (below) |
| --- | --- | --- |
| Hostname | container ID (`3a5104546a7d`) | host name (`vmi3809836`) |
| OS | Debian 12 (image) | Ubuntu 26.04 (host `/etc/os-release`) |
| Processes | 6 | 1409 |
| Network | `eth0`, `lo` (container) | host interfaces (`docker0`, `veth*`, `br-*`, ...) |
| Filesystems | `overlay` root + `/etc/hosts`, `/etc/hostname`, `/etc/resolv.conf` binds | `/hostfs` (host root) + host partitions |
| CPU / RAM / uptime / load | host values (procfs not isolated by default) | host values |

devop-loss detects the container (`.dockerenv`, `/.containerenv`, `container`
environment variable or container runtime cgroup markers). When detected, the
`system` table prints `Scope : container (...)`, the TUI Overview/System panels
show a `[container]` tag and a hint, and `system --output json` sets
`"host": { ..., "in_container": true }`. Use it to avoid reading container-scoped
values as host values.

### Host data options

1. **Mount host paths and share namespaces (Linux hosts).** Example that produced
   the right-hand column above:

   ```bash
   docker run --rm --pid=host --network=host --uts=host \
     -v /:/hostfs:ro \
     -v /etc/os-release:/etc/os-release:ro \
     ercdockercr/devop-loss:latest system --output table
   ```

   In `docker-compose.yml`, uncomment `pid: host` and `network_mode: host`, and add
   the host mounts (`- /:/hostfs:ro`, `- /etc/os-release:/etc/os-release:ro`) under
   the `devop-loss` service volumes. Sharing host namespaces lowers isolation;
   use it only when you deliberately want host-level monitoring.
2. **Query Prometheus/node-exporter (preferred).** Prometheus scrapes a
   node-exporter that runs on the host (the Compose stack exposes
   `http://prometheus:9090`). Set the datasource in the mounted config, or mount
   a writable config directory and run
   `devop-loss connect --url http://prometheus:9090 --name prometheus` inside
   the container. This keeps the container isolated and gives host-level
   metrics through the datasource and dashboards. Note: the bundled
   `node-exporter` service exposes the metrics of its own container namespace;
   to monitor the host, run node-exporter on the host (for example
   `docker run --net=host --pid=host -v /:/hostfs:ro prom/node-exporter
   --path.rootfs=/hostfs`) and point Prometheus at it. Full steps for your own
   Prometheus and node_exporter with Docker or npm are in
   [observability operations](observability.md#use-your-own-prometheus-npm-or-docker).

### Opt-in host namespace sharing (Linux hosts)

To monitor the Linux host from a container, share the required namespaces explicitly:

```bash
docker run --rm -it \
  --pid=host \
  --network=host \
  devop-loss:dev system
```

With `--pid=host --network=host --uts=host`, the process list, network interfaces and
hostname come from the host namespace; add `-v /:/hostfs:ro` and
`-v /etc/os-release:/etc/os-release:ro` to see host filesystems and the host OS
release. Without the mount namespace, filesystems still reflect the container mount
namespace; mounting `/proc` or `/sys` read-only does not change `sysinfo` mount
listings unless the matching mount namespace is shared (for example `--privileged`
or `--pid=host` alone is not enough).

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

The image entrypoint handles the socket group automatically. At start it reads
the group of `/var/run/docker.sock` inside the container, adds the `devop-loss`
user to that group (creating a group for the host GID when it does not exist),
then drops root privileges and runs `devop-loss`. No `.env`, `DOCKER_GID` value
or `group_add` is needed, on Linux hosts or Docker Desktop. If the socket is not
mounted, the entrypoint skips this step and Docker monitoring shows
`UNAVAILABLE`.

Manual run:

```bash
docker run --rm -it \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  devop-loss:dev
```

Verify Docker monitoring:

```bash
docker run --rm \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  devop-loss:dev docker --output table
docker run --rm \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  devop-loss:dev docker --logs <container>
```

When you override the entrypoint or start with `--user` (for example
`docker compose exec -u devop-loss ...`), the group setup is skipped; use
`--group-add` with the host socket group, or run as root.

`docker compose exec` runs as root by default because the container starts as
root before the entrypoint drops privileges. A command run that way can create
root-owned files in `/home/devop-loss` (for example `config.yaml`), and those
files can block later runs as `devop-loss`. The entrypoint fixes this on every
start: it gives root-owned files in `/home/devop-loss` and `/var/lib/devop-loss`
back to `devop-loss` before it drops privileges. Read-only mounts are skipped.
To avoid the issue, use `docker compose run --rm devop-loss` or
`docker compose exec -u devop-loss devop-loss devop-loss`.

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

Published images are available on Docker Hub as `ercdockercr/devop-loss`, with tags `latest` and the release version (for example `0.1.2`), built and pushed for `linux/amd64` by the release workflow.
