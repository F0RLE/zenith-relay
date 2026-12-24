"""Prepare a web-only candidate for the existing native rolling updater."""
import base64
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import tarfile


def digest(data):
    return hashlib.sha256(data).hexdigest()


def active(manager):
    status = subprocess.check_output([manager, "status"], text=True)
    match = re.search(r"^Active: (?:blue|green) \(([0-9a-f]{64})\)$", status, re.M)
    if not match or "Inactive slot retirement pending." in status:
        sys.exit("Restore the healthy rolling installation first.")
    return match[1]


def unpack(data, target):
    files = json.loads(data)
    required = {"index.html", "fonts/GolosText-variable.ttf", "fonts/OFL-GolosText.txt", "fonts/README.md"}
    if not required <= files.keys() or not any(name.endswith(".js") for name in files):
        raise ValueError("Incomplete public site.")
    for name, encoded in files.items():
        if name not in required and not re.fullmatch(r"assets/[A-Za-z0-9_-][A-Za-z0-9_.-]*\.(?:js|css|svg|yaml)", name):
            raise ValueError("Unexpected public file.")
        path = target / name
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as output:
            output.write(base64.b64decode(encoded, validate=True))


def full_release(manager, base, archive_hash, web_hash, action):
    if action == "full-check":
        print(f"Full release target ready; current release {base}. No activation.")
        return
    if action != "full-apply":
        sys.exit("Unknown full release operation.")
    archive_size = int.from_bytes(sys.stdin.buffer.read(4), "big")
    if not 0 < archive_size <= 128 * 1024 * 1024:
        sys.exit("Unexpected archive size.")
    archive = sys.stdin.buffer.read(archive_size)
    web = sys.stdin.buffer.read(16 * 1024 * 1024 + 1)
    if digest(archive) != archive_hash or digest(web) != web_hash or len(web) > 16 * 1024 * 1024:
        sys.exit("Full release checksum or size mismatch.")
    with tempfile.TemporaryDirectory(prefix="relay-full-") as tmp:
        candidate = Path(tmp) / "bundle"
        candidate.mkdir()
        with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as tar:
            seen, total = set(), 0
            for member in tar:
                name = Path(member.name)
                total += member.size
                if (not (member.isdir() or member.isfile()) or name.is_absolute() or ".." in name.parts
                        or name in seen or len(seen) > 4096 or total > 512 * 1024 * 1024):
                    sys.exit("Invalid release archive.")
                seen.add(name)
                tar.extract(member, candidate, filter="data")
        subprocess.run(["sha256sum", "--strict", "--quiet", "-c", "SHA256SUMS"], cwd=candidate, check=True)
        if web:
            with gzip.GzipFile(fileobj=io.BytesIO(web)) as compressed:
                public = compressed.read(32 * 1024 * 1024 + 1)
            if len(public) > 32 * 1024 * 1024:
                sys.exit("Public files too large.")
            shutil.rmtree(candidate / "web")
            unpack(public, candidate / "web")
            meta = candidate / "release.json"
            info = json.loads(meta.read_text())
            info.update(dirty=True, web_payload_sha256=web_hash)
            meta.write_text(json.dumps(info, indent=2) + "\n")
            manifest = candidate / "SHA256SUMS"
            manifest.unlink()
            manifest.write_text("".join(f"{digest(p.read_bytes())}  {p.relative_to(candidate)}\n"
                                        for p in sorted(candidate.rglob("*")) if p.is_file()))
        ref = digest((candidate / "SHA256SUMS").read_bytes())
        if active(manager) != base:
            sys.exit("Active release changed. Run again.")
        if ref != base:
            subprocess.run([manager, "update", candidate], check=True)
        if active(manager) != ref:
            sys.exit("Full release not confirmed; inspect rollout status.")
        print(f"Full release active: {ref}.")


def main(domain, control, inference, checksum, action):
    import fcntl  # Native Linux installation lock.

    os.umask(0o077)
    config = Path("/etc/relay-hosted")
    plan = (config / "install-plan").read_text().splitlines()
    if len(plan) != 8 or plan[0] != "2" or plan[2] != domain or not (config / "install-complete").is_file():
        sys.exit("SSH target does not match the configured installation.")
    prefix = Path("/opt/relay-hosted")
    manager = prefix / "rollout/manage.sh"
    with open("/run/relay-hosted-staging.lock", "a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        base = active(manager)
        if control == "full":
            return full_release(manager, base, inference, checksum, action)
        release = prefix / "releases" / base
        for name, expected in [("openapi.yaml", control), ("inference.openapi.yaml", inference)]:
            if digest((release / "server" / name).read_bytes()) != expected:
                sys.exit(f"Server contract differs: {name}. Deploy the matching full release first. No changes made.")
        if action == "check":
            print("Contracts match. No files uploaded or activated.")
            return
        if action != "apply":
            sys.exit("Unknown operation.")
        payload = sys.stdin.buffer.read(16 * 1024 * 1024 + 1)
        if len(payload) > 16 * 1024 * 1024 or digest(payload) != checksum:
            sys.exit("Upload checksum or size mismatch.")
        with gzip.GzipFile(fileobj=io.BytesIO(payload)) as compressed:
            public_files = compressed.read(32 * 1024 * 1024 + 1)
        if len(public_files) > 32 * 1024 * 1024:
            sys.exit("Unpacked public site exceeds the size limit.")
        with tempfile.TemporaryDirectory(prefix="relay-web-") as tmp:
            candidate = Path(tmp) / "bundle"
            subprocess.run(["sha256sum", "--quiet", "--strict", "-c", "SHA256SUMS"], cwd=release, check=True)
            shutil.copytree(release, candidate, ignore=lambda path, names: {"web", "SHA256SUMS"} if Path(path) == release else set())
            unpack(public_files, candidate / "web")
            meta = candidate / "release.json"
            info = json.loads(meta.read_text())
            info.update(dirty=True, web_payload_sha256=checksum)
            meta.write_text(json.dumps(info, indent=2) + "\n")
            sums = "".join(f"{digest(p.read_bytes())}  {p.relative_to(candidate)}\n"
                           for p in sorted(candidate.rglob("*")) if p.is_file())
            (candidate / "SHA256SUMS").write_text(sums)
            if active(manager) != base:
                sys.exit("Active release changed. Run again.")
            subprocess.run([manager, "update", candidate], check=True)
            if active(manager) != digest(sums.encode()):
                sys.exit("Could not confirm active web release; inspect rollout status.")
            print(f"Active at https://{domain}. Previous release retained for rollback.")


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except subprocess.CalledProcessError as error:
        sys.exit(f"Deployment stopped: operator command returned {error.returncode}.")
