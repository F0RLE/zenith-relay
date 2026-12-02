"""Read-only validation for the Ubuntu installer."""
import ipaddress
import json
import os
import re
import socket
import stat
import subprocess
import sys
from pathlib import Path


def public_ip(value):
    address = ipaddress.ip_address(value)
    if not address.is_global or address.is_multicast or address.is_reserved:
        raise ValueError("Expected a public IPv4 or IPv6 address.")
    return address


def domain(value):
    if not value.isascii():
        raise ValueError("Use the ASCII DNS name (Punycode for international domains).")
    value = value.lower()
    label = r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?"
    labels = value.split(".")
    if (len(value) > 253 or len(labels) < 2 or not all(re.fullmatch(label, part) for part in labels)
            or not re.fullmatch(r"[a-z]{2,63}|xn--[a-z0-9-]+", labels[-1])):
        raise ValueError("Enter a DNS name such as relay.example.com, without https://, a port or a path.")
    return value


def private_directory(value, *, data=False):
    value = os.fspath(value)
    if not re.fullmatch(r"/(?:[a-zA-Z0-9_.-]+/)*[a-zA-Z0-9_.-]+", value):
        raise ValueError("Use an absolute directory path without spaces.")
    canonical = os.path.realpath(value)
    if not canonical.startswith("/") or canonical != value:
        raise ValueError("Use a canonical directory path without symlinks.")
    if data and not canonical.startswith(("/var/lib/", "/mnt/", "/srv/")):
        raise ValueError("Place Relay data under /var/lib, /mnt or /srv.")
    path = Path(canonical)
    # Check from the root down before using any child of a writable directory.
    for part in (*reversed(path.parents), path):
        try:
            meta = part.lstat()
        except FileNotFoundError:
            if data and part == path:
                break
            raise
        if not stat.S_ISDIR(meta.st_mode) or meta.st_uid != 0 or meta.st_mode & 0o022:
            raise ValueError("The directory and its parents must be root-owned and not writable by others.")
        if not data and part == path and meta.st_mode & 0o077:
            raise ValueError("The PostgreSQL credentials directory must be private (0700).")
    return path


def verify_dns(host, edge, pinned):
    expected = set()
    if edge == "managed":
        interfaces = json.loads(subprocess.check_output(["ip", "-j", "address", "show", "scope", "global"]))
        for addr in (item for iface in interfaces for item in iface.get("addr_info", [])):
            if set(addr.get("flags", [])) & {"temporary", "tentative", "dadfailed", "deprecated"}:
                continue
            try:
                expected.add(public_ip(addr["local"]))
            except ValueError:
                pass
        if pinned:
            expected.add(public_ip(pinned))
    try:
        resolved = {public_ip(info[4][0]) for info in socket.getaddrinfo(host, 443, type=socket.SOCK_STREAM)}
    except (ValueError, socket.gaierror):
        resolved = set()
    if resolved and (edge == "existing" or resolved <= expected):
        return
    if expected:
        for addr in sorted(expected, key=lambda ip: (ip.version, int(ip))):
            record = "A   " if addr.version == 4 else "AAAA"
            print(f"  {record} {host} -> {addr}", file=sys.stderr)
        raise ValueError("Point DNS at this server and remove stale A/AAAA records.")
    if edge == "existing":
        raise ValueError("Point DNS at the existing HTTPS proxy.")
    raise ValueError("No public interface address. Specify the VPS public address with --public-ip if behind NAT.")


def main(args):
    match args:
        case ["domain", value]:
            print(domain(value))
        case ["address", value]:
            print(public_ip(value))
        case ["data", value]:
            private_directory(value, data=True)
        case ["postgres", value]:
            private_directory(value)
        case ["dns", host, edge, pinned]:
            verify_dns(host, edge, pinned)
        case _:
            raise ValueError("Invalid installer check.")


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        print(f"Relay: {error}", file=sys.stderr)
        sys.exit(1)
