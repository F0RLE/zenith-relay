#!/bin/bash
set -euo pipefail
umask 077
export PATH=/usr/sbin:/usr/bin:/sbin:/bin

case ${1:-} in
    -h|--help)
        printf '%s\n' 'Usage: sudo ./relay-hosted.run [--domain DOMAIN] [--advanced]' \
            '       sudo ./new-relay-hosted.run --update | --maintain' \
            '       ./relay-hosted.run --check' \
            'Advanced options: --existing-proxy --postgres-dir DIR --data-dir DIR --public-ip ADDRESS'
        exit 0 ;;
    --check)
        [[ $# == 1 ]] || exit 2 ;;
    *)
        [[ $EUID == 0 ]] || { echo 'Run the installer with sudo.' >&2; exit 1; } ;;
esac

stage=$(mktemp -d /tmp/relay-hosted-run.XXXXXXXX)
trap 'rm -rf -- "$stage"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP
tail -n +@PAYLOAD_LINE@ -- "$0" > "$stage/payload"
(
    cd -- "$stage"
    printf '%s  payload\n' '@PAYLOAD_SHA256@' | sha256sum --strict --status -c -
) || { echo 'Installer payload checksum mismatch.' >&2; exit 1; }
mkdir -- "$stage/bundle"
tar --no-same-owner --no-same-permissions -xzf "$stage/payload" -C "$stage/bundle"
(
    cd -- "$stage/bundle"
    sha256sum --strict --quiet -c SHA256SUMS
) || { echo 'Installer file checksum mismatch.' >&2; exit 1; }
if [[ ${1:-} == --check ]]; then
    cat "$stage/bundle/release.json"
    echo 'Installer payload verified.'
else
    /bin/bash "$stage/bundle/deploy/installer/install.sh" "$@"
fi
exit 0
