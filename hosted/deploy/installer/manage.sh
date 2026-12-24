#!/bin/bash
# Sourced by install.sh for initial setup; installed as the native operator command.

native_paths() {
    config=/etc/relay-hosted
    prefix=/opt/relay-hosted
    credentials="$config/credentials"
    rollout_dir="$prefix/rollout"
    edge_files="$rollout_dir/files"
    maintenance="$prefix/maintenance-pending"
    unit_dir=/etc/systemd/system
    units=(relay-hosted.target relay-hosted-web@.service relay-hosted-transfers@.service
        relay-hosted-text@.service relay-hosted-qualifier@.service
        relay-hosted-edge.service relay-hosted-setup.service relay-hosted-recover.service relay-hosted-recover.timer)
}

native_stage() {
    local bundle=$1 ref=$2 target="$prefix/releases/$2" stage
    [[ $ref =~ ^[a-f0-9]{64}$ ]] || return 1
    if [[ ! -e $target && ! -L $target ]]; then
        stage=$(mktemp -d "$prefix/releases/.bundle.XXXXXXXX") || return
        if ! (cp -R -- "$bundle/." "$stage" &&
            chmod -R u=rwX,go=rX -- "$stage" &&
            chmod 0755 "$stage/server/zenith-relay-hosted" &&
            mv -T -- "$stage" "$target"); then
            rm -rf -- "$stage"
            return 1
        fi
    fi
    [[ -d $target && ! -L $target ]] &&
        cmp -s "$bundle/SHA256SUMS" "$target/SHA256SUMS" &&
        (cd -- "$target" && sha256sum --strict --quiet -c SHA256SUMS && sync -f .)
}

native_edge() {
    site="https://$domain" bind=
    [[ $edge != existing ]] || { site="http://$domain:1440"; bind='bind 127.0.0.1'; }
    https=(curl --disable --noproxy '*' --silent --fail --max-time 4 --output /dev/null --proto '=https')
    if [[ $edge == managed ]]; then https+=(--resolve "$domain:443:127.0.0.1"); fi
}

ops_headers() { "${https[@]}" --no-fail -D - "https://$domain/api/hosted/v1/public/config"; }
native_admin_ready() { rollout_admin_ready /run/relay-hosted-edge/admin.sock; }
ops_recovery_ready() { systemctl is-active --quiet relay-hosted-recover.timer && native_admin_ready; }

ops_route_headers() {
    if [[ $layout == 1 ]]; then ops_headers
    else rollout_route_headers; fi
}

ops_reload() (
    if [[ $layout == 2 ]]; then
        exec 8<"$rollout_dir/reload.lock"
        flock -w 75 8 || return
    fi
    timeout 70 runuser -u relay-hosted-edge -- env \
        RELAY_HOSTED_SITE="$site" RELAY_HOSTED_BIND="$bind" RELAY_HOSTED_EDGE_ID="$id" \
        RELAY_HOSTED_EDGE_STORAGE="$data/edge" XDG_CONFIG_HOME="$data/edge" \
        RELAY_HOSTED_EDGE_ADMIN=unix//run/relay-hosted-edge/admin.sock \
        RELAY_HOSTED_EDGE_ROUTE="$rollout_dir/$1" \
        "$prefix/caddy" reload --adapter caddyfile --config "$rollout_dir/Caddyfile" \
        --address unix//run/relay-hosted-edge/admin.sock
)

ops_check() {
    local app="$prefix/releases/$1"
    [[ -d $app && ! -L $app ]] &&
        (cd -- "$app" && sha256sum --strict --quiet -c SHA256SUMS) &&
        runuser -u relay-hosted-web -- env ZENITH_RELAY_HOSTED_CONFIG="$config/config.toml" \
        ZENITH_RELAY_HOSTED_DATABASE_URL_FILE="$credentials/web/db-url" \
        "$app/server/zenith-relay-hosted" upgrade-check --exact
}

ops_assets() {
    local web="$prefix/releases/$1/web"
    cp -R -- "$web/assets" "$web/fonts" "$2/"
}

native_point_slot() {
    local slot=$1 ref=$2 link="$prefix/slots/$1" temp
    [[ $slot == blue || $slot == green ]] && [[ $ref =~ ^[a-f0-9]{64}$ ]] || return
    if [[ $(readlink -- "$link" || :) != "$prefix/releases/$ref" ]]; then
        temp=$(mktemp -d "$prefix/slots/.next.XXXXXXXX") || return
        if ! (ln -s -- "$prefix/releases/$ref" "$temp/release" &&
            mv -T -- "$temp/release" "$link" && rmdir -- "$temp" && sync -f "$prefix/slots"); then
            rm -rf -- "$temp"
            return 1
        fi
    fi
}

