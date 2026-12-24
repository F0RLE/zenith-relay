#!/bin/bash
set -euo pipefail
umask 077
rollout_dir=/etc/relay/rollout
id=$RELAY_HOSTED_EDGE_ID

fail() { printf 'Relay: %s\n' "$*" >&2; exit 1; }
# shellcheck source=hosted/deploy/rolling/rollout.sh
. /etc/relay/rollout.sh
ops_web_ready() { rollout_web_ready "$1"; }
ops_transfers_ready() { rollout_transfers_ready "$1"; }
ops_inference_ready() {
    # Restoring the request route does not depend on the asynchronous model-check queue.
    if [[ ${RELAY_HOSTED_TEXT_API:-false} == true ]]; then
        local port
        port=$(slot_text_port "$1") &&
            rollout_probe "http://127.0.0.1:$port/health/ready"
    fi
}
ops_route_headers() { rollout_route_headers; }
ops_reload() (
    # docker exec may outlive the calling shell. Serialize at the actual Caddy client.
    exec 8<"$rollout_dir/reload.lock"
    flock -w 75 8 || return
    RELAY_HOSTED_EDGE_ROUTE="$rollout_dir/$1" timeout 70 caddy reload --adapter caddyfile \
        --config /etc/relay/Caddyfile --address "$RELAY_HOSTED_EDGE_ADMIN"
)

if [[ ${1:-} == --reload ]]; then
    [[ $# == 2 && ( $2 == active.caddy || $2 == pending.caddy ) ]] || exit 2
    ops_reload "$2"
    exit
fi
exec 9</etc/relay/install.lock
if [[ ${1:-} == --check ]]; then
    [[ -w $rollout_dir && -r $rollout_dir/reload.lock ]]
    rollout_admin_ready /run/caddy-admin/admin.sock
    exit 0
fi
trap 'exit 0' TERM INT
while true; do
    # No Docker socket: recover ingress and leave container retirement to install.sh.
    if rollout_unfinished && flock -n 9; then
        (rollout_recover) || echo 'Relay: Route recovery will retry.' >&2
        flock -u 9
    fi
    sleep 5
done
