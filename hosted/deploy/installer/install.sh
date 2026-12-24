#!/bin/bash
set -euo pipefail
umask 077
export PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C.UTF-8
unset BASH_ENV ENV CDPATH

fail() { printf 'Relay: %s\n' "$*" >&2; exit 1; }
say() { printf '%s\n' "$*"; }
step() { say "==> $*"; }
exists() { [[ -e $1 || -L $1 ]]; }
ask() {
    local question=$1 name=$2
    [[ -t 0 ]] || fail "Interactive input required: $question"
    read -r -p "$question " "${name:?}" || fail 'Installation paused. Run the same installer to continue.'
}

[[ $EUID == 0 ]] || fail 'Run the installer with sudo.'
# shellcheck source=/dev/null
. /etc/os-release
[[ $ID == ubuntu && $VERSION_ID == 24.04 && $(uname -m) == x86_64 ]] ||
    fail 'This installer requires Ubuntu 24.04 x86-64.'
[[ -d /run/systemd/system && $(cat /proc/1/comm) == systemd ]] ||
    fail 'Start on a VPS with systemd.'
for command in python3 ss ip flock runuser systemd-sysusers; do
    command -v "$command" >/dev/null || fail "Missing $command. Use a standard Ubuntu Server image."
done

templates=$(cd -- "$(dirname -- "$0")" && pwd -P)
bundle=$(cd -- "$templates/../.." && pwd -P)
# shellcheck source=hosted/deploy/installer/manage.sh
. "$templates/manage.sh"
# shellcheck source=hosted/deploy/rolling/rollout.sh
. "$bundle/deploy/rolling/rollout.sh"
native_paths
case ${1:-} in
    --update|--maintain)
        [[ $# == 1 && -x $rollout_dir/manage.sh ]] ||
            fail "An existing rolling installation is required. Use $1 alone."
        if [[ $1 == --maintain ]]; then exec /bin/bash "$templates/manage.sh" maintain "$bundle"; fi
        if ! exists "$config/install-complete"; then
            exec /bin/bash "$templates/manage.sh" update-setup "$bundle"
        fi
        exec "$rollout_dir/manage.sh" update "$bundle" ;;
esac
layout=2
plan="$config/install-plan"
setup_unit=relay-hosted-setup.service
ids=(relay-hosted-web relay-hosted-api relay-hosted-setup relay-hosted-edge)
release=$(sha256sum "$bundle/SHA256SUMS")
release=${release%% *}
app="$prefix/releases/$release"
domain='' edge='' postgres_dir='' data='' public_ip=''
advanced=false
while (($#)); do
    case $1 in
        --domain|--postgres-dir|--data-dir|--public-ip)
            [[ $# -ge 2 && -n $2 && $2 != --* ]] || fail "Missing value for $1."
            case $1 in
                --domain) domain=$2 ;;
                --postgres-dir) postgres_dir=$2 ;;
                --data-dir) data=$2 ;;
                --public-ip) public_ip=$2 ;;
            esac
            shift ;;
        --advanced) advanced=true ;;
        --existing-proxy) edge=existing ;;
        *) fail "Unknown option: $1. Use --help." ;;
    esac
    shift
done