ops_inference_port() {
    # Old releases and control-only installations can still be selected.
    if [[ $layout != 2 || ! -f $prefix/releases/$2/deploy/installer/relay-hosted-text@.service ||
        ! -f $credentials/api/db-url || ! -f $credentials/api/qualifier-db-url ]]; then return 0; fi
    slot_text_port "$1"
}

ops_start() {
    local slot=$1
    native_point_slot "$slot" "$2" || return
    local port
    local -a services=("relay-hosted-web@$slot.service" "relay-hosted-transfers@$slot.service")
    port=$(ops_inference_port "$slot" "$2") || return
    if [[ -n $port ]]; then
        services+=("relay-hosted-text@$slot.service" "relay-hosted-qualifier@$slot.service")
    fi
    systemctl reset-failed "${services[@]}" 2>/dev/null || true
    systemctl enable --quiet --now "${services[@]}" &&
        sync -f /etc/systemd/system
}

ops_matches() { [[ $(readlink -- "$prefix/slots/$1" || :) == "$prefix/releases/$2" ]]; }

ops_web_ready() {
    local web_port transfer_port
    slot_ports "$1" || return
    native_listener "$web_port" "relay-hosted-web@$1.service" &&
        rollout_web_ready "$1"
}

ops_transfers_ready() {
    local web_port transfer_port
    slot_ports "$1" || return
    # Confirm ownership as well as HTTP so another listener can't satisfy readiness.
    native_listener "$transfer_port" "relay-hosted-transfers@$1.service" &&
        rollout_transfers_ready "$1"
}

native_inference_port() {
    local release
    release=$(readlink -- "$prefix/slots/$1") || return
    ops_inference_port "$1" "${release##*/}"
}

ops_inference_ready() {
    local port
    port=$(native_inference_port "$1") || return
    [[ -z $port ]] ||
        { native_listener "$port" "relay-hosted-text@$1.service" &&
          rollout_probe "http://127.0.0.1:$port/health/ready" &&
          systemctl is-active --quiet "relay-hosted-qualifier@$1.service"; }
}

ops_inference_status() {
    local port
    port=$(native_inference_port "$1") || return
    if [[ -z $port ]]; then echo 'Text API and model checks: not configured'
    elif ops_inference_ready "$1"; then echo 'Text API and model checks: ready'
    else echo 'Text API or model checks: not ready'; return 1; fi
}

native_listener() {
    local pid sockets
    pid=$(systemctl show --property=MainPID --value "$2") && [[ $pid =~ ^[1-9][0-9]*$ ]] &&
        sockets=$(ss -H -ltnp "sport = :$1") &&
        [[ $sockets == *"127.0.0.1:$1 "* && $sockets == *"pid=$pid,"* && $sockets != *$'\n'* ]]
}

ops_stop() {
    local -a services=("relay-hosted-web@$1.service" "relay-hosted-transfers@$1.service")
    if [[ -f $unit_dir/relay-hosted-text@.service && -f $unit_dir/relay-hosted-qualifier@.service ]]; then
        services+=("relay-hosted-text@$1.service" "relay-hosted-qualifier@$1.service")
    fi
    systemctl stop "${services[@]}" && systemctl disable --quiet "${services[@]}"
}

