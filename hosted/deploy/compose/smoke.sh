#!/bin/bash
set -euo pipefail
umask 077

[[ ( $# == 2 || $# == 3 && $3 == --text-api ) && ${GITHUB_ACTIONS:-} == true && ${RUNNER_OS:-} == Linux ]] ||
    { echo 'Run this fixture on the disposable Linux CI runner.' >&2; exit 2; }
package=$(cd -- "$1" && pwd -P)
candidate=$(cd -- "$2" && pwd -P)
text_options=()
models_status=404
if [[ ${3:-} == --text-api ]]; then text_options=(--text-api); models_status=401; fi
repo=$(cd -- "$(dirname -- "$0")/../../.." && pwd -P)
# shellcheck source=hosted/deploy/rolling/smoke-common.sh
. "$repo/hosted/deploy/rolling/smoke-common.sh"
bash "$package/install.sh" --check
bash "$candidate/install.sh" --check
fixture=$(mktemp -d /tmp/relay-hosted-compose-XXXXXXXX)
installer_pid='' observer_pid='' foreign_tag=''
legacy_tags=()
compose() { docker compose --env-file .relay/compose.env -f compose.yaml --profile '*' "$@"; }
cleanup() {
    local status=$?
    if ((status)) && [[ -f $fixture/setup.log ]]; then
        setup_log "$fixture/setup.log"
    fi
    if [[ -n $observer_pid ]]; then
        rm -f -- "$fixture/observe"
        wait "$observer_pid" || true
    fi
    if [[ -n $installer_pid ]]; then
        kill -TERM "$installer_pid" 2>/dev/null || true
        wait "$installer_pid" 2>/dev/null || true
    fi
    if [[ -f .relay/compose.env ]]; then
        if ((status)); then compose ps -a || true; compose logs --tail 30 || true; fi
        compose down --timeout 10 || true
    fi
    if [[ -n $foreign_tag ]]; then docker image rm "$foreign_tag" >/dev/null || true; fi
    if ((${#legacy_tags[@]})); then docker image rm "${legacy_tags[@]}" >/dev/null || true; fi
    # Containers own the bind mounts; the whole fixture is under the disposable runner's temp dir.
    [[ $fixture =~ ^/tmp/relay-hosted-compose-[a-zA-Z0-9]{8}$ ]] && sudo rm -rf -- "$fixture"
}
trap cleanup EXIT
cd -- "$fixture"
package_sums() { sha256sum Caddyfile compose.yaml install.sh release-info relay-hosted-image.tar.gz rollout.sh version > SHA256SUMS; }
prepare_fixture() (
    local source=$1
    cd -- "$2"
    cp -- "$source/"{Caddyfile,compose.yaml,install.sh,release-info,rollout.sh,version,relay-hosted-image.tar.gz} .
    sed -i '/^[[:space:]]*route {/i\	tls internal' Caddyfile
    chmod 0600 Caddyfile rollout.sh
    sed -i 's/"80:8080", "443:8443"/"127.0.0.1:80:8080", "127.0.0.1:443:8443"/' compose.yaml
    grep -Fq '"127.0.0.1:80:8080", "127.0.0.1:443:8443"' compose.yaml
    package_sums
)
prepare_fixture "$package" "$fixture"
mkdir new
prepare_fixture "$candidate" "$fixture/new"

# Prove that the installer can load the archive, not just reuse the image left by the build.
image=$(sed -n '2p' release-info)
if docker image inspect "$image" >/dev/null 2>&1; then docker image rm "$image"; fi
domain=relay-ci.test
origin="https://$domain"
bash install.sh --domain "$domain" --start-only "${text_options[@]}"
cert="$fixture/root.crt"
export CURL_CA_BUNDLE="$cert"
https=(curl --disable --silent --show-error --noproxy '*' --max-time 5
       --cacert "$cert" --resolve "$domain:443:127.0.0.1")
for ((i=0; i<30; i++)); do
    if compose exec -T edge cat /var/lib/relay-edge/pki/authorities/local/root.crt > "$cert" 2>/dev/null &&
        "${https[@]}" --fail "$origin/api/hosted/v1/public/config" > public.json 2>/dev/null; then
        break
    fi
    sleep 1
done
python3 -c 'import json; assert json.load(open("public.json"))["data"]["registration_open"] is False'
"${https[@]}" --fail "$origin/docs" >/dev/null
redirect=$(curl --disable --silent --show-error --noproxy '*' --max-time 5 \
    --resolve "$domain:80:127.0.0.1" --output /dev/null --write-out '%{redirect_url}' "http://$domain/docs")
[[ $redirect == "$origin/docs" ]]
for path in /health/ready /metrics /transfers/metrics /text/metrics /setup/owner /setup/recovery /api/hosted/v1/transfer/status; do
    [[ $(status "$origin$path") == 404 ]]
done
[[ $(status "$origin/v1/models") == "$models_status" ]]
if ((${#text_options[@]})); then
    grep -qx 'RELAY_HOSTED_TEXT_API=true' .relay/compose.env
    bash install.sh --status > "$fixture/ready"
    grep -qx 'Text API and model checks: ready' "$fixture/ready"
    compose exec -T edge curl -fsS http://127.0.0.1:1450/text/metrics > "$fixture/text.metrics"
    grep -qx 'relay_hosted_storage_ready 1' "$fixture/text.metrics"
    for service in text-blue qualifier-blue; do
        compose exec -T "$service" test -r /run/relay/role/db-url
        compose exec -T "$service" test ! -w /var/lib/relay-vault
        [[ -z $(docker port "$(compose ps -q "$service")") ]]
    done
else
    [[ -z $(compose ps -a -q text-blue qualifier-blue) ]]
    ! grep -q '^RELAY_HOSTED_TEXT_API=' .relay/compose.env
fi
[[ -z $(docker port "$(compose ps -q db)") ]]
compose exec -T web-blue test ! -e /run/relay/credentials/vault-key
compose exec -T web-blue test ! -e /run/relay/postgres-tls/server.key
compose exec -T web-blue test ! -e /run/caddy-admin/admin.sock
compose exec -T web-blue test ! -w /etc/relay/rollout
compose exec -T edge test ! -e /run/relay/credentials
compose exec -T edge test -S /run/caddy-admin/admin.sock
compose exec -T recovery test ! -e /var/run/docker.sock
compose exec -T recovery test ! -e /etc/relay/config.toml
[[ $(active_slot) == blue ]]

# Exercise libpq with the same trust anchor as the shipped server.
compose exec -T web-blue python3 - <<'PY'
import socket
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, "deploy/installer")
import db

_, env = db.read_url(Path("/run/relay/credentials/db-url"))
psql = [db.PSQL, "-XAtqw", "-c", "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()"]
env["PGCONNECT_TIMEOUT"] = "5"
assert subprocess.check_output(psql, env=env, text=True).strip() == "t"
for overrides, reason in (
    ({"PGSSLMODE": "disable"}, "no encryption"),
    ({"PGHOST": "wrong-db.test", "PGHOSTADDR": socket.gethostbyname("db")}, "does not match"),
    ({"PGSSLROOTCERT": "/etc/ssl/certs/ca-certificates.crt"}, "certificate verify failed"),
):
    result = subprocess.run(psql, env=env | overrides, capture_output=True, text=True)
    assert result.returncode != 0 and reason in result.stderr, reason
PY

id=$(sed -n 's/^RELAY_HOSTED_ID=//p' .relay/compose.env)
[[ $id =~ ^[a-f0-9]{32}$ ]]
installation_id() {
    compose exec -T -u postgres db psql -XAtqw -v ON_ERROR_STOP=1 -d "relay_${id:0:16}" \
        -c 'SELECT id FROM relay_hosted.installations WHERE singleton'
}
before=$(installation_id)
[[ $before =~ ^[a-f0-9-]{36}$ ]]

# The installer opens setup only after the trusted HTTPS probe and closes it on interruption.
# Its one-use link stays in the disposable file, never in the job log.
CURL_CA_BUNDLE="$cert" bash install.sh > setup.log 2>&1 &
installer_pid=$!
await_setup_link "$fixture/setup.log"
[[ $(status "$origin/setup/owner") == 200 ]]
[[ $(status -X POST -H "Origin: $origin" "$origin/api/hosted/v1/setup/start") == 403 ]]
compose exec -T edge test ! -e /run/relay-code
kill -TERM "$installer_pid"
if wait "$installer_pid"; then
    echo 'First-owner setup did not report interruption.' >&2
    exit 1
fi
installer_pid=
[[ $(status "$origin/setup/owner") == 404 ]]

# Claim the owner on the original slot and retain the browser session for both switches.
CURL_CA_BUNDLE="$cert" bash install.sh > setup.log 2>&1 &
installer_pid=$!
finish_setup "$fixture/setup.log"
edge_id=$(compose ps -q edge)
ingress_id=$(compose ps -q ingress)
db_id=$(compose ps -q db)
recovery_id=$(compose ps -q recovery)
old_ref=$(sed -n '3p' release-info)
new_ref=$(sed -n '3p' new/release-info)
arch=$(head -n 1 release-info)
tag=$(sed -n '2p' new/release-info)
[[ $old_ref != "$new_ref" ]]
"${https[@]}" --fail "$origin/assets/rollout-old.txt" > "$fixture/asset.before"
grep -qx 'baseline asset' "$fixture/asset.before"

observe_start
CURL_CA_BUNDLE="$cert" bash install.sh --update "$fixture/new"
observe_stop
[[ $(active_slot) == green ]]
[[ $(compose ps -q edge) == "$edge_id" && $(compose ps -q db) == "$db_id" &&
    $(compose ps -q recovery) == "$recovery_id" && $(compose ps -q ingress) == "$ingress_id" ]]
[[ -z $(compose ps --status running -q web-blue transfers-blue) ]]
"${https[@]}" --fail "$origin/assets/rollout-old.txt" > "$fixture/asset.after"
cmp -s "$fixture/asset.before" "$fixture/asset.after"
green_web=$(compose ps -q web-green)
green_transfers=$(compose ps -q transfers-green)
[[ $(docker inspect --format '{{.Image}}' "$green_web") == "$new_ref" &&
    $(docker inspect --format '{{.Image}}' "$green_transfers") == "$new_ref" ]]
if ((${#text_options[@]})); then
    [[ -z $(compose ps -a -q text-blue qualifier-blue) ]]
    for service in text-green qualifier-green; do
        [[ $(docker inspect --format '{{.Image}}' "$(compose ps -q "$service")") == "$new_ref" ]]
    done
    [[ $(status "$origin/v1/models") == 401 ]]
    compose stop qualifier-green
    if bash install.sh --status > "$fixture/unready"; then exit 1; fi
    grep -qx 'Text API or model checks: not ready' "$fixture/unready"
    [[ $(status "$origin/v1/models") == 401 ]]
    compose start qualifier-green
    wait_for_fixture 40 bash install.sh --status
fi
compose exec -T edge curl -fsS http://127.0.0.1:1450/transfers/metrics > "$fixture/transfers.metrics"
grep -qx 'relay_hosted_storage_ready 1' "$fixture/transfers.metrics"
compose stop transfers-green
[[ $(status "$origin/api/hosted/v1/public/config") == 200 ]]
if bash install.sh --status > "$fixture/unready"; then exit 1; fi
grep -qx 'Transfers: not ready' "$fixture/unready"
if compose exec -T edge curl -fsS http://127.0.0.1:1450/transfers/metrics >/dev/null; then exit 1; fi
compose start transfers-green
wait_for_fixture 30 bash install.sh --status
compose stop recovery
if bash install.sh --status > "$fixture/unready"; then exit 1; fi
grep -qx 'Recovery: not ready' "$fixture/unready"
[[ $(status "$origin/api/hosted/v1/public/config") == 200 ]]
compose start recovery
wait_for_fixture 30 bash install.sh --status

mkdir broken empty-build
cp -- {Caddyfile,compose.yaml,install.sh,rollout.sh,version} broken/
broken_tag="relay-hosted:$(printf '%s' "$image unready" | sha256sum | cut -c1-24)-$arch"
docker build --build-arg "BASE=$tag" --tag "$broken_tag" -f - empty-build <<'DOCKERFILE'
ARG BASE
FROM ${BASE}
USER 0:0
RUN rm -- web/index.html
USER 10001:10001
DOCKERFILE
printf '%s\n' "$arch" "$broken_tag" "$(docker image inspect --format '{{.Id}}' "$broken_tag")" > broken/release-info
docker image save "$broken_tag" | gzip -n -1 > broken/relay-hosted-image.tar.gz
(cd broken && package_sums)
broken_ref=$(sed -n '3s/^sha256://p' broken/release-info)
foreign_id=$(tr -d '-' < /proc/sys/kernel/random/uuid)
foreign_tag="relay-hosted-$foreign_id:slot-$broken_ref"
docker image tag "$broken_tag" "$foreign_tag"
docker image rm "$broken_tag"
observe_start
if CURL_CA_BUNDLE="$cert" bash install.sh --update "$fixture/broken"; then exit 1; fi
observe_stop
[[ $(active_slot) == green ]]
[[ -z $(compose ps --status running -q web-blue transfers-blue) ]]
if docker image inspect "relay-hosted-$id:slot-$broken_ref" >/dev/null 2>&1; then exit 1; fi
[[ $(docker image inspect --format '{{.Id}}' "$foreign_tag") == "sha256:$broken_ref" ]]

observe_start
bash install.sh --rollback &
installer_pid=$!
routes="$fixture/.relay/rollout"
await_promotion "$routes" blue
kill -KILL "$installer_pid"
wait "$installer_pid" && exit 1
installer_pid=
wait_for_fixture 45 route_recovered "$routes" green
observe_stop
[[ $(compose ps -q web-green) == "$green_web" && $(compose ps -q transfers-green) == "$green_transfers" ]]
bash install.sh --recover

web_started=$(docker inspect --format '{{.State.StartedAt}}' "$green_web")
transfer_started=$(docker inspect --format '{{.State.StartedAt}}' "$green_transfers")
compose restart --no-deps edge
wait_for_fixture 30 slot_is green
wait_for_fixture 30 bash install.sh --status
[[ $(compose ps -q ingress) == "$ingress_id" &&
    $(docker inspect --format '{{.State.StartedAt}}' "$green_web") == "$web_started" &&
    $(docker inspect --format '{{.State.StartedAt}}' "$green_transfers") == "$transfer_started" ]]
owner_read > "$fixture/owner.after"

cp .relay/compose.env before.env
sudo systemctl restart docker.service
wait_for_fixture 60 slot_is green
wait_for_fixture 30 bash install.sh --status
cmp -s before.env .relay/compose.env
[[ $(installation_id) == "$before" ]]
[[ $(compose ps -q edge) == "$edge_id" && $(compose ps -q db) == "$db_id" &&
    $(compose ps -q ingress) == "$ingress_id" ]]
owner_read > "$fixture/owner.after"
[[ $(status "$origin/setup/owner") == 404 ]]

# Let a valid checksummed package fail when its new edge starts; restore the old tools.
mkdir broken-edge
prepare_fixture "$candidate" "$fixture/broken-edge"
sed -i 's/command: \[run, --config, \/etc\/relay\/Caddyfile, --adapter, caddyfile\]/command: [run, --config, \/missing\/Caddyfile, --adapter, caddyfile]/' \
    broken-edge/compose.yaml
grep -Fq '/missing/Caddyfile' broken-edge/compose.yaml
(cd broken-edge && package_sums)
if bash broken-edge/install.sh --maintain "$fixture"; then exit 1; fi
cmp -s before.env .relay/compose.env
[[ $(active_slot) == green && $(compose ps -q db) == "$db_id" ]]
[[ ! -e .relay/maintenance-pending ]]
owner_read > "$fixture/owner.after"

if ((${#text_options[@]})); then
    observe_start
    bash install.sh --rollback
    observe_stop
    [[ $(active_slot) == blue && $(status "$origin/v1/models") == 401 ]]
    [[ -z $(compose ps -a -q text-green qualifier-green) ]]
    for service in text-blue qualifier-blue; do
        [[ $(docker inspect --format '{{.Image}}' "$(compose ps -q "$service")") == "$old_ref" ]]
    done
    owner_logout
    echo 'Compose text smoke passed: scoped workers, private metrics, update, crash recovery, restart and rollback.'
    exit 0
fi

# Recreate the layout 1 deployment state with the same database and running release.
compose stop recovery edge
compose rm -fs recovery web-green transfers-green
compose rm -f edge
compose rm -fs ingress
old_digest=${old_ref#sha256:}
new_digest=${new_ref#sha256:}
legacy_tags=("relay-hosted:slot-$old_digest" "relay-hosted:slot-$new_digest")
docker image tag "$old_ref" "${legacy_tags[0]}"
docker image tag "$new_ref" "${legacy_tags[1]}"
sed -i -e 's/RELAY_HOSTED_LAYOUT=2/RELAY_HOSTED_LAYOUT=1/' \
    -e "s/relay-hosted-$id:slot-/relay-hosted:slot-/" .relay/compose.env
sed -i -e '/^  recovery:$/,/^  setup:$/ { /^  setup:$/!d; }' \
    -e '/^  ingress:$/,/^  edge:$/ { /^  edge:$/!d; }' \
    -e '/^  edge:$/,/^  setup:$/ s/^    network_mode: service:ingress$/    networks: [edge, storage]\n    ports: ["127.0.0.1:80:8080", "127.0.0.1:443:8443"]/' \
    -e 's/network_mode: service:ingress$/network_mode: service:edge/' \
    -e 's/127.0.0.1:1449/127.0.0.1:1446/g' compose.yaml
sed -i '/^http:\/\/127\.0\.0\.1:.*1450}/,/^}/d' Caddyfile
sed -i 's/127.0.0.1:1449/127.0.0.1:1446/g' "$routes/active.caddy"
rm -- "$routes/reload.lock"
printf '1\n' > version
package_sums
compose up -d --no-deps --pull never edge
RELAY_HOSTED_IMAGE_GREEN="${legacy_tags[1]}" compose up -d --no-deps --pull never web-green transfers-green
wait_for_fixture 45 slot_is green
compose exec -T edge curl -fsS http://127.0.0.1:1446/health/ready >/dev/null
edge_id=$(compose ps -q edge)

bash "$fixture/new/install.sh" --maintain "$fixture"
[[ $(active_slot) == green && $(compose ps -q edge) != "$edge_id" && $(compose ps -q db) == "$db_id" ]]
[[ $(installation_id) == "$before" && $(docker inspect --format '{{.Image}}' "$(compose ps -q web-green)") == "$new_ref" ]]
[[ $(<version) == 2 && -n $(compose ps -q recovery) && -n $(compose ps -q ingress) ]]
compose exec -T edge curl -fsS http://127.0.0.1:1449/health/ready >/dev/null
if compose exec -T edge curl -fsS http://127.0.0.1:1446/health/ready >/dev/null; then exit 1; fi
observe_start
bash install.sh --rollback
observe_stop
[[ $(active_slot) == blue && $(docker inspect --format '{{.Image}}' "$(compose ps -q web-blue)") == "$old_ref" ]]
owner_logout
echo 'Compose smoke passed: setup, two builds, session, SIGKILL recovery, Caddy and Docker restarts, maintenance, layout migration and rollback.'
