#!/bin/bash
set -euo pipefail
umask 077
[[ $# == 3 && ${GITHUB_ACTIONS:-} == true && ${RUNNER_OS:-} == Linux ]] ||
    { echo 'Run this fixture on the disposable Ubuntu CI runner.' >&2; exit 2; }
[[ ! -e /etc/relay-hosted && ! -e /opt/relay-hosted && ! -e /var/lib/relay-hosted ]]
bundle=$(cd -- "$1" && pwd -P)
candidate=$(cd -- "$2" && pwd -P)
repo=$(cd -- "$(dirname -- "$0")/../../.." && pwd -P)
# shellcheck source=hosted/deploy/rolling/smoke-common.sh
. "$repo/hosted/deploy/rolling/smoke-common.sh"
fixture=$(mktemp -d /tmp/relay-hosted-native-XXXXXXXX)
domain=relay-native-ci.test
origin="https://$domain"
installer_pid='' observer_pid='' proxy_pid=''
cleanup() {
    local result=$?
    if [[ -n $observer_pid ]]; then
        rm -f -- "$fixture/observe"
        wait "$observer_pid" || true
    fi
    if [[ -n $installer_pid ]]; then
        kill -TERM "$installer_pid" 2>/dev/null || true
        wait "$installer_pid" 2>/dev/null || true
    fi
    if ((result)); then
        if [[ -f $fixture/setup.log ]]; then setup_log "$fixture/setup.log"; fi
        sudo journalctl --no-pager -n 40 -u relay-hosted-edge.service \
            -u 'relay-hosted-web@*.service' -u 'relay-hosted-transfers@*.service' || true
    fi
    sudo systemctl stop relay-hosted.target relay-hosted-setup.service 2>/dev/null || true
    if [[ -n $proxy_pid ]]; then
        kill "$proxy_pid" 2>/dev/null || true
        wait "$proxy_pid" 2>/dev/null || true
    fi
    [[ $fixture =~ ^/tmp/relay-hosted-native-[a-zA-Z0-9]{8}$ ]] && rm -rf -- "$fixture"
}
trap cleanup EXIT

install -m 0755 -- "$3" "$fixture/caddy"
sudo setcap cap_net_bind_service=ep "$fixture/caddy"
cat > "$fixture/TLS" <<EOF
{
	admin off
	skip_install_trust
	storage file_system "$fixture/tls"
	auto_https disable_redirects
}
https://$domain {
	bind 127.0.0.1
	tls internal
	reverse_proxy 127.0.0.1:1440
}
EOF
"$fixture/caddy" run --config "$fixture/TLS" --adapter caddyfile > "$fixture/tls.log" 2>&1 &
proxy_pid=$!
cert="$fixture/tls/pki/authorities/local/root.crt"
for ((i=0; i<30; i++)); do
    [[ ! -f $cert ]] || break
    kill -0 "$proxy_pid"
    sleep 1
done
[[ -s $cert ]]
https=(curl --disable --silent --show-error --noproxy '*' --max-time 5
       --cacert "$cert" --resolve "$domain:443:127.0.0.1")

mkdir "$fixture/baseline" "$fixture/candidate" "$fixture/broken"
cp -R -- "$bundle/." "$fixture/baseline/"
cp -R -- "$candidate/." "$fixture/candidate/"
# Keep the production DNS checks in the released artifact. In this fixture only,
# the external proxy and its CA above replace DNS, ingress and ACME.
sed -i '/^def verify_dns(host, edge, pinned):$/a\    if host == "relay-native-ci.test" and edge == "existing":\n        return' \
    "$fixture/"{baseline,candidate}"/deploy/installer/preflight.py"
archive() {
    local stage=$1
    (
        cd -- "$stage"
        find . -type f ! -name SHA256SUMS -print0 | LC_ALL=C sort -z |
            xargs -0 sha256sum > "$fixture/manifest"
        mv -T -- "$fixture/manifest" SHA256SUMS
    )
    cd -- "$repo"
    RELAY_FIXTURE_BUNDLE="$stage" bun -e \
        'import {packRun} from "./hosted/deploy/installer/pack.mjs"; console.log(packRun(process.env.RELAY_FIXTURE_BUNDLE).path)'
}
first=$(archive "$fixture/baseline")
second=$(archive "$fixture/candidate")
# The disposable log must remain readable only by the runner.
# shellcheck disable=SC2024
sudo -n env "CURL_CA_BUNDLE=$cert" bash "$first" --existing-proxy --domain "$domain" > "$fixture/setup.log" 2>&1 &
installer_pid=$!
await_setup_link "$fixture/setup.log"
manage=/opt/relay-hosted/rollout/manage.sh
edge_pid=$(systemctl show -p MainPID --value relay-hosted-edge.service)
db_pid=$(systemctl show -p MainPID --value postgresql@16-main.service)
[[ $db_pid =~ ^[1-9][0-9]*$ ]]
[[ $(active_slot) == blue ]]
if sudo -n env "CURL_CA_BUNDLE=$cert" bash "$second" --update; then exit 1; fi
sudo systemctl stop relay-hosted-setup.service
wait "$installer_pid" && exit 1
installer_pid=
sudo test ! -e /etc/relay-hosted/install-complete
[[ $(status "$origin/setup/owner") == 404 ]]

sudo -n env "CURL_CA_BUNDLE=$cert" bash "$second" --update
sudo test ! -e /etc/relay-hosted/install-complete
[[ $(active_slot) == green ]]
[[ $(systemctl show -p MainPID --value relay-hosted-edge.service) == "$edge_pid" ]]
[[ $(systemctl show -p MainPID --value postgresql@16-main.service) == "$db_pid" ]]

# shellcheck disable=SC2024
sudo -n env "CURL_CA_BUNDLE=$cert" bash "$second" > "$fixture/setup.log" 2>&1 &
installer_pid=$!
await_setup_link "$fixture/setup.log"
setup_pid=$(systemctl show -p MainPID --value relay-hosted-setup.service)
[[ $setup_pid =~ ^[1-9][0-9]*$ ]]
[[ $(sudo readlink "/proc/$setup_pid/exe") == "$(readlink -f /opt/relay-hosted/slots/green/server/zenith-relay-hosted)" ]]
finish_setup "$fixture/setup.log"
owner_read > /dev/null
sudo -n env "CURL_CA_BUNDLE=$cert" "$manage" rollback
[[ $(active_slot) == blue ]]
[[ $(status "$origin/setup/owner") == 404 && $(status "$origin/v1/models") == 404 ]]
for path in /health/ready /metrics /transfers/metrics; do [[ $(status "$origin$path") == 404 ]]; done
sudo test -S /run/relay-hosted-edge/admin.sock
if sudo -u relay-hosted-web test -r /run/relay-hosted-edge/admin.sock; then exit 1; fi

old_ref=$(sha256sum "$fixture/baseline/server/zenith-relay-hosted")
new_ref=$(sha256sum "$fixture/candidate/server/zenith-relay-hosted")
old_ref=${old_ref%% *}
new_ref=${new_ref%% *}
[[ $old_ref != "$new_ref" ]]
observe_start
sudo -n env "CURL_CA_BUNDLE=$cert" bash "$second" --update
observe_stop
[[ $(active_slot) == green && $(systemctl show -p MainPID --value relay-hosted-edge.service) == "$edge_pid" ]]
[[ $(systemctl show -p MainPID --value postgresql@16-main.service) == "$db_pid" ]]
if systemctl is-active --quiet relay-hosted-web@blue.service relay-hosted-transfers@blue.service; then exit 1; fi
[[ $("${https[@]}" --fail "$origin/assets/rollout-old.txt") == 'baseline asset' ]]
loaded=$(sha256sum /opt/relay-hosted/slots/green/server/zenith-relay-hosted)
[[ ${loaded%% *} == "$new_ref" ]]
sudo -n env "CURL_CA_BUNDLE=$cert" "$manage" status
curl --disable --noproxy '*' -fsS http://127.0.0.1:1450/transfers/metrics > "$fixture/transfers.metrics"
grep -qx 'relay_hosted_storage_ready 1' "$fixture/transfers.metrics"
sudo systemctl stop relay-hosted-transfers@green.service
[[ $(status "$origin/api/hosted/v1/public/config") == 200 ]]
# shellcheck disable=SC2024
if sudo -n env "CURL_CA_BUNDLE=$cert" "$manage" status > "$fixture/unready"; then exit 1; fi
grep -qx 'Transfers: not ready' "$fixture/unready"
if curl --disable --noproxy '*' -fsS http://127.0.0.1:1450/transfers/metrics >/dev/null; then exit 1; fi
sudo systemctl start relay-hosted-transfers@green.service
wait_for_fixture 30 sudo -n env "CURL_CA_BUNDLE=$cert" "$manage" status
sudo systemctl stop relay-hosted-recover.timer
# shellcheck disable=SC2024
if sudo -n env "CURL_CA_BUNDLE=$cert" "$manage" status > "$fixture/unready"; then exit 1; fi
grep -qx 'Recovery: not ready' "$fixture/unready"
[[ $(status "$origin/api/hosted/v1/public/config") == 200 ]]
sudo systemctl start relay-hosted-recover.timer
wait_for_fixture 30 sudo -n env "CURL_CA_BUNDLE=$cert" "$manage" status

# It passes package/schema preflight but cannot start its site.
cp -R -- "$fixture/candidate/." "$fixture/broken/"
rm -- "$fixture/broken/web/index.html"
broken=$(archive "$fixture/broken")
observe_start
if sudo -n env "CURL_CA_BUNDLE=$cert" bash "$broken" --update; then exit 1; fi
observe_stop
[[ $(active_slot) == green ]]

observe_start
web_pid=$(systemctl show -p MainPID --value relay-hosted-web@green.service)
transfer_pid=$(systemctl show -p MainPID --value relay-hosted-transfers@green.service)
sudo -n bash -c 'echo "$$" > "$1"; exec env "CURL_CA_BUNDLE=$2" "$3" rollback' \
    _ "$fixture/updater.pid" "$cert" "$manage" &
installer_pid=$!
routes=/opt/relay-hosted/rollout
await_promotion "$routes" blue
sudo kill -KILL "$(cat "$fixture/updater.pid")"
wait "$installer_pid" && exit 1
installer_pid=
wait_for_fixture 45 route_recovered "$routes" green
wait_for_fixture 45 systemctl is-active --quiet relay-hosted-recover.timer
observe_stop
[[ $(systemctl show -p MainPID --value relay-hosted-web@green.service) == "$web_pid" &&
    $(systemctl show -p MainPID --value relay-hosted-transfers@green.service) == "$transfer_pid" ]]
wait_for_fixture 75 test ! -e "$routes/retire.caddy"

# Start using only systemd's persistent enablement and the on-disk green route.
sudo systemctl stop relay-hosted.target
sudo systemctl start relay-hosted.target
wait_for_fixture 45 slot_is green
wait_for_fixture 30 sudo -n env "CURL_CA_BUNDLE=$cert" "$manage" status
owner_read > "$fixture/owner.after"
if systemctl is-active --quiet relay-hosted-web@blue.service relay-hosted-transfers@blue.service; then exit 1; fi
edge_pid=$(systemctl show -p MainPID --value relay-hosted-edge.service)

mkdir "$fixture/broken-edge"
cp -R -- "$fixture/candidate/." "$fixture/broken-edge/"
printf '\nnot-a-caddy-directive\n' >> "$fixture/broken-edge/deploy/installer/Caddyfile"
broken_edge=$(archive "$fixture/broken-edge")
if sudo -n env "CURL_CA_BUNDLE=$cert" bash "$broken_edge" --maintain; then exit 1; fi
[[ $(active_slot) == green && $(systemctl show -p MainPID --value postgresql@16-main.service) == "$db_pid" ]]
sudo test ! -e /opt/relay-hosted/maintenance-pending
owner_read > "$fixture/owner.after"

# Recreate the layout 1 deployment state with the same database and running release.
sudo systemctl disable --now relay-hosted-recover.timer
sudo systemctl stop relay-hosted.target relay-hosted-recover.service
sudo rm -- /etc/systemd/system/relay-hosted-recover.timer /etc/systemd/system/relay-hosted-recover.service
sudo sed -i 's/127.0.0.1:1449/127.0.0.1:1446/g' "$routes/active.caddy" /opt/relay-hosted/slots/green.env
sudo sed -i '/^http:\/\/127\.0\.0\.1:.*1450}/,/^}/d' "$routes/Caddyfile"
sudo rm -- "$routes/reload.lock"
printf '1\n' | sudo tee "$routes/version" >/dev/null
sudo systemctl daemon-reload
sudo systemctl start relay-hosted.target
wait_for_fixture 45 slot_is green
curl --disable --noproxy '*' -fsS http://127.0.0.1:1446/health/ready >/dev/null
edge_pid=$(systemctl show -p MainPID --value relay-hosted-edge.service)

sudo -n env "CURL_CA_BUNDLE=$cert" bash "$second" --maintain
[[ $(active_slot) == green && $(systemctl show -p MainPID --value relay-hosted-edge.service) != "$edge_pid" ]]
[[ $(systemctl show -p MainPID --value postgresql@16-main.service) == "$db_pid" ]]
[[ $(<"$routes/version") == 2 ]]
systemctl is-active --quiet relay-hosted-recover.timer
curl --disable --noproxy '*' -fsS http://127.0.0.1:1449/health/ready >/dev/null
if curl --disable --noproxy '*' -fsS http://127.0.0.1:1446/health/ready >/dev/null; then exit 1; fi
edge_pid=$(systemctl show -p MainPID --value relay-hosted-edge.service)

observe_start
sudo -n env "CURL_CA_BUNDLE=$cert" "$manage" rollback
observe_stop
[[ $(active_slot) == blue && $(systemctl show -p MainPID --value relay-hosted-edge.service) == "$edge_pid" ]]
if systemctl is-active --quiet relay-hosted-web@green.service relay-hosted-transfers@green.service; then exit 1; fi
loaded=$(sha256sum /opt/relay-hosted/slots/blue/server/zenith-relay-hosted)
[[ ${loaded%% *} == "$old_ref" ]]
owner_logout
echo 'Native installer smoke passed: setup, two builds, session, failed candidate, SIGKILL recovery, green start, maintenance, layout migration and rollback.'
