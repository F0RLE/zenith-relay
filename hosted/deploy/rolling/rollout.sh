#!/bin/bash
# Shared by the installed native and Compose commands. Call under the install lock.
# shellcheck disable=SC2154

wait_for() {
    local end=$((SECONDS + $1))
    shift
    until "$@"; do
        ((SECONDS < end)) || return 1
        sleep 1
    done
}

other_slot() {
    case $1 in blue) echo green ;; green) echo blue ;; *) return 1 ;; esac
}

slot_ports() {
    case $1 in
        blue) web_port=1443 transfer_port=1445 ;;
        green)
            web_port=1449 transfer_port=1447
            if [[ ${layout:-2} == 1 ]]; then web_port=1446; fi ;;
        *) return 1 ;;
    esac
}

slot_text_port() {
    case $1 in blue) echo 1444 ;; green) echo 1446 ;; *) return 1 ;; esac
}

rollout_read() {
    local marker
    local file="$rollout_dir/${1:-active.caddy}"
    if ! { [[ -f $file && ! -L $file ]] &&
        IFS= read -r marker < "$file" &&
        [[ $marker =~ ^'# relay-rollout-v1 '(blue|green)' '([a-f0-9]{64})' '(-|[a-f0-9]{64})$ ]]; }; then
        fail 'Invalid Relay rollout state. Active services were not changed.'
    fi
    active=${BASH_REMATCH[1]} current=${BASH_REMATCH[2]} previous=${BASH_REMATCH[3]}
    [[ $current != "$previous" ]] || fail 'Invalid previous release.'
}

rollout_assets() {
    local ref=$1 stage
    [[ $ref =~ ^[a-f0-9]{64}$ ]] || return 1
    if [[ -d $rollout_dir/files/$ref && ! -L $rollout_dir/files/$ref ]]; then return 0; fi
    stage=$(mktemp -d "$rollout_dir/.assets.XXXXXXXX") || return
    if ! (ops_assets "$ref" "$stage" &&
        [[ -d $stage/assets && ! -L $stage/assets ]] &&
        [[ -z $(find "$stage" ! -type f ! -type d -print -quit) ]] &&
        chmod -R u=rwX,go=rX -- "$stage" &&
        mv -T -- "$stage" "$rollout_dir/files/$ref" &&
        sync -f "$rollout_dir"); then
        rm -rf -- "$stage"
        return 1
    fi
}

