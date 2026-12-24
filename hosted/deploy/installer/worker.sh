#!/usr/bin/env bash
set -euo pipefail
umask 077
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
[[ $EUID == 0 && ( $# == 3 || $# == 4 ) && $(uname -sm) == "Linux x86_64" ]]
[[ $# == 3 || ${4-} =~ ^[0-9.,]{7,2047}$ ]]
origin=$1 node=$2 build=$3
[[ $origin =~ ^https://[a-zA-Z0-9.:-]+$ && $node =~ ^[0-9a-f-]{36}$ && $build =~ ^[0-9a-f]{64}$ ]]
state=/var/lib/relay-worker
unit=/etc/systemd/system/relay-worker.service
account=relay-worker
updater=/etc/systemd/system/relay-worker-update.sh
[[ -d /run/systemd/system && ! -e $unit && ! -L $unit && ! -e $state && ! -L $state ]]
[[ ! -e $updater && ! -L $updater ]]
if id "$account" >/dev/null 2>&1; then echo 'Worker user already exists.' >&2; exit 1; fi
read -r ticket
[[ $ticket =~ ^[0-9a-f]{64}$ ]]
stage=$(mktemp -d)
trap 'rm -f -- "$stage/worker"; rmdir -- "$stage"' EXIT
curl -qfsS --proto '=https' --max-time 90 --max-filesize 67108864 \
    "$origin/api/hosted/v1/worker/linux-amd64" -o "$stage/worker"
echo "$build  $stage/worker" | sha256sum -c -
useradd --system --user-group --home-dir "$state" --shell /usr/sbin/nologin "$account"
install -d -m 0700 -o "$account" -g "$account" "$state"
install -m 0700 -o "$account" -g "$account" "$stage/worker" "$state/worker"
cd "$state"
printf '%s\n' "$ticket" | runuser -u "$account" -- ./worker enroll "$origin" "$node" "${@:4}"
unset ticket
# Both the pre-start updater and the node run unprivileged. The update message
# selects only a digest. No remote URL or shell command is accepted.
cat >"$unit" <<EOF
[Unit]
Description=Relay Worker
After=network-online.target
Wants=network-online.target
[Service]
Type=exec
User=$account
WorkingDirectory=$state
Environment=RELAY_WORKER_ORIGIN=$origin
ExecStartPre=/bin/bash $updater
ExecStart=$state/worker serve
Restart=always
RestartSec=5
UMask=0077
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
PrivateDevices=yes
ReadWritePaths=$state
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
[Install]
WantedBy=multi-user.target
EOF
cat >"$updater" <<'EOF'
set -eu
[[ -f update ]] || exit 0
hash=$(cat update)
[[ $hash =~ ^[0-9a-f]{64}$ ]]
file=$(mktemp ./worker.XXXXXXXX)
trap 'rm -f -- "$file"' EXIT
if curl -qfsS --proto '=https' --max-time 60 --max-filesize 67108864 \
    "$RELAY_WORKER_ORIGIN/api/hosted/v1/worker/linux-amd64" -o "$file" &&
    echo "$hash  $file" | sha256sum -c - &&
    chmod 0700 "$file" && "$file" --help >/dev/null; then
    mv -fT -- "$file" worker
fi
rm -f -- update
EOF
chmod 0644 "$unit" "$updater"
systemctl daemon-reload
systemctl enable --now relay-worker.service