ops_gc() {
    local path ref
    for path in "$prefix/releases/"*; do
        ref=${path##*/}
        if [[ $ref =~ ^[a-f0-9]{64}$ && $ref != "$current" && $ref != "$previous" ]]; then
            rm -rf -- "$path" || return
        fi
    done
}

native_download_edge() (
    cd -- "$1"
    apt-get -o APT::Get::AllowUnauthenticated=false download caddy &&
        debs=(caddy_*.deb) && [[ ${#debs[@]} == 1 && -f ${debs[0]} ]] &&
        dpkg-deb -x "${debs[0]}" package &&
        install -m 0755 package/usr/bin/caddy caddy
)

native_ports() {
    local slot web_port transfer_port text_port
    for slot in blue green; do
        slot_ports "$slot"
        text_port=$(slot_text_port "$slot") || return
        printf '%s\n' "RELAY_WEB_BIND=127.0.0.1:$web_port" "RELAY_TRANSFER_BIND=127.0.0.1:$transfer_port" \
            "RELAY_TEXT_BIND=127.0.0.1:$text_port" \
            > "$prefix/slots/$slot.env" || return
    done
}

native_templates() {
    local bundle=$1 stage=$2 unit source
    for unit in "${units[@]}"; do
        source="$bundle/deploy/installer/$unit"
        [[ -f $source ]] || source="$bundle/deploy/systemd/$unit"
        sed -e "s|@SITE@|$site|g" -e "s|@BIND@|$bind|g" -e "s|@DATA@|$data|g" -e "s|@ID@|$id|g" \
            "$source" > "$stage/$unit" || return
    done
}

native_verify_units() {
    systemd-analyze verify --man=no --recursive-errors=no \
        "$unit_dir/relay-hosted.target" "$unit_dir/relay-hosted-edge.service" "$unit_dir/relay-hosted-setup.service" \
        "$unit_dir/relay-hosted-recover.timer" "$unit_dir/relay-hosted-recover.service" \
        "$unit_dir/relay-hosted-web@.service:relay-hosted-web@blue.service" \
        "$unit_dir/relay-hosted-transfers@.service:relay-hosted-transfers@blue.service" \
        "$unit_dir/relay-hosted-text@.service:relay-hosted-text@blue.service" \
        "$unit_dir/relay-hosted-qualifier@.service:relay-hosted-qualifier@blue.service"
}

native_read_layout() {
    [[ -f $rollout_dir/version && ! -L $rollout_dir/version ]] || fail 'Missing installed layout.'
    layout=$(< "$rollout_dir/version")
    [[ $layout == 1 || $layout == 2 ]] || fail 'Unsupported installed layout.'
}

native_stop_edge_stack() {
    local unit=relay-hosted-recover.timer
    if [[ $(systemctl show --property=LoadState --value "$unit") != not-found ]]; then
        systemctl disable --now "$unit" || return
    fi
    systemctl stop relay-hosted-setup.service relay-hosted-edge.service &&
        ops_stop blue && ops_stop green
}

native_start_edge_stack() {
    systemctl daemon-reload &&
        ops_start "$active" "$current" &&
        wait_for 45 ops_ready "$active" &&
        systemctl start relay-hosted-edge.service &&
        wait_for 15 native_admin_ready &&
        wait_for 30 rollout_public "$active" &&
        { [[ $layout == 1 ]] ||
            { native_listener 1450 relay-hosted-edge.service && rollout_routed "$active" &&
                systemctl enable --now --quiet relay-hosted-recover.timer; }; }
}

native_restore_ops() {
    local unit file
    native_stop_edge_stack || return
    for unit in "${units[@]}"; do
        if [[ -f $maintenance/units/$unit ]]; then
            rollout_atomic_file "$maintenance/units/$unit" "$unit_dir/$unit" || return
        else
            rm -f -- "$unit_dir/$unit" || return
        fi
    done
    for file in Caddyfile rollout.sh version active.caddy; do
        rollout_atomic_file "$maintenance/$file" "$rollout_dir/$file" || return
    done
    rollout_atomic_file "$maintenance/manage.sh" "$rollout_dir/manage.sh" 0755 &&
        rollout_atomic_file "$maintenance/caddy" "$prefix/caddy" 0755 || return
    native_read_layout
    native_ports || return
    rollout_read
    native_start_edge_stack && rollout_discard_checkpoint "$maintenance"
}

native_apply_ops() {
    local bundle=$1 stage=$2 unit file source layout=2
    native_stop_edge_stack || return
    for unit in "${units[@]}"; do
        rollout_atomic_file "$stage/new-units/$unit" "$unit_dir/$unit" || return
    done
    for file in Caddyfile rollout.sh version; do
        source="$bundle/deploy/installer/$file"
        [[ -f $source ]] || source="$bundle/deploy/rolling/$file"
        rollout_atomic_file "$source" "$rollout_dir/$file" || return
    done
    rollout_atomic_file "$bundle/deploy/installer/manage.sh" "$rollout_dir/manage.sh" 0755 &&
        rollout_atomic_file "$stage/edge/caddy" "$prefix/caddy" 0755 &&
        native_verify_units &&
        native_ports &&
        rollout_reload_lock &&
        rollout_render "$active" "$current" "$previous" active.caddy &&
        native_start_edge_stack &&
        rollout_status
}

native_maintain() (
    local candidate_bundle=$1 unit port
    if [[ -e $maintenance || -L $maintenance ]]; then
        [[ -d $maintenance && ! -L $maintenance ]] || fail 'Invalid maintenance backup.'
        native_restore_ops || fail "Cannot restore the old edge. Backup kept at $maintenance."
        echo 'Restored the previous deployment tools. Rerun --maintain to retry.'
        return
    fi
    [[ $(< "$candidate_bundle/deploy/rolling/version") == 2 ]] || fail 'Expected a layout 2 Ubuntu installer.'
    if ! (rollout_settle && rollout_read && rollout_healthy "$active"); then
        fail 'Restore the active slot before maintenance.'
    fi
    rollout_read
    for port in 1449 1450; do
        unit=relay-hosted-web@green.service
        [[ $port != 1450 ]] || unit=relay-hosted-edge.service
        [[ -z $(ss -H -ltnp "sport = :$port") ]] || native_listener "$port" "$unit" ||
            fail "TCP $port is already in use. No listener was stopped."
    done

    stage=$(mktemp -d "$prefix/.maintenance.XXXXXXXX")
    trap 'rm -rf -- "$stage"' EXIT
    apt-get update
    mkdir -- "$stage/edge" "$stage/new-units" "$stage/backup" "$stage/backup/units"
    native_download_edge "$stage/edge" || fail 'Cannot verify and stage the Ubuntu Caddy package.'
    native_templates "$candidate_bundle" "$stage/new-units"
    rollout_assert_regular "$rollout_dir/"{Caddyfile,rollout.sh,manage.sh,version,active.caddy} "$prefix/caddy" ||
        fail 'Unexpected deployment files. Restore the installed files before maintenance.'
    for unit in "${units[@]}"; do
        if [[ -e $unit_dir/$unit || -L $unit_dir/$unit ]]; then
            [[ -f $unit_dir/$unit && ! -L $unit_dir/$unit ]] || fail "Unexpected unit: $unit."
            cp -- "$unit_dir/$unit" "$stage/backup/units/"
        fi
    done
    cp -- "$rollout_dir/"{Caddyfile,rollout.sh,manage.sh,version,active.caddy} "$prefix/caddy" "$stage/backup/"
    mv -T -- "$stage/backup" "$maintenance"
    sync -f "$prefix"

    echo 'Replacing the Relay edge and deployment tools. PostgreSQL will stay running.'
    if native_apply_ops "$candidate_bundle" "$stage"; then
        rollout_discard_checkpoint "$maintenance"
        echo 'Deployment tools updated. The application release was not changed.'
    else
        native_restore_ops || fail "Maintenance failed and the old edge could not be restored. Backup kept at $maintenance."
        fail 'Maintenance failed. Restored the previous edge and deployment tools.'
    fi
)

native_setup_update() {
    local bundle=$1 ref=$2 state unclaimed
    [[ -f $config/db-selected && ! -L $config/db-selected ]] ||
        fail 'Resume provisioning with the original installer first.'
    state=$(systemctl show -p ActiveState --value relay-hosted-setup.service)
    [[ $state == inactive || $state == failed ]] || fail 'Close the active owner setup first.'
    unclaimed=$(python3 "$bundle/deploy/installer/db.py" psql -c \
        "SELECT i.setup_state='unclaimed' AND s.mode='setup' AND s.restore_operation IS NULL
         FROM relay_hosted.installations i JOIN relay_hosted.service_control s ON s.installation_id=i.id
         WHERE i.singleton") || fail 'Could not verify the owner setup state.'
    [[ $unclaimed == t ]] || fail 'Relay is not awaiting first-owner setup. Resume the original installer.'
    if ! (
        local stage unit
        stage=$(mktemp -d "$prefix/.setup-units.XXXXXXXX") || exit
        trap 'rm -rf -- "$stage"' EXIT
        native_templates "$bundle" "$stage" || exit
        for unit in "${units[@]}"; do
            cmp -s "$stage/$unit" "$unit_dir/$unit" || exit
        done
        cmp -s "$bundle/deploy/installer/Caddyfile" "$rollout_dir/Caddyfile" &&
            cmp -s "$bundle/deploy/rolling/rollout.sh" "$rollout_dir/rollout.sh"
    ); then
        fail 'The installer changes the deployment tools. Finish owner setup with the original release.'
    fi
    if ! (rollout_settle && rollout_read && rollout_healthy "$active"); then
        fail 'Resume the existing installation before updating.'
    fi
    rollout_read
    if [[ ${saved_plan[1]} != "$current" && $ref != "$current" ]]; then
        fail 'Run --update with the already selected release to finish the interrupted update.'
    fi
    native_stage "$bundle" "$ref" || fail 'Cannot stage the candidate bundle.'
    rollout_change update "$ref"
    rollout_read
    # The setup-only unit is pinned to blue. Reuse its path only after blue has stopped.
    if [[ $active == green ]]; then
        native_point_slot blue "$current" || fail 'Cannot select the owner setup release.'
    fi
    saved_plan[1]=$current
    (
        local plan_stage
        plan_stage=$(mktemp "$config/.install-plan.XXXXXXXX") || exit
        trap 'rm -f -- "$plan_stage"' EXIT
        printf '%s\n' "${saved_plan[@]}" > "$plan_stage" &&
            rollout_atomic_file "$plan_stage" "$config/install-plan" 0600
    ) || fail 'Cannot record the owner setup release. Rerun --update.'
    printf 'Run the new installer without options to finish owner setup.\n'
}

if [[ $0 == "${BASH_SOURCE[0]}" ]]; then
    set -euo pipefail
    umask 077
    export PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C.UTF-8
    unset BASH_ENV ENV CDPATH
    fail() { printf 'Relay: %s\n' "$*" >&2; exit 1; }
    native_paths
    [[ $EUID == 0 ]] || fail 'Run this command with sudo.'
    exec 9>/run/relay-hosted-install.lock
    if ! flock -n 9; then
        if [[ ${1:-} == recover-auto ]]; then exit 0; fi
        fail 'Another Relay install or update is running.'
    fi
    [[ -f $config/install-plan && ! -L $config/install-plan &&
        $(stat -c %u:%a "$config/install-plan") == 0:600 ]] || fail 'Missing installation plan.'
    if [[ ${1:-} == update-setup ]]; then
        [[ ! -e $config/install-complete && ! -L $config/install-complete ]] ||
            fail 'Use --update for the completed installation.'
    else
        [[ -f $config/install-complete && ! -L $config/install-complete ]] ||
            fail 'Finish installation first.'
    fi
    mapfile -t saved_plan < "$config/install-plan"
    [[ ${#saved_plan[@]} == 8 && ${saved_plan[0]} == 2 ]] ||
        fail 'This installation does not use the rolling layout.'
    domain=${saved_plan[2]} edge=${saved_plan[3]} data=${saved_plan[5]} id=${saved_plan[7]}
    [[ $id =~ ^[a-f0-9]{32}$ && ( $edge == managed || $edge == existing ) ]] ||
        fail 'Invalid saved installation identity.'
    native_edge
    native_read_layout
    # shellcheck source=hosted/deploy/rolling/rollout.sh
    if [[ ${1:-} == maintain ]]; then
        [[ $# == 2 ]] || fail 'Run the verified .run installer with --maintain.'
        . "$2/deploy/rolling/rollout.sh"
        native_maintain "$2"
        exit
    else
        . "$rollout_dir/rollout.sh"
    fi
    if [[ -e $maintenance || -L $maintenance ]]; then
        [[ ${1:-} != recover-auto ]] || exit 0
        fail 'Maintenance was interrupted. Rerun --maintain from the verified .run.'
    fi
    case ${1:-} in
        status) [[ $# == 1 ]] || fail 'Use status alone.'; rollout_status ;;
        recover|recover-auto)
            [[ $# == 1 ]] || fail 'Use recover alone.'
            rollout_settle || fail 'Cannot verify route recovery or inactive slot retirement.' ;;
        rollback)
            [[ $# == 1 ]] || fail 'Use rollback alone.'
            ops_recovery_ready || fail 'The edge admin socket or recovery timer is not ready.'
            rollout_change rollback ;;
        update|update-setup)
            [[ $# == 2 && -f $2/SHA256SUMS && -f $2/deploy/rolling/version ]] ||
                fail 'Run the verified .run installer with --update.'
            cmp -s "$2/deploy/rolling/version" "$rollout_dir/version" ||
                fail 'This release changes the install layout; use --maintain in a maintenance window.'
            ops_recovery_ready || fail 'The edge admin socket or recovery timer is not ready.'
            (cd -- "$2" && sha256sum --strict --quiet -c SHA256SUMS) ||
                fail 'Candidate checksum mismatch.'
            ref=$(sha256sum "$2/SHA256SUMS")
            ref=${ref%% *}
            if [[ $1 == update-setup ]]; then
                native_setup_update "$2" "$ref"
            else
                native_stage "$2" "$ref" || fail 'Cannot stage the candidate bundle.'
                rollout_change update "$ref"
            fi ;;
        *) fail 'Usage: manage.sh status | rollback | recover. Use the new installer with --update or --maintain.' ;;
    esac
fi
