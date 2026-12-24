#!/bin/bash
set -euo pipefail
umask 077

[[ $# == 2 ]] || { echo 'Usage: bash pack.sh BUNDLE NEW_OUTPUT_DIR' >&2; exit 2; }
case "$(uname -s)/$(uname -m)" in
    Linux/x86_64) arch=amd64 ;;
    Linux/aarch64) arch=arm64 ;;
    *) echo 'Build the Compose package on Linux x86-64 or ARM64.' >&2; exit 1 ;;
esac
source_dir=$(cd -- "$(dirname -- "$0")" && pwd -P)
bundle=$(cd -- "$1" && pwd -P)
installer=$(cd -- "$source_dir/../installer" && pwd -P)
rolling=$(cd -- "$source_dir/../rolling" && pwd -P)
[[ -f $bundle/web/index.html && -f $bundle/server/zenith-relay-hosted ]] ||
    { echo 'Build Hosted with the matching web bundle first.' >&2; exit 1; }
(cd -- "$bundle" && sha256sum --strict --quiet -c SHA256SUMS)
digest=$(sha256sum "$bundle/SHA256SUMS")
bundle_digest=${digest%% *}
image="relay-hosted:${bundle_digest:0:24}-$arch"

# Only the compiled bundle and these deployment files enter the build context.
context=$(mktemp -d)
trap 'rm -rf -- "$context"' EXIT
cp -R -- "$bundle/server" "$bundle/web" "$bundle/LICENSE" "$bundle/release.json" "$context/"
mkdir -p "$context/deploy/compose" "$context/deploy/installer"
cp -- "$source_dir/"{bootstrap.py,recover.sh} "$context/deploy/compose/"
cp -- "$installer/db.py" "$installer/preflight.py" "$installer/grants.sql" "$context/deploy/installer/"
docker build --pull --platform "linux/$arch" --tag "$image" \
    --label "org.zenith-relay.hosted.bundle=$bundle_digest" -f "$source_dir/Dockerfile" "$context"
docker run --rm --network none "$image" --help >/dev/null

mkdir -- "$2"
output=$(cd -- "$2" && pwd -P)
cp -- "$source_dir/compose.yaml" "$source_dir/install.sh" "$installer/Caddyfile" "$output/"
cp -- "$rolling/rollout.sh" "$rolling/version" "$output/"
chmod 0644 "$output/Caddyfile" "$output/rollout.sh"
image_id=$(docker image inspect --format '{{.Id}}' "$image")
[[ $image_id =~ ^sha256:[a-f0-9]{64}$ ]]
printf '%s\n' "$arch" "$image" "$image_id" > "$output/release-info"
docker image save "$image" | gzip -n -1 > "$output/relay-hosted-image.tar.gz"
(
    cd -- "$output"
    sha256sum Caddyfile compose.yaml install.sh release-info relay-hosted-image.tar.gz rollout.sh version > SHA256SUMS
    sha256sum --strict --quiet -c SHA256SUMS
)
printf 'Compose package: %s\n' "$output"
