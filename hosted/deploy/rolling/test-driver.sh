#!/bin/bash
set -euo pipefail
umask 077
fail() { printf 'Relay: %s\n' "$*" >&2; exit 1; }
rollout_dir=$PWD
if [[ ${OS:-} == Windows_NT ]]; then rollout_dir=$(pwd -W); fi
edge_files="$rollout_dir/files"
id=rolling-fixture

# shellcheck source=hosted/deploy/rolling/rollout.sh
. "$(dirname -- "$0")/rollout.sh"
cd -- "$rollout_dir"
if [[ ${OS:-} == Windows_NT ]]; then
    sync() { :; } # Git Bash cannot sync a Windows filesystem by mount.
else
    exec 9>install.lock
    flock -n 9 || exit 75
fi
probe_port=$TEST_PROBE_PORT
slot_ports() {
    case $1 in
        blue) web_port=$TEST_BLUE_WEB transfer_port=$TEST_BLUE_TRANSFER ;;
        green) web_port=$TEST_GREEN_WEB transfer_port=$TEST_GREEN_TRANSFER ;;
        *) return 1 ;;
    esac
}
ops_assets() {
    mkdir -- "$2/assets" &&
        printf '%s\n' "$1" > "$2/assets/shared.js" &&
        cp -- "$2/assets/shared.js" "$2/assets/$1.js"
}
ops_headers() { curl --disable --noproxy '*' --silent -o /dev/null -D - \
    --resolve "localhost:$TEST_EDGE_PORT:127.0.0.1" \
    "http://localhost:$TEST_EDGE_PORT/api/hosted/v1/public/config"; }
ops_route_headers() { rollout_route_headers; }
ops_reload() {
    RELAY_HOSTED_EDGE_ROUTE="$rollout_dir/$1" "$TEST_CADDY" reload --adapter caddyfile \
        --config "$TEST_CADDYFILE" --address "$RELAY_HOSTED_EDGE_ADMIN"
}
ops_check() { [[ $1 != "$TEST_UNSUPPORTED" ]]; }
ops_start() {
    printf 'start %s %s\n' "$1" "$2" >> operations
    printf '%s\n' "$2" > "release-$1"
}
ops_matches() { [[ -f release-$1 && $(< "release-$1") == "$2" ]]; }
ops_web_ready() {
    local phase
    if [[ $1 == "${TEST_FLAP_SLOT:-}" ]] && rollout_has revert.caddy; then
        if rollout_has pending.caddy; then phase=switch
        elif ! cmp -s active.caddy revert.caddy; then phase=promoted
        else phase=prepare; fi
        if [[ $phase == "${TEST_FLAP_PHASE:-}" ]]; then
            : > "$rollout_dir/failed-$phase"
            return 1
        fi
        if [[ $phase == "${TEST_PAUSE_PHASE:-}" ]]; then
            : > "$rollout_dir/paused-$phase"
            sleep 2
        fi
    fi
    rollout_web_ready "$1"
}
ops_transfers_ready() { rollout_transfers_ready "$1"; }
ops_inference_port() {
    if [[ $1 == green ]]; then printf '%s\n' "$TEST_GREEN_TEXT"; fi
}
ops_inference_ready() {
    [[ $1 != green ]] || rollout_probe "http://127.0.0.1:$TEST_GREEN_TEXT/health/ready"
}
ops_stop() {
    printf 'stop %s\n' "$1" >> operations
    rm -f -- "release-$1"
}
ops_gc() { :; }
ops_recovery_ready() { [[ ${TEST_RECOVERY_OFFLINE:-} != 1 ]]; }

case $1 in
    init) rollout_init "$2" ;;
    update) rollout_change update "$2" ;;
    rollback) rollout_change rollback ;;
    recover) rollout_recover && rollout_retire ;;
    admin-ready) rollout_admin_ready "${RELAY_HOSTED_EDGE_ADMIN#unix/}" ;;
    status) rollout_status ;;
    *) exit 2 ;;
esac