check() { python3 "$templates/preflight.py" "$@"; }
pg() { python3 "$templates/db.py" "$@"; }
[[ -z $domain ]] || domain=$(check domain "$domain")
[[ -z $public_ip ]] || public_ip=$(check address "$public_ip")
exec 9>/run/relay-hosted-install.lock
flock -n 9 || fail 'Another Relay installer is running.'
temp=
setup_running=false
cleanup() {
    if $setup_running; then systemctl stop "$setup_unit" >/dev/null 2>&1 || true; fi
    if [[ -n $temp ]]; then rm -rf -- "$temp"; fi
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP

first=true
if exists "$config"; then
    [[ -d $config && ! -L $config && -f $plan && ! -L $plan && $(stat -c %u:%a "$plan") == 0:600 ]] ||
        fail "$config is not an installation created by this installer."
    mapfile -t saved < "$plan"
    [[ ${#saved[@]} == 8 && ${saved[0]} == 2 && ${saved[1]} == "$release" ]] ||
        fail 'Use the same installer to resume. For a new release, use --update after setup.'
    [[ ( -z $domain || $domain == "${saved[2]}" ) && ( -z $edge || $edge == "${saved[3]}" ) &&
        ( -z $postgres_dir || $postgres_dir == "${saved[4]}" ) && ( -z $data || $data == "${saved[5]}" ) &&
        ( -z $public_ip || $public_ip == "${saved[6]}" ) ]] ||
        fail 'The installation already has different settings. Run without options to resume them.'
    domain=${saved[2]} edge=${saved[3]} postgres_dir=${saved[4]} data=${saved[5]} public_ip=${saved[6]} id=${saved[7]}
    first=false
    if [[ -f $config/install-complete ]]; then
        say "Relay is installed: https://$domain/admin"
        exit 0
    fi
    if rollout_has active.caddy; then
        rollout_read
        if [[ $current != "$release" ]] || rollout_unfinished || rollout_has retire.caddy; then
            fail 'An update was interrupted. Rerun the new installer with --update.'
        fi
    fi
    step "Resuming https://$domain"
else
    ! exists "$prefix" || fail "$prefix already exists. This installer does not adopt other deployments."
    for unit in "${units[@]}" relay-hosted-web.service relay-hosted-transfers.service; do
        # systemctl show needs an instance name for templates.
        unit=${unit/@.service/@blue.service}
        [[ $(systemctl show --property=LoadState --value "$unit" || true) == not-found ]] ||
            fail "$unit already exists. Use the existing Relay deployment."
    done
    for user in "${ids[@]}"; do
        if getent passwd "$user" >/dev/null || getent group "$user" >/dev/null; then
            fail "The system account $user already exists."
        fi
    done
    if getent group relay-hosted >/dev/null; then fail 'The relay-hosted group already exists.'; fi
    while [[ -z $domain ]]; do
        ask 'Relay domain (for example relay.example.com):' domain
        domain=$(check domain "$domain") || continue
    done
    if $advanced && [[ -t 0 ]]; then
        if [[ -z $edge ]]; then
            ask 'HTTPS [managed / existing proxy] (Enter: managed):' edge
            [[ -z $edge || $edge == managed || $edge == existing ]] ||
                fail 'Enter managed or existing.'
        fi
        [[ -n $postgres_dir ]] || ask 'Existing PostgreSQL credentials directory (Enter: create a local database):' postgres_dir
        [[ -n $data ]] || ask 'Data directory (Enter: /var/lib/relay-hosted):' data
        if [[ ${edge:-managed} == managed && -z $public_ip ]]; then
            ask 'Public IP for a server behind NAT (Enter: detect from interfaces):' public_ip
        fi
    fi
    edge=${edge:-managed}
    data=${data:-/var/lib/relay-hosted}
    id=$(tr -d '-' < /proc/sys/kernel/random/uuid)
fi
[[ $edge == managed || $edge == existing ]] || fail 'Invalid HTTPS mode.'
[[ $id =~ ^[a-f0-9]{32}$ && $(check domain "$domain") == "$domain" ]] || fail 'Invalid saved installation identity.'
[[ -z $public_ip || $edge == managed ]] || fail '--public-ip is only used with managed HTTPS.'
[[ -z $public_ip ]] || public_ip=$(check address "$public_ip")
check data "$data"
if $first; then
    ! exists "$data" || fail "$data already exists. Choose a new directory."
    if [[ -n $postgres_dir ]]; then
        check postgres "$postgres_dir"
        pg profile "$postgres_dir"
    fi
fi

check_port() {
    local port=$1 service=$2 rows pid line
    rows=$(ss -H -ltnp "sport = :$port")
    [[ -n $rows ]] || return 0
    if ! $first; then
        pid=$(systemctl show --property=MainPID --value "$service" || true)
        if [[ $pid =~ ^[1-9][0-9]*$ ]]; then
            while IFS= read -r line; do
                [[ $line == *"pid=$pid,"* ]] ||
                    fail "TCP $port is in use by another service. No listener was stopped."
            done <<< "$rows"
            return
        fi
    fi
    if [[ $service == relay-hosted-edge.service && $edge == managed ]]; then
        fail "TCP $port is already in use. Keep the existing proxy and run with --existing-proxy."
    fi
    fail "TCP $port is already in use. No listener was stopped."
}
step 'Checking DNS and listeners'
if [[ $edge == managed ]]; then
    check_port 80 relay-hosted-edge.service
    check_port 443 relay-hosted-edge.service
else
    check_port 1440 relay-hosted-edge.service
fi
for slot in blue green; do
    slot_ports "$slot"
    check_port "$web_port" "relay-hosted-web@$slot.service"
    check_port "$transfer_port" "relay-hosted-transfers@$slot.service"
done
check_port 1450 relay-hosted-edge.service
until check dns "$domain" "$edge" "$public_ip"; do
    ask 'Press Enter to recheck DNS (Ctrl+C to pause):' reply
done

if $first; then
    temp=$(mktemp -d /etc/.relay-hosted.XXXXXXXX)
    printf '%s\n' 2 "$release" "$domain" "$edge" "$postgres_dir" "$data" "$public_ip" "$id" > "$temp/install-plan"
    sed -e "s|^public_origin = .*|public_origin = \"https://$domain\"|" \
        -e "s|^admin_rp_id = .*|admin_rp_id = \"$domain\"|" \
        -e 's|^# web_api_intake = true$|web_api_intake = true|' \
        "$bundle/server/config.example.toml" > "$temp/config.toml"
    mv -T --no-clobber -- "$temp" "$config"
    [[ ! -d $temp ]] || fail "$config appeared during preflight."
    temp=
fi

step 'Preparing Ubuntu packages'
packages=(ca-certificates curl libssl3t64 libzstd1 postgresql-client-16)
[[ -n $postgres_dir ]] || packages+=(postgresql-16)
missing=()
for package in "${packages[@]}"; do
    [[ $(dpkg-query -W -f '${db:Status-Status}' "$package" 2>/dev/null || :) == installed ]] || missing+=("$package")
done
if ((${#missing[@]})) || [[ ! -x $prefix/caddy ]]; then
    apt-get update
fi
if ((${#missing[@]})); then
    DEBIAN_FRONTEND=noninteractive NEEDRESTART_MODE=l \
        apt-get -y --no-install-recommends --no-upgrade install "${missing[@]}"
fi

step 'Staging Relay and service accounts'
if ! exists "$prefix"; then mkdir -m 0755 -- "$prefix"; fi
[[ -d $prefix && ! -L $prefix && $(stat -c %u:%a "$prefix") == 0:755 ]] ||
    fail "Expected a root-owned $prefix directory (0755)."
install -d -m 0755 -- "$prefix/releases" "$prefix/slots" "$rollout_dir"
native_stage "$bundle" "$release" || fail 'Cannot stage the initial bundle.'
install -m 0755 -- "$templates/manage.sh" "$rollout_dir/manage.sh"
install -m 0644 -- "$templates/Caddyfile" "$bundle/deploy/rolling/"{rollout.sh,version} "$rollout_dir/"
native_ports
rollout_init "$release"
rollout_reload_lock
if ! exists "$prefix/caddy"; then
    # Extract the signed Ubuntu package without starting or modifying caddy.service.
    temp=$(mktemp -d "$prefix/.edge.XXXXXXXX")
    native_download_edge "$temp"
    ln -T "$temp/caddy" "$prefix/caddy"
    rm -rf -- "$temp"
    temp=
fi
[[ -x $prefix/caddy && ! -L $prefix/caddy ]] || fail 'Expected the installed Caddy executable.'
systemd-sysusers "$app/deploy/systemd/relay-hosted-users.conf" "$templates/users.conf"
chown root:relay-hosted "$config"
chmod 0750 "$config"
chown root:relay-hosted "$config/config.toml"
chmod 0640 "$config/config.toml"

mkdir_private() {
    local path=$1 owner=$2 group=$3 mode=$4
    if ! exists "$path"; then install -d -o "$owner" -g "$group" -m "$mode" "$path"; fi
    [[ -d $path && ! -L $path && $(stat -c %U:%G:%a "$path") == "$owner:$group:${mode#0}" ]] ||
        fail "Unexpected owner or permissions on $path."
}
mkdir_private "$data" root root 0755
mkdir_private "$config/branding" root relay-hosted 0750
mkdir_private "$data/vault" relay-hosted-api relay-hosted-api 0700
mkdir_private "$data/edge" relay-hosted-edge relay-hosted-edge 0700

step 'Preparing the dedicated PostgreSQL database'
if ! exists "$credentials"; then
    port=5432
    if [[ -z $postgres_dir ]]; then
        cluster=$(pg_lsclusters --no-header 16 main)
        if [[ -z $cluster ]]; then
            pg_createcluster --start 16 main
            cluster=$(pg_lsclusters --no-header 16 main)
        fi
        read -r version name port status _ <<< "$cluster"
        [[ $version == 16 && $name == main && $status == online && $port =~ ^[0-9]+$ ]] ||
            fail 'PostgreSQL 16/main is not online. Start it or use a dedicated existing database.'
    fi
    temp=$(mktemp -d "$config/.credentials.XXXXXXXX")
    pg credentials "$temp" "${id:0:16}" "$port" "$postgres_dir"
    for spec in web:relay-hosted-web setup:relay-hosted-setup api:relay-hosted-api; do
        location=${spec%:*} user=${spec#*:}
        chown "root:$user" "$temp/$location"
        chmod 0750 "$temp/$location"
        chown "$user:$user" "$temp/$location/"*
        chmod 0400 "$temp/$location/"*
    done
    chmod 0400 "$temp/migrator/db-url"
    chown root:relay-hosted "$temp"
    chmod 0750 "$temp"
    mv -T --no-clobber -- "$temp" "$credentials"
    [[ ! -d $temp ]] || fail 'Credential directory appeared during setup.'
    temp=
fi
[[ -d $credentials && ! -L $credentials ]] || fail 'Expected the private credentials directory.'
[[ -n $postgres_dir ]] || pg provision
db() { pg psql "$@"; }
runtime=$(pg role runtime)
setup=$(pg role setup)
vault=$(pg role vault)

if [[ ! -f $config/db-selected ]]; then
    empty=$(db -c "SELECT current_setting('server_version_num')::int >= 160000
        AND current_database() NOT IN ('postgres','template0','template1')
        AND NOT EXISTS (SELECT FROM pg_roles WHERE rolname=current_user
            AND (rolsuper OR rolcreaterole OR rolcreatedb OR rolreplication OR rolbypassrls))
        AND NOT EXISTS (SELECT FROM pg_namespace
            WHERE nspname NOT IN ('information_schema','public') AND nspname !~ '^pg_')
        AND NOT EXISTS (SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='public')
        AND NOT EXISTS (SELECT FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace WHERE n.nspname='public')")
    [[ $empty == t ]] || fail 'Provide an empty dedicated PostgreSQL database (16+) with a limited migrator login.'
    : > "$config/db-selected"
fi

step 'Applying migrations and verifying the vault'
ZENITH_RELAY_HOSTED_CONFIG="$config/config.toml" ZENITH_RELAY_HOSTED_DATABASE_URL_FILE="$credentials/migrator/db-url" \
    "$app/server/zenith-relay-hosted" migrate --workspace
db -1 -v "runtime_role=$runtime" -v "setup_role=$setup" -v "vault_role=$vault" \
    -f "$app/deploy/installer/grants.sql"
runuser -u relay-hosted-api -- env ZENITH_RELAY_HOSTED_CONFIG="$config/config.toml" \
    ZENITH_RELAY_HOSTED_DATABASE_URL_FILE="$credentials/api/vault-db-url" \
    ZENITH_RELAY_HOSTED_VAULT_KEY_FILE="$credentials/api/vault-key" \
    "$app/server/zenith-relay-hosted" vault-check --vault-dir "$data/vault"

step 'Starting Relay services'
native_edge
temp=$(mktemp -d "$unit_dir/.relay-hosted.XXXXXXXX")
native_templates "$bundle" "$temp"
for unit in "${units[@]}"; do
    chmod 0644 "$temp/$unit"
    if exists "$unit_dir/$unit"; then
        if [[ ! -f $unit_dir/$unit || -L $unit_dir/$unit ]] || ! cmp -s "$temp/$unit" "$unit_dir/$unit"; then
            fail "$unit_dir/$unit is already present and differs. No unit was replaced."
        fi
    else
        ln -T "$temp/$unit" "$unit_dir/$unit"
    fi
    rm -- "$temp/$unit"
done
rmdir -- "$temp"
temp=
native_point_slot "$active" "$current"
native_verify_units
systemctl daemon-reload
ops_start "$active" "$current"
systemctl enable relay-hosted-edge.service
systemctl enable --now relay-hosted.target
systemctl start relay-hosted-edge.service
systemctl enable --now --quiet relay-hosted-recover.timer
wait_for 30 ops_ready "$active" ||
    fail 'Relay is not ready. Check the website and vault worker journals.'
if ! wait_for 15 ops_recovery_ready || ! wait_for 15 rollout_routed "$active"; then
    fail 'The private edge route or recovery service is not ready. Check the Caddy and recovery journals.'
fi
if [[ $edge == existing ]]; then
    say "Point the existing HTTPS site https://$domain to http://127.0.0.1:1440."
    say 'Preserve the Host header. Disable caching, request replay and credential logging for Relay.'
fi
step "Checking trusted HTTPS for $domain"
until wait_for 120 rollout_public "$active"; do
    if [[ $edge == managed ]]; then
        say 'HTTPS is not ready. Check DNS, inbound TCP 80/443 and journalctl -u relay-hosted-edge.'
    else
        say 'The domain did not reach this Relay with a trusted certificate. Check the proxy upstream and Host.'
    fi
    ask 'Press Enter to recheck HTTPS (Ctrl+C to pause):' reply
done

owner_state() {
    db -c 'SELECT setup_state FROM relay_hosted.installations WHERE singleton'
}
setup_code() {
    local code
    local files=(/run/relay-hosted-setup/code/relay-setup-*)
    [[ -f ${files[0]} && ${#files[@]} == 1 && -S /run/relay-hosted-setup/owner.sock ]] || return 1
    code=$(runuser -u relay-hosted-setup -- cat -- "${files[0]}") || return 1
    [[ $code =~ ^[a-f0-9]{64}$ ]] || return 1
    printf '%s' "$code"
}
code_ready() { code=$(setup_code); }
while true; do
    owner=$(owner_state)
    [[ $owner != claimed ]] || break
    [[ $owner == unclaimed ]] || fail 'The owner state is unavailable.'
    setup_running=true
    systemctl start "$setup_unit"
    if wait_for 15 code_ready && "${https[@]}" "https://$domain/setup/owner" &&
        "${https[@]}" "https://$domain/admin/login?setup=owner"; then
        printf 'Open this private link to finish setup in your browser (3 minutes):\nhttps://%s/admin/login?setup=owner#owner-setup=%s\n' "$domain" "$code"
        unset code
        say 'Keep this installer open until the admin panel opens.'
        while systemctl is-active --quiet "$setup_unit"; do sleep 1; done
    else
        fail 'Owner setup is unavailable. See journalctl -u relay-hosted-setup and rerun the installer.'
    fi
    setup_running=false
    owner=$(owner_state)
    [[ $owner != claimed ]] || break
    ask 'The link expired or setup was interrupted. Press Enter for a new link:' reply
done
: > "$config/install-complete"
sync -f "$config"
say "Relay is ready: https://$domain/admin"
