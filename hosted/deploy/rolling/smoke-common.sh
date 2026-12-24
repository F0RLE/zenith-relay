#!/bin/bash
# Disposable Linux CI fixtures use the same owner cookie before and after the switch.
# shellcheck disable=SC2154

setup_log() {
    sed -E '/^[a-f0-9]{64}$/d; s/(#owner-setup=)[a-f0-9]{64}/\1[redacted]/g' "$1"
}

setup_code_from_link() {
    local prefix="$origin/admin/login?setup=owner#owner-setup=" line
    while IFS= read -r line; do
        if [[ $line == "$prefix"* && ${line#"$prefix"} =~ ^[a-f0-9]{64}$ ]]; then
            printf '%s' "${line#"$prefix"}"
            return
        fi
    done < "$1"
    return 1
}

await_setup_link() {
    local log=$1
    for ((i=0; i<150; i++)); do
        if setup_code_from_link "$log" >/dev/null; then return 0; fi
        kill -0 "$installer_pid" || return 1
        sleep 1
    done
    echo 'First-owner setup did not issue a private link.' >&2
    return 1
}

finish_setup() {
    local log=$1
    await_setup_link "$log"
    setup_code_from_link "$log" > "$fixture/setup.code"
    openssl s_client -servername "$domain" -connect 127.0.0.1:443 </dev/null 2>/dev/null |
        openssl x509 -out "$fixture/leaf.crt"
    NO_PROXY="${NO_PROXY:-},$domain" bun "$repo/hosted/web/tests/integration/installer-owner.mjs" \
        "$origin" "$fixture/setup.code" "$fixture/leaf.crt" "$fixture"
    wait "$installer_pid"
    installer_pid=
    : > "$log"
    rm -- "$fixture/setup.code"
}

status() { "${https[@]}" --output /dev/null --write-out '%{http_code}' "$@"; }
owner_read() { "${https[@]}" --fail --cookie "$fixture/owner.cookies" "$origin/api/hosted/v1/admin/overview"; }
active_slot() {
    "${https[@]}" --fail -o /dev/null -D - "$origin/api/hosted/v1/public/config" |
        awk 'tolower($1)=="x-relay-slot:" {sub(/\r$/,"",$2); print $2}'
}

wait_for_fixture() {
    local end=$((SECONDS + $1))
    shift
    until "$@"; do
        ((SECONDS < end)) || return 1
        sleep .1
    done
}

slot_is() { [[ $(active_slot 2>/dev/null) == "$1" ]]; }

promoted_on_disk() {
    local dir=$1 slot=$2 marker
    [[ -f $dir/revert.caddy && ! -f $dir/pending.caddy ]] &&
        IFS= read -r marker < "$dir/active.caddy" &&
        [[ $marker == "# relay-rollout-v1 $slot "* ]]
}

await_promotion() {
    # Promotion also includes the schema check, service startup and proxy probes.
    wait_for_fixture 150 promoted_on_disk "$@" ||
        { echo 'The candidate did not reach the promotion checkpoint.' >&2; return 1; }
}

route_recovered() {
    [[ ! -e $1/revert.caddy && ! -e $1/pending.caddy ]] && slot_is "$2"
}

observe_start() {
    owner_read > "$fixture/owner.before"
    : > "$fixture/observe"
    (
        while [[ -f $fixture/observe ]]; do
            owner_read > /dev/null
            "${https[@]}" --fail "$origin/docs" > /dev/null
            sleep .1
        done
    ) &
    observer_pid=$!
}

observe_stop() {
    rm -- "$fixture/observe"
    wait "$observer_pid"
    observer_pid=
    owner_read > "$fixture/owner.after"
}

owner_logout() {
    python3 -c '
import json, sys
before, after = (json.load(open(file))["data"]["csrf_token"] for file in sys.argv[1:])
assert before == after
print("X-Relay-CSRF:", after)
' "$fixture/owner.before" "$fixture/owner.after" > "$fixture/logout.headers"
    [[ $(status -X POST --cookie "$fixture/owner.cookies" -H "Origin: $origin" \
        -H "@$fixture/logout.headers" "$origin/api/hosted/v1/auth/admin/logout") == 200 ]]
    [[ $(status --cookie "$fixture/owner.cookies" "$origin/api/hosted/v1/admin/overview") == 401 ]]
}
