#!/bin/bash
set -euo pipefail
umask 077
export LC_ALL=C
unset CDPATH

fail() { printf 'Relay: %s\n' "$*" >&2; exit 1; }
domain='' start_only=false request_text_api=false text_api=false mode=install candidate='' installed=''
case ${1:-} in
    -h|--help)
        printf '%s\n' 'Usage: bash install.sh [--domain DOMAIN] [--text-api] [--start-only]' \
            '       bash install.sh --check | --status | --rollback | --recover' \
            '       bash install.sh --update NEW_PACKAGE_DIRECTORY' \
            '       bash NEW_PACKAGE/install.sh --maintain INSTALLED_DIRECTORY' \
            '--start-only starts the stack without opening first-owner setup.' \
            '--text-api enables the text API and model checks for a new installation.'
        exit 0 ;;
    --check|--status|--rollback|--recover)
        [[ $# == 1 ]] || fail "Use $1 alone."
        mode=${1#--}
        shift ;;
    --update)
        [[ $# == 2 ]] || fail 'Use --update NEW_PACKAGE_DIRECTORY.'
        mode=update
        candidate=$(cd -- "$2" && pwd -P)
        shift 2 ;;
    --maintain)
        [[ $# == 2 ]] || fail 'Use --maintain INSTALLED_DIRECTORY from the verified new package.'
        mode=maintain
        installed=$(cd -- "$2" && pwd -P)
        shift 2 ;;
esac
while (($#)); do
    case $1 in
        --domain)
            [[ $# -ge 2 && -n $2 && $2 != -* ]] || fail 'Missing domain.'
            domain=$2
            shift ;;
        --start-only) start_only=true ;;
        --text-api) request_text_api=true ;;
        *) fail "Unknown option: $1. Use --help." ;;
    esac
    shift
done

cd -- "$(dirname -- "$0")"
here=$(pwd -P)
package_dir=$here
if [[ $mode == maintain ]]; then
    [[ $installed != "$here" ]] || fail 'Use a separate verified package for maintenance.'
    cd -- "$installed"
    here=$installed
fi
verify_package() {
    (
        cd -- "$1"
        sha256sum --strict --quiet -c SHA256SUMS &&
            for file in Caddyfile compose.yaml install.sh release-info relay-hosted-image.tar.gz rollout.sh version; do
                grep -Eq "^[a-f0-9]{64}  ${file//./\\.}$" SHA256SUMS || exit 1
            done
    ) || fail 'Package checksum mismatch or missing files.'
    mapfile -t release < "$1/release-info"
    [[ ${#release[@]} == 3 && ${release[0]} =~ ^(amd64|arm64)$ &&
        ${release[1]} =~ ^relay-hosted:[a-f0-9]{24}-${release[0]}$ &&
        ${release[2]} =~ ^sha256:[a-f0-9]{64}$ ]] || fail 'Invalid package metadata.'
    [[ $(< "$1/version") == 2 ]] || fail 'Expected a layout 2 Compose package.'
}
case $mode in
    check|maintain) verify_package "$package_dir" ;;
    update)
        [[ $candidate != "$here" ]] || fail 'Extract the new package into a separate directory.'
        verify_package "$candidate" ;;
esac
if [[ $mode == check ]]; then echo 'Compose package verified.'; exit 0; fi

[[ $(uname -s) == Linux ]] || fail 'Install on a Linux host with a local Docker Engine.'
for program in docker curl flock; do
    command -v "$program" >/dev/null || fail "Install $program first."
done
endpoint=${DOCKER_HOST:-}
if [[ -z $endpoint || -n ${DOCKER_CONTEXT:-} ]]; then
    endpoint=$(docker context inspect --format '{{.Endpoints.docker.Host}}')
fi
[[ $endpoint == unix://* ]] || fail 'Use a local Docker Engine over a Unix socket.'
engine_version=$(docker version --format '{{.Server.Version}}')
if ! [[ $engine_version =~ ^([1-9][0-9]?)\. ]] || ((BASH_REMATCH[1] < 29)); then
    fail 'Use Docker Engine 29 or newer for ordered recovery after reboot.'
fi
case $(docker info --format '{{.OSType}}/{{.Architecture}}') in
    linux/x86_64|linux/amd64) arch=amd64 ;;
    linux/aarch64|linux/arm64) arch=arm64 ;;
    *) fail 'Docker must use Linux x86-64 or ARM64.' ;;
esac
docker compose version >/dev/null || fail 'Install the Docker Compose plugin first.'

state="$here/.relay"
[[ $state != *:* && $state != *$'\n'* ]] || fail 'Use an installation path without colons or newlines.'
ops_files=(Caddyfile compose.yaml install.sh rollout.sh version)
if [[ $mode == install && ! -e $state && ! -L $state ]]; then mkdir -m 0700 -- "$state"; fi
[[ -d $state && ! -L $state && -O $state && $(stat -c %a -- "$state") == 700 ]] ||
    fail 'Expected a private .relay directory owned by the installer user.'
if [[ -e $state/install.lock || -L $state/install.lock ]]; then
    [[ -f $state/install.lock && ! -L $state/install.lock && -O $state/install.lock ]] ||
        fail 'Invalid installation lock.'
fi
exec 9>"$state/install.lock"
flock -n 9 || fail 'Another Relay install or update is running.'

image_id() { docker image inspect --format '{{.Id}}' "$1" 2>/dev/null; }
image_ref() {
    if [[ $layout == 1 ]]; then printf 'relay-hosted:slot-%s\n' "$1"
    else printf 'relay-hosted-%s:slot-%s\n' "$id" "$1"; fi
}
load_release() {
    local package=$1 image=${release[1]} expected=${release[2]} found imported=false
    [[ $arch == "${release[0]}" ]] || fail "Download the linux-$arch Compose package."
    loaded=${expected#sha256:}
    local tag="relay-hosted-$id:slot-$loaded"
    if [[ $(image_id "$tag" || :) == "$expected" ]]; then return 0; fi
    found=$(image_id "$image" || :)
    [[ -z $found || $found == "$expected" ]] ||
        fail "Package image tag $image is occupied by a different image. Remove or rename that tag before importing."
    if [[ -z $found ]]; then
        docker image load --input "$package/relay-hosted-image.tar.gz"
        found=$(image_id "$image")
        imported=true
    fi
    [[ $found == "$expected" ]] || fail 'The local image does not match this package.'
    docker image tag "$found" "$tag"
    if $imported; then docker image rm "$image" >/dev/null || :; fi
}

bootstrap() {
    docker run --rm --network none --user 0:0 -e "RELAY_HOSTED_TEXT_API=$text_api" -v "$state:/state:z" \
        --entrypoint python3 "$base_image" deploy/compose/bootstrap.py "$@"
}
env_file="$state/compose.env"
load_settings() {
    local file=$env_file saved
    [[ -f $file && ! -L $file ]] || fail 'Invalid saved installation settings.'
    mapfile -t saved < "$file"
    [[ ( ${#saved[@]} == 4 || ${#saved[@]} == 5 && ${saved[4]} == RELAY_HOSTED_TEXT_API=true ) &&
        ${saved[1]} == RELAY_HOSTED_DOMAIN=* &&
        ${saved[2]} =~ ^RELAY_HOSTED_LAYOUT=[12]$ && ${saved[3]} =~ ^RELAY_HOSTED_ID=([a-f0-9]{32})$ ]] ||
        fail 'This installation does not use the rolling layout.'
    id=${BASH_REMATCH[1]}
    layout=${saved[2]#*=}
    text_api=false
    if [[ ${#saved[@]} == 5 ]]; then text_api=true; fi
    base_image=${saved[0]#*=}
    initial=${base_image##*:slot-}
    [[ ${saved[0]} == RELAY_HOSTED_IMAGE=* && $initial =~ ^[a-f0-9]{64}$ &&
        $base_image == "$(image_ref "$initial")" ]] || fail 'Invalid installed edge image.'
    local saved_domain=${saved[1]#*=}
    [[ -z $domain || ${domain,,} == "$saved_domain" ]] || fail 'The installation has a different domain.'
    domain=$saved_domain
    export RELAY_HOSTED_IMAGE="$base_image" RELAY_HOSTED_DOMAIN="$domain" RELAY_HOSTED_ID="$id" RELAY_HOSTED_TEXT_API="$text_api"
}
write_settings() {
    local temporary
    local -a settings=("RELAY_HOSTED_IMAGE=$base_image" "RELAY_HOSTED_DOMAIN=$domain" "RELAY_HOSTED_LAYOUT=$layout" "RELAY_HOSTED_ID=$id")
    if $text_api; then settings+=("RELAY_HOSTED_TEXT_API=true"); fi
    temporary=$(mktemp "$state/.compose.env.XXXXXXXX") &&
        printf '%s\n' "${settings[@]}" > "$temporary" &&
        mv -T -- "$temporary" "$env_file" && sync -f "$state" &&
        load_settings
}
maintenance="$state/maintenance-pending"
if [[ -e $maintenance || -L $maintenance ]]; then
    [[ $mode == maintain && -d $maintenance && ! -L $maintenance ]] ||
        fail 'Maintenance was interrupted. Rerun --maintain from the verified package.'
    load_settings
elif [[ -e $env_file || -L $env_file ]]; then
    load_settings
    if $request_text_api && ! $text_api; then
        fail 'This installation was created without --text-api. Its mode was not changed.'
    fi
else
    [[ $mode == install && ! -e $state/data && ! -L $state/data && ! -e $state/database-ready ]] ||
        fail 'Restore the existing .relay/compose.env before restarting.'
    id=$(tr -d '-' < /proc/sys/kernel/random/uuid)
    layout=2
    text_api=$request_text_api
    verify_package "$package_dir"
    load_release "$package_dir"
    base_image=$(image_ref "$loaded")
    if [[ -z $domain ]]; then
        [[ -t 0 ]] || fail 'Use --domain DOMAIN when running without a terminal.'
        read -r -p 'Relay domain (for example relay.example.com): ' domain
    fi
    domain=$(bootstrap domain "$domain")
    write_settings
fi

if [[ ! -d $maintenance ]]; then
    [[ $(image_id "$base_image") == "sha256:$initial" && $(bootstrap domain "$domain") == "$domain" ]] ||
        fail 'The installed edge image or domain does not match this installation.'
fi
[[ $mode == maintain || $layout == 2 ]] || fail 'Use --maintain from the new package to upgrade this layout.'
unset COMPOSE_PROFILES RELAY_HOSTED_IMAGE_BLUE RELAY_HOSTED_IMAGE_GREEN
compose() {
    docker compose -p "relay-hosted-$id" --env-file "$env_file" \
        -f "${compose_file:-compose.yaml}" "$@"
}
select_ingress() {
    local services
    services=$(compose config --services) || return
    ingress=edge
    if grep -Fxq ingress <<< "$services"; then ingress=ingress; fi
}
owner_compose() { compose --profile owner "$@"; }
slot_compose() {
    local slot=$1
    shift
    compose --profile "$slot" --profile "text-$slot" "$@"
}
db_owner() {
    compose exec -T -u postgres db psql -XAtqw -v ON_ERROR_STOP=1 \
        -d "relay_${id:0:16}" -c 'SELECT setup_state FROM relay_hosted.installations WHERE singleton'
}
rollout_dir="$state/rollout"
edge_files=/etc/relay/rollout/files
# shellcheck source=hosted/deploy/rolling/rollout.sh
. "$package_dir/rollout.sh"
https=(curl --disable --noproxy '*' --silent --fail --max-time 4 --output /dev/null
       --proto '=https' --resolve "$domain:443:127.0.0.1")
ops_headers() { "${https[@]}" --no-fail -D - "https://$domain/api/hosted/v1/public/config"; }
compose_probe() { compose exec -T "$ingress" curl --disable --noproxy '*' --silent --fail --max-time 3 --output /dev/null "$@"; }
ops_route_headers() {
    if [[ $layout == 1 ]]; then ops_headers
    else compose_probe -D - http://127.0.0.1:1450/route; fi
}
ops_reload() {
    if [[ $layout == 1 ]]; then
        compose exec -T -e "RELAY_HOSTED_EDGE_ROUTE=/etc/relay/rollout/$1" edge \
            timeout 70 caddy reload --address unix//run/caddy-admin/admin.sock \
            --config /etc/relay/Caddyfile --adapter caddyfile
    else
        compose exec -T edge /bin/bash /opt/relay/deploy/compose/recover.sh --reload "$1"
    fi
}
check_text_image() {
    if ! $text_api; then return 0; fi
    [[ $(docker image inspect --format '{{index .Config.Labels "org.zenith-relay.hosted.text-api"}}' "$1") == true ]] ||
        { echo 'Relay: This image does not support the installed text API mode.' >&2; return 1; }
}
ops_check() (
    export RELAY_HOSTED_IMAGE_BLUE
    RELAY_HOSTED_IMAGE_BLUE=$(image_ref "$1")
    [[ $(image_id "$RELAY_HOSTED_IMAGE_BLUE") == "sha256:$1" ]] &&
        check_text_image "$RELAY_HOSTED_IMAGE_BLUE" &&
        compose run --rm --no-deps -T web-blue upgrade-check --exact
)
ops_assets() {
    docker run --rm --network none --read-only --cap-drop ALL --security-opt no-new-privileges \
        --entrypoint tar "$(image_ref "$1")" -C /opt/relay/web -cf - assets fonts |
        tar --no-same-owner --no-same-permissions -xf - -C "$2"
}
ops_matches() {
    local slot=$1 ref=$2 service container
    local -a services
    select_slot_services "$slot"
    for service in "${services[@]}"; do
        container=$(slot_compose "$slot" ps -a -q "$service") || return
        [[ -n $container && $(docker inspect --format '{{.Image}}' "$container") == "sha256:$ref" ]] || return 1
    done
}
select_slot_services() {
    services=("web-$1" "transfers-$1")
    if $text_api; then services+=("text-$1" "qualifier-$1"); fi
}
ops_start() (
    local slot=$1 ref=$2 tag
    tag=$(image_ref "$ref")
    [[ $(image_id "$tag") == "sha256:$ref" ]] && check_text_image "$tag" || return 1
    export "RELAY_HOSTED_IMAGE_${slot^^}=$tag"
    slot_compose "$slot" up -d --no-deps --pull never --no-recreate "web-$slot" "transfers-$slot" || return
    if $text_api; then
        # The transfer worker initializes the vault before either read-only mount opens it.
        wait_for 30 ops_transfers_ready "$slot" &&
            slot_compose "$slot" up -d --no-deps --pull never --no-recreate "text-$slot" "qualifier-$slot" || return
    fi
    ops_matches "$slot" "$ref"
)
ops_web_ready() {
    local web_port transfer_port
    slot_ports "$1" || return
    [[ -n $(compose --profile "$1" ps --status running -q "web-$1") ]] &&
        compose_probe "http://127.0.0.1:$web_port/health/ready" &&
        compose_probe "http://127.0.0.1:$web_port/docs"
}
ops_transfers_ready() {
    local web_port transfer_port
    slot_ports "$1" || return
    [[ -n $(compose --profile "$1" ps --status running -q "transfers-$1") ]] &&
        compose_probe "http://127.0.0.1:$transfer_port/health/ready"
}
ops_inference_port() {
    if $text_api; then slot_text_port "$1"; fi
}
ops_inference_ready() {
    if ! $text_api; then return 0; fi
    local port qualifier
    port=$(ops_inference_port "$1") || return
    qualifier=$(slot_compose "$1" ps --status running -q "qualifier-$1") || return
    [[ -n $qualifier && $(docker inspect --format '{{.State.Health.Status}}' "$qualifier") == healthy &&
        -n $(slot_compose "$1" ps --status running -q "text-$1") ]] &&
        compose_probe "http://127.0.0.1:$port/health/ready"
}
ops_inference_status() {
    if ! $text_api; then echo 'Text API and model checks: not configured'
    elif ops_inference_ready "$1"; then echo 'Text API and model checks: ready'
    else echo 'Text API or model checks: not ready'; return 1; fi
}
ops_stop() {
    local -a services
    select_slot_services "$1"
    slot_compose "$1" stop "${services[@]}" &&
        slot_compose "$1" rm -f "${services[@]}" </dev/null
}
ops_gc() {
    local ref tag tags
    tags=$(docker image ls --format '{{.Tag}}' --filter "reference=relay-hosted-$id:slot-*") || return
    while IFS= read -r tag; do
        ref=${tag#slot-}
        if [[ $ref =~ ^[a-f0-9]{64}$ && $ref != "$current" && $ref != "$previous" && $ref != "$initial" ]]; then
            docker image rm "relay-hosted-$id:$tag" >/dev/null ||
                echo "Relay: Image $tag is still in use; kept it." >&2
        fi
    done <<< "$tags"
}
ops_recovery_ready() {
    compose exec -T recovery /bin/bash /opt/relay/deploy/compose/recover.sh --check
}
start_stack() {
    select_ingress &&
        { [[ $ingress == edge ]] || compose up -d --no-deps --no-recreate "$ingress"; } &&
        compose up -d --no-deps --no-recreate edge &&
        ops_start "$active" "$current" &&
        wait_for 45 ops_ready "$active" &&
        { [[ $layout == 1 ]] ||
            { compose up -d --no-deps --no-recreate recovery && wait_for 15 ops_recovery_ready; }; }
}

stop_project_service() {
    local service=$1 grace=$2 mode=${3:-remove} containers container
    containers=$(docker ps -aq --no-trunc --filter "label=com.docker.compose.project=relay-hosted-$id" \
        --filter "label=com.docker.compose.service=$service" \
        --filter label=com.docker.compose.oneoff=False) || return
    while IFS= read -r container; do
        [[ -n $container ]] || continue
        [[ $container =~ ^[a-f0-9]{64}$ ]] || return 1
        if [[ $grace != - ]]; then docker stop --time "$grace" "$container" >/dev/null || return; fi
        if [[ $mode == remove ]]; then docker rm "$container" >/dev/null || return; fi
    done <<< "$containers"
}

stop_edge_stack() {
    # Drain HTTPS before stopping workers and remove the namespace owner last.
    stop_project_service recovery 5 && stop_project_service setup 7 &&
        stop_project_service edge 65 keep &&
        stop_project_service qualifier-blue 10 && stop_project_service qualifier-green 10 &&
        stop_project_service text-blue 3610 && stop_project_service text-green 3610 &&
        stop_project_service web-blue 70 && stop_project_service transfers-blue 70 &&
        stop_project_service web-green 70 && stop_project_service transfers-green 70 &&
        stop_project_service edge - && stop_project_service ingress 5
}

verify_tools() {
    [[ $(< "$here/version") == "$layout" ]] || return 1
    verify_installed_tools
}

verify_installed_tools() {
    local file
    [[ -f $here/SHA256SUMS && ! -L $here/SHA256SUMS ]] || return 1
    for file in "${ops_files[@]}"; do
        [[ -f $here/$file && ! -L $here/$file ]] &&
            grep -E "^[a-f0-9]{64}  ${file//./\\.}$" "$here/SHA256SUMS" |
            sha256sum --strict --status -c - || return 1
    done
}

restore_ops() {
    local file
    stop_edge_stack || return
    for file in "${ops_files[@]}"; do
        rollout_atomic_file "$maintenance/$file" "$here/$file" || return
    done
    rollout_atomic_file "$maintenance/SHA256SUMS" "$here/SHA256SUMS" ||
        return
    rollout_atomic_file "$maintenance/compose.env" "$env_file" 0600 &&
        rollout_atomic_file "$maintenance/active.caddy" "$rollout_dir/active.caddy" &&
        load_settings &&
        [[ $(image_id "$base_image") == "sha256:$initial" ]] &&
        rollout_read &&
        start_stack &&
        wait_for 30 rollout_public "$active" &&
        rollout_discard_checkpoint "$maintenance"
}
maintenance_apply() {
    if [[ -d $maintenance ]]; then
        restore_ops || fail "Cannot restore the old edge. Backup kept at $maintenance."
        echo 'Restored the previous deployment tools. Rerun --maintain to retry.'
        return
    fi
    [[ -f $state/database-ready && $(db_owner) == claimed ]] || fail 'Finish first-owner setup before maintenance.'
    if ! (rollout_settle && rollout_read && rollout_healthy "$active"); then
        fail 'Restore the active slot before maintenance.'
    fi
    rollout_read
    load_release "$package_dir"
    local new_base="relay-hosted-$id:slot-$loaded" ref temp file
    base_image="$new_base" bootstrap check-db-tls ||
        fail 'Restore the database TLS files before replacing the deployment tools.'
    RELAY_HOSTED_IMAGE="$new_base" compose_file="$package_dir/compose.yaml" compose config --quiet ||
        fail 'The new Compose definition failed validation. Services were not stopped.'
    for ref in "$current" "$previous"; do
        [[ $ref != - ]] || continue
        [[ $(image_id "$(image_ref "$ref")") == "sha256:$ref" ]] || fail 'Restore the current and previous release images first.'
        docker image tag "sha256:$ref" "relay-hosted-$id:slot-$ref"
    done
    temp=$(mktemp -d "$state/.maintenance.XXXXXXXX")
    rollout_assert_regular "$here/release-info" "$here/relay-hosted-image.tar.gz" ||
        fail 'Keep the original Compose package files beside the installation during maintenance.'
    grep -E '^[a-f0-9]{64}  (release-info|relay-hosted-image\.tar\.gz)$' "$here/SHA256SUMS" > "$temp/package-sums"
    [[ $(wc -l < "$temp/package-sums") == 2 ]] || fail 'Missing original package checksums.'
    cp -- "${ops_files[@]}" "$here/SHA256SUMS" "$env_file" "$rollout_dir/active.caddy" "$temp/"
    mv -T -- "$temp" "$maintenance"
    sync -f "$state"
    echo 'Replacing the Relay edge and deployment tools. PostgreSQL will stay running.'
    if (
        stop_edge_stack || exit
        layout=2 base_image=$new_base
        write_settings || exit
        for file in "${ops_files[@]}"; do
            rollout_atomic_file "$package_dir/$file" "$here/$file" || exit
        done
        (
            cd -- "$here"
            sha256sum -- "${ops_files[@]}" && cat -- "$maintenance/package-sums"
        ) > "$maintenance/next-sums" &&
            rollout_atomic_file "$maintenance/next-sums" "$here/SHA256SUMS" || exit
        rollout_render "$active" "$current" "$previous" active.caddy &&
            rollout_reload_lock &&
            bootstrap prepare-edge &&
            compose config --quiet &&
            start_stack &&
            wait_for 30 rollout_public "$active" &&
            rollout_status
    ); then
        rollout_discard_checkpoint "$maintenance"
        load_settings
        rollout_gc
        echo 'Deployment tools updated. The application release was not changed.'
    else
        load_settings
        restore_ops || fail "Maintenance failed and the old edge could not be restored. Backup kept at $maintenance."
        fail 'Maintenance failed. Restored the previous edge and deployment tools.'
    fi
}

if [[ ! -d $maintenance ]]; then
    verify_tools || fail 'Restore the verified installed deployment files before continuing.'
    select_ingress || fail 'Cannot read the installed Compose services.'
fi
case $mode in
    status) rollout_status; exit 0 ;;
    recover) rollout_settle || fail 'Cannot verify route recovery or inactive slot retirement.'; exit 0 ;;
    maintain) maintenance_apply; exit 0 ;;
    update|rollback)
        [[ -f $state/database-ready && $(db_owner) == claimed ]] || fail 'Finish first-owner setup before updating.'
        ops_recovery_ready || fail 'The recovery service is not ready. Start Relay before updating.'
        if [[ $mode == update ]]; then
            load_release "$candidate"
            rollout_change update "$loaded"
        else
            rollout_change rollback
        fi
        exit 0 ;;
esac

setup_running=false
cleanup() {
    if $setup_running; then owner_compose rm -fs setup >/dev/null 2>&1 || true; fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP

# These public files are mounted directly into unprivileged containers.
chmod 0644 -- "$here/Caddyfile" "$here/rollout.sh"
bootstrap prepare "$domain" "$id"
rollout_init "$initial"
rollout_reload_lock
bootstrap prepare-edge
compose config --quiet
compose up -d --no-recreate --wait --wait-timeout 90 db
if [[ ! -f $state/database-ready ]]; then
    bootstrap provision | compose exec -T -u postgres db \
        psql -Xqw -v ON_ERROR_STOP=1 -d postgres >/dev/null 2>&1 ||
        fail 'Cannot create the dedicated database and logins.'
    compose --profile install run --rm --no-deps -T migrate
    : > "$state/database-ready"
fi
owner_compose rm -fs setup >/dev/null
if rollout_has revert.caddy; then rollout_read revert.caddy; fi
if ! start_stack; then
    fail 'Services did not become ready. Check Docker Compose logs and make TCP 80/443 available.'
fi
rollout_settle || fail 'Cannot finish recovery.'
if $start_only; then
    echo "Relay services started for https://$domain. Run the installer again to check HTTPS and configure the owner."
    exit 0
fi

get_setup_code() {
    "${https[@]}" "https://$domain/setup/owner" || return 1
    "${https[@]}" "https://$domain/admin/login?setup=owner" || return 1
    # shellcheck disable=SC2016
    code=$(owner_compose exec -T setup /bin/sh -ec \
        'set -- /run/relay-code/relay-setup-*; test "$#" = 1 && test -f "$1" && cat "$1"' 2>/dev/null) ||
        return 1
    [[ $code =~ ^[a-f0-9]{64}$ ]]
}
echo "Checking trusted HTTPS for $domain..."
wait_for 120 rollout_public "$active" ||
    fail 'HTTPS is not ready. Check DNS and inbound TCP 80/443, then rerun the same installer.'
owner=$(db_owner)
case $owner in
    claimed) ;;
    unclaimed)
        setup_running=true
        owner_compose up -d --no-deps setup
        wait_for 15 get_setup_code || fail 'Owner setup is not reachable. Check the setup service logs.'
        printf 'Open this private link to finish setup in your browser (3 minutes):\nhttps://%s/admin/login?setup=owner#owner-setup=%s\n' "$domain" "$code"
        unset code
        echo 'Keep this installer open until the admin panel opens.'
        while [[ -n $(owner_compose ps --status running -q setup) ]]; do sleep 1; done
        [[ $(db_owner) == claimed ]] || fail 'Owner setup closed. Rerun the installer for a new link.' ;;
    *) fail 'The owner state is unavailable.' ;;
esac
echo "Relay is ready: https://$domain/admin"
