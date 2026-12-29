#!/bin/sh
# Join the host Docker socket group, then drop privileges to the non-root user.
# This lets the container read /var/run/docker.sock on any host without DOCKER_GID.
set -eu

APP_USER="devop-loss"
DOCKER_SOCKET="/var/run/docker.sock"
APP_HOME="/home/devop-loss"
STATE_DIR="/var/lib/devop-loss"

if [ "$(id -u)" -eq 0 ]; then
  if [ -S "$DOCKER_SOCKET" ]; then
    gid="$(stat -c '%g' "$DOCKER_SOCKET")"
    group_name="$(getent group "$gid" | cut -d: -f1 || true)"
    if [ -z "$group_name" ]; then
      group_name="docker-socket"
      groupadd --system --gid "$gid" "$group_name"
    fi
    usermod --append --groups "$group_name" "$APP_USER"
  fi
  # `docker compose exec` runs as root by default and can create root-owned
  # files in the home or state directory. Give them back to the app user so
  # later runs can read and write them. Read-only mounts fail and are skipped.
  chown -R --from=0:0 "$APP_USER:$APP_USER" "$APP_HOME" "$STATE_DIR" 2>/dev/null || true
  exec gosu "$APP_USER" devop-loss "$@"
fi

exec devop-loss "$@"
