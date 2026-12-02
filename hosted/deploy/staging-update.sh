#!/bin/bash
# Run through the operator's existing SSH connection. The archive arrives on stdin.
set -euo pipefail
umask 077
export PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C.UTF-8
unset BASH_ENV ENV CDPATH
fail() { printf 'Relay staging: %s\n' "$*" >&2; exit 1; }

[[ $# == 3 && $EUID == 0 && $2 =~ ^[a-f0-9]{40}$ && $3 =~ ^[a-f0-9]{64}$ ]] ||
    fail 'Expected the staging domain, revision and archive checksum over an operator connection.'
domain=$1 revision=$2 archive_sha=$3
prefix=/opt/relay-hosted
config=/etc/relay-hosted
manager=$prefix/rollout/manage.sh
[[ -f $config/install-complete && ! -L $config/install-complete &&
    -f $config/install-plan && ! -L $config/install-plan &&
    $(stat -c %u:%a "$config/install-plan") == 0:600 && -x $manager ]] ||
    fail 'The Ubuntu rolling installation must complete first-owner setup first.'
mapfile -t plan < "$config/install-plan"
[[ ${#plan[@]} == 8 && ${plan[0]} == 2 && ${plan[2]} == "$domain" ]] ||
    fail 'The SSH target is not the requested Relay staging installation.'

exec 7>/run/relay-hosted-staging.lock
flock -n 7 || fail 'A staging promotion is already running.'
status=$("$manager" status) || fail 'Restore the current Relay slot before promoting.'
[[ $status != *'Inactive slot retirement pending.'* ]] ||
    fail 'Finish retiring the inactive slot before promoting.'
stage=$(mktemp -d /tmp/relay-hosted-staging.XXXXXXXX)
trap 'rm -rf -- "$stage"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP
cat > "$stage/installer.zip"
(
    cd -- "$stage"
    printf '%s  installer.zip\n' "$archive_sha" | sha256sum --strict --status -c -
) || fail 'Archive checksum changed in transit.'

python3 - "$stage" <<'PY'
import re
import shutil
import sys
import zipfile
from pathlib import Path

root = Path(sys.argv[1])
with zipfile.ZipFile(root / "installer.zip") as archive:
    if sorted(archive.namelist()) != ["SHA256SUMS", "relay-hosted.run"]:
        sys.exit("Unexpected files in the Ubuntu installer artifact.")
    if archive.getinfo("SHA256SUMS").file_size > 128:
        sys.exit("Unexpected installer checksum manifest size.")
    sums = archive.read("SHA256SUMS")
    if not re.fullmatch(rb"[a-f0-9]{64}  relay-hosted\.run\n", sums):
        sys.exit("Invalid installer checksum manifest.")
    installer = archive.getinfo("relay-hosted.run")
    if not 0 < installer.file_size <= 128 * 1024 * 1024:
        sys.exit("Unexpected installer size.")
    (root / "SHA256SUMS").write_bytes(sums)
    with archive.open(installer) as source, (root / installer.filename).open("xb") as dest:
        shutil.copyfileobj(source, dest)
PY
(cd -- "$stage" && sha256sum --strict -c SHA256SUMS) || fail 'Installer checksum mismatch.'

verify_revision() {
    python3 -c '
import json, sys
release, _ = json.JSONDecoder().raw_decode(sys.stdin.read())
if release["revision"] != sys.argv[1] or release["dirty"] is not False or release["web"] != "web":
    sys.exit("Release metadata does not match the checked Hosted revision.")
' "$revision"
}
/bin/bash "$stage/relay-hosted.run" --check | verify_revision
# The installer checks the exact database schema before switching slots.
/bin/bash "$stage/relay-hosted.run" --update
status=$("$manager" status)
printf '%s\n' "$status"
[[ $status =~ ^Active:\ (blue|green)\  && $status != *'Inactive slot retirement pending.'* ]] ||
    fail 'Could not verify the completed switch.'
verify_revision < "$prefix/slots/${BASH_REMATCH[1]}/release.json"