rollout_render() {
    local slot=$1 ref=$2 prior=$3 file=$4 temp fallback web_port transfer_port text_port text_proxy= text_metrics=
    slot_ports "$slot" || return
    if declare -F ops_inference_port >/dev/null; then
        text_port=$(ops_inference_port "$slot" "$ref") || return
        if [[ -n $text_port ]]; then
            [[ $text_port =~ ^[1-9][0-9]{0,4}$ ]] && ((text_port<=65535)) || return 1
            text_proxy=$(cat <<EOF
	reverse_proxy @text_backend 127.0.0.1:$text_port {
		lb_retries 0
		transport http {
			compression off
		}
		header_up -Cookie
		header_up -X-Relay-CSRF
		header_down -Set-Cookie
	}
EOF
            ) || return
            text_metrics=$(cat <<EOF
			handle /text/metrics {
				rewrite * /metrics
				reverse_proxy 127.0.0.1:$text_port {
					header_up Host 127.0.0.1:$text_port
					header_up -Cookie
					header_up -Authorization
				}
			}
EOF
            ) || return
        fi
    fi
    fallback=$prior
    [[ $fallback != - ]] || fallback=$ref
    temp=$(mktemp "$rollout_dir/.routes.XXXXXXXX") || return
    if ! (cat <<EOF
# relay-rollout-v1 $slot $ref $prior
(relay-intake) {
	reverse_proxy @intake 127.0.0.1:$transfer_port {
		header_up -Cookie
		header_up -X-Relay-CSRF
	}
}
(relay-copy) {
	reverse_proxy @copy_status 127.0.0.1:$transfer_port
	reverse_proxy @copy_commit 127.0.0.1:$transfer_port {
		lb_retries 0
	}
}
(relay-inference) {
$text_proxy
}
(relay-route-marker) {
	header /api/hosted/v1/public/config X-Relay-Installation "{\$RELAY_HOSTED_EDGE_ID}"
	header /api/hosted/v1/public/config X-Relay-Slot $slot
}
(relay-private-probes) {
	route {
		@route method GET
		handle @route {
			handle /route {
				header X-Relay-Installation "{\$RELAY_HOSTED_EDGE_ID}"
				header X-Relay-Slot $slot
				respond 200
			}
			handle /control/metrics {
				rewrite * /metrics
				reverse_proxy 127.0.0.1:$web_port {
					header_up Host 127.0.0.1:$web_port
					header_up -Cookie
					header_up -Authorization
				}
			}
			handle /transfers/metrics {
				rewrite * /metrics
				reverse_proxy 127.0.0.1:$transfer_port {
					header_up Host 127.0.0.1:$transfer_port
					header_up -Cookie
					header_up -Authorization
				}
			}
$text_metrics
		}
		respond 404
	}
}
(relay-control) {
	@static path /assets/* /fonts/*
	route @static {
		header {
			Cache-Control no-store
			X-Content-Type-Options nosniff
			Referrer-Policy no-referrer
			Content-Security-Policy "default-src 'none'; frame-ancestors 'none'"
		}
		@current_file file {
			root "$edge_files/$ref"
			try_files {path}
		}
		file_server @current_file {
			root "$edge_files/$ref"
		}
		file_server {
			root "$edge_files/$fallback"
		}
	}
	reverse_proxy @control 127.0.0.1:$web_port
}
EOF
    ) > "$temp" || ! chmod 0644 "$temp" || ! mv -T -- "$temp" "$rollout_dir/$file" ||
        ! sync -f "$rollout_dir"; then
        rm -f -- "$temp"
        return 1
    fi
}

rollout_init() {
    local ref=$1
    install -d -m 0755 -- "$rollout_dir" "$rollout_dir/files"
    if [[ ! -e $rollout_dir/active.caddy && ! -L $rollout_dir/active.caddy ]]; then
        rollout_assets "$ref" || fail 'Cannot stage website assets.'
        rollout_render blue "$ref" - active.caddy || fail 'Cannot initialize routing.'
    fi
    rollout_read
}

rollout_reload_lock() {
    local lock="$rollout_dir/reload.lock"
    if ! rollout_has reload.lock; then
        (umask 022; set -o noclobber; : > "$lock") || return
    fi
    [[ -f $lock && ! -L $lock ]]
}

rollout_headers() {
    local slot=$1 headers
    shift
    headers=$("$@") || return
    awk -v id="$id" -v slot="$slot" '
        {sub(/\r$/, "")}
        /^HTTP\// {ok=($2==200); installation=0; selected=0}
        tolower($1)=="x-relay-installation:" && $2==id { installation++ }
        tolower($1)=="x-relay-slot:" && $2==slot { selected++ }
        END {exit !(installation==1 && selected==1 && ok)}
    ' <<< "$headers"
}

rollout_public() { rollout_headers "$1" ops_headers; }
rollout_routed() { rollout_headers "$1" ops_route_headers; }

rollout_probe() {
    local -a probe=(curl --disable --noproxy '*' --silent --fail --max-time 3 --output /dev/null)
    "${probe[@]}" "$@"
}

rollout_admin_ready() {
    # Caddy 2.6 requires an empty Host on Unix sockets.
    [[ -S $1 ]] && rollout_probe --unix-socket "$1" --header 'Host;' http://localhost/config/
}

rollout_route_headers() {
    rollout_probe -D - "http://127.0.0.1:${probe_port:-1450}/route"
}

rollout_web_ready() {
    local web_port transfer_port
    slot_ports "$1" || return
    rollout_probe "http://127.0.0.1:$web_port/health/ready" &&
        rollout_probe "http://127.0.0.1:$web_port/docs"
}

rollout_transfers_ready() {
    local web_port transfer_port
    slot_ports "$1" || return
    rollout_probe "http://127.0.0.1:$transfer_port/health/ready"
}

ops_ready() {
    ops_web_ready "$1" && ops_transfers_ready "$1" &&
        { ! declare -F ops_inference_ready >/dev/null || ops_inference_ready "$1"; }
}

rollout_atomic_file() {
    local source=$1 dest=$2 mode=${3:-0644} temp dir=${2%/*}
    [[ -f $source && ! -L $source ]] || return 1
    temp=$(mktemp "$dir/.relay-file.XXXXXXXX") || return
    if ! (cat -- "$source" > "$temp" && chmod "$mode" "$temp" &&
        sync "$temp" && mv -T -- "$temp" "$dest" && sync -f "$dir"); then
        rm -f -- "$temp"
        return 1
    fi
}

rollout_copy() { rollout_atomic_file "$rollout_dir/$1" "$rollout_dir/$2"; }

rollout_discard_checkpoint() {
    local path=$1 parent=${1%/*} retired
    retired=$(mktemp -d "$parent/.finished-maintenance.XXXXXXXX") &&
        mv -T -- "$path" "$retired" && sync -f "$parent" &&
        rm -r -- "$retired"
}

rollout_assert_regular() {
    local file
    for file in "$@"; do
        [[ -f $file && ! -L $file ]] || return
    done
}

rollout_has() { [[ -e $rollout_dir/$1 || -L $rollout_dir/$1 ]]; }
rollout_unfinished() { rollout_has revert.caddy || rollout_has pending.caddy; }

rollout_confirm() {
    local slot=$1 i
    for ((i=0; i<3; i++)); do
        wait_for 5 rollout_healthy "$slot" || return 1
        if ((i < 2)); then sleep 1; fi
    done
}

# active.caddy is the boot route, pending.caddy gates browser cookies, and
# revert.caddy survives promotion until the promoted route passes its last probe.
rollout_recover() {
    local reloaded=false drain=false
    rollout_unfinished || return 0
    if rollout_has pending.caddy ||
        { rollout_has revert.caddy && ! cmp -s "$rollout_dir/active.caddy" "$rollout_dir/revert.caddy"; }; then
        reloaded=true
    fi
    if ! rollout_has revert.caddy; then
        # Layout 1 may have left just a pending route.
        rollout_read
        rollout_copy active.caddy revert.caddy || return
    fi
    rollout_read revert.caddy
    wait_for 15 ops_ready "$active" ||
        { echo 'Relay: The saved slot is not ready. Kept both slots.' >&2; return 1; }
    if $reloaded && ! rollout_routed "$active"; then drain=true; fi
    # Fence cookie issuance on the abandoned slot before changing live ingress.
    rollout_copy revert.caddy pending.caddy &&
        rollout_copy revert.caddy active.caddy &&
        { { ! $reloaded && rollout_routed "$active"; } || ops_reload active.caddy; } &&
        wait_for 15 rollout_recovered "$active" &&
        { ! $drain || sleep 5; } &&
        rm -- "$rollout_dir/pending.caddy" && sync -f "$rollout_dir" &&
        rollout_commit || return 1
    printf 'Restored routing to %s (%s).\n' "$active" "$current"
}

rollout_recovered() { rollout_routed "$1" && ops_ready "$1"; }

rollout_healthy() { rollout_public "$1" && rollout_recovered "$1"; }

rollout_commit() {
    mv -T -- "$rollout_dir/revert.caddy" "$rollout_dir/retire.caddy" &&
        sync -f "$rollout_dir"
}

rollout_retire() {
    rollout_has retire.caddy || return 0
    rollout_read
    rollout_recovered "$active" &&
        ops_stop "$(other_slot "$active")" &&
        rm -- "$rollout_dir/retire.caddy" && sync -f "$rollout_dir" &&
        rollout_gc
}

rollout_settle() { rollout_recover && rollout_retire; }

rollout_align() {
    rollout_read
    rollout_routed "$active" ||
        { ops_reload active.caddy && wait_for 15 rollout_routed "$active"; }
}

rollout_gc() {
    local path ref
    for path in "$rollout_dir/files/"*; do
        ref=${path##*/}
        if [[ $ref =~ ^[a-f0-9]{64}$ && $ref != "$current" && $ref != "$previous" ]]; then
            rm -rf -- "$path" || return
        fi
    done
    ops_gc
}

rollout_abort_candidate() {
    local slot=$1
    if ops_stop "$slot" && rm -- "$rollout_dir/revert.caddy" &&
        sync -f "$rollout_dir" && rollout_gc; then
        fail 'Candidate did not become ready. Active release was not changed.'
    fi
    fail 'Candidate did not become ready. Inactive slot cleanup is pending.'
}

rollout_change() {
    local action=$1 ref=${2:-} idle
    rollout_recover || fail 'Cannot finish route recovery. Kept both slots.'
    rollout_align || fail 'Cannot identify the active route. Kept both slots.'
    if [[ $action == rollback ]]; then
        ref=$previous
        [[ $ref != - ]] || fail 'No previous release to roll back to.'
    fi
    [[ $ref =~ ^[a-f0-9]{64}$ ]] || fail 'Invalid release reference.'
    idle=$(other_slot "$active")
    if [[ $ref == "$current" ]]; then
        rollout_healthy "$active" ||
            fail 'The active release is not ready. Use rollback if available.'
        ops_stop "$idle" || fail 'Cannot retire the unused slot.'
        rm -f -- "$rollout_dir/retire.caddy"
        rollout_gc
        printf 'Relay is already on %s (%s).\n' "$active" "$current"
        return
    fi

    if rollout_has retire.caddy && ! rollout_recovered "$active" && [[ $ref != "$previous" ]]; then
        fail 'The active slot is not ready. Use rollback before staging a different release.'
    fi
    if ! ops_check "$ref"; then
        rollout_gc
        fail 'Candidate preflight failed. Active release was not changed.'
    fi
    rollout_assets "$ref" || fail 'Cannot stage candidate assets. Active release was not changed.'
    rollout_copy active.caddy revert.caddy || fail 'Cannot save the current route.'
    local reused=false
    if ops_matches "$idle" "$ref"; then
        reused=true
    else
        ops_stop "$idle" || fail 'Cannot stop the inactive slot.'
    fi
    printf 'Starting the candidate in %s...\n' "$idle"
    if ! ops_start "$idle" "$ref" || ! wait_for 45 ops_ready "$idle"; then
        if $reused && ! rollout_recovered "$active"; then
            rm -- "$rollout_dir/revert.caddy" && sync -f "$rollout_dir"
            fail 'Candidate did not become ready. Kept both slots for diagnosis.'
        fi
        rollout_abort_candidate "$idle"
    fi
    rollout_render "$idle" "$ref" "$current" pending.caddy ||
        rollout_failed 'Cannot record the candidate route.'

    printf 'Switching new requests to %s...\n' "$idle"
    if ! ops_reload pending.caddy || ! wait_for 15 rollout_public "$idle" ||
        ! rollout_confirm "$idle" ||
        ! mv -T -- "$rollout_dir/pending.caddy" "$rollout_dir/active.caddy" ||
        ! sync -f "$rollout_dir" ||
        ! rollout_align || ! rollout_confirm "$idle"; then
        rollout_failed 'Candidate route failed.'
    fi
    rollout_commit || fail 'Cannot finish recording the switch. Kept both slots.'
    rollout_retire || fail 'New release selected; inactive slot still needs retirement.'
    printf 'Relay is serving on %s (%s). Previous release: %s.\n' "$active" "$current" "$previous"
}

rollout_failed() {
    if rollout_settle; then
        fail "$1 Restored the previous route."
    fi
    fail "$1 Recovery or retirement is pending. Kept the selected slot."
}

rollout_status() {
    rollout_read
    printf 'Active: %s (%s)\nPrevious release: %s\n' "$active" "$current" "$previous"
    local status=0
    if rollout_unfinished; then echo 'Route recovery pending.'; status=1; fi
    if rollout_has retire.caddy; then echo 'Inactive slot retirement pending.'; fi
    if rollout_public "$active" && rollout_routed "$active"; then echo 'HTTPS route: ready'
    else echo 'HTTPS route: not ready'; status=1; fi
    if ops_web_ready "$active"; then echo 'Website: ready'
    else echo 'Website: not ready'; status=1; fi
    if ops_transfers_ready "$active"; then echo 'Transfers: ready'
    else echo 'Transfers: not ready'; status=1; fi
    if declare -F ops_inference_status >/dev/null; then
        ops_inference_status "$active" || status=1
    fi
    if [[ ${layout:-2} == 2 ]]; then
        if ops_recovery_ready; then echo 'Recovery: ready'
        else echo 'Recovery: not ready'; status=1; fi
    fi
    return "$status"
}
