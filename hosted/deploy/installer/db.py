"""Keep PostgreSQL passwords out of command arguments and installer output."""
import base64
import hashlib
import hmac
import ipaddress
import os
import re
import secrets
import stat
import subprocess
import sys
from pathlib import Path
from urllib.parse import parse_qsl, unquote, urlsplit

from preflight import private_directory

FILES = {
    "migrator": "migrator/db-url",
    "runtime": "web/db-url",
    "setup": "setup/db-url",
    "vault": "api/vault-db-url",
}
PSQL = "/usr/lib/postgresql/16/bin/psql"
INSTALLED_CREDENTIALS = Path("/etc/relay-hosted/credentials")


def read_url(path, *, root_only=False):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as file:
        meta = os.fstat(file.fileno())
        if not stat.S_ISREG(meta.st_mode) or meta.st_mode & 0o077 or root_only and meta.st_uid != 0:
            raise ValueError
        raw = file.read(8193)
    if len(raw) > 8192:
        raise ValueError
    url = raw.decode("ascii").rstrip("\r\n")
    split = urlsplit(url)
    if not all(33 <= ord(char) <= 126 for char in url):
        raise ValueError
    host = split.hostname or ""
    if split.scheme not in {"postgres", "postgresql"} or split.fragment:
        raise ValueError
    if not re.fullmatch(r"[a-zA-Z0-9._-]+|[a-fA-F0-9:]+", host):
        raise ValueError
    user, database = unquote(split.username or ""), unquote(split.path[1:])
    if not all(re.fullmatch(r"[a-z_][a-z_0-9]{0,62}", word) for word in (user, database)):
        raise ValueError
    password = unquote(split.password or "", errors="strict")
    if not password or any(ord(char) < 32 or ord(char) == 127 for char in password):
        raise ValueError
    query = parse_qsl(split.query, strict_parsing=True, keep_blank_values=True)
    options = dict(query)
    if len(query) != len(options) or not options.keys() <= {"sslmode", "sslrootcert"}:
        raise ValueError
    mode = options.get("sslmode", "prefer")
    if mode not in {"disable", "allow", "prefer", "require", "verify-ca", "verify-full"}:
        raise ValueError
    try:
        local = ipaddress.ip_address(host).is_loopback
    except ValueError:
        local = host == "localhost"
    if not local and mode != "verify-full":
        raise ValueError
    cert = options.get("sslrootcert")
    if cert is not None and not re.fullmatch(r"/[a-zA-Z0-9_./-]+", cert):
        raise ValueError
    if split.port == 0:
        raise ValueError
    return url, {
        "PGHOST": host, "PGPORT": str(split.port or 5432), "PGUSER": user,
        "PGDATABASE": database, "PGPASSWORD": password, "PGSSLMODE": mode,
        **({"PGSSLROOTCERT": cert} if cert else {}),
    }


def profile(directory):
    directory = private_directory(directory)
    accounts = {role: read_url(directory / f"{role}.url", root_only=True) for role in FILES}
    envs = [env for _, env in accounts.values()]
    if len({(env["PGHOST"], env["PGPORT"], env["PGDATABASE"]) for env in envs}) != 1:
        raise ValueError
    if len({env["PGUSER"] for env in envs}) != len(FILES):
        raise ValueError
    return accounts


def stage_path(value):
    canonical = os.path.realpath(value)
    if (not canonical.startswith("/etc/relay-hosted/.credentials.") or canonical != value
            or not re.fullmatch(r"/etc/relay-hosted/\.credentials\.[a-zA-Z0-9]{8}", canonical)):
        raise ValueError("Expected the installer's private credential staging directory.")
    return private_directory(canonical)


def create_secret(path, value):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "wb") as out:
        out.write(value)


def credentials(dest, suffix, port, directory, *, host="127.0.0.1", sslrootcert=None, files=FILES):
    if not re.fullmatch(r"[0-9a-f]{16}", suffix) or not 1 <= int(port) <= 65535:
        raise ValueError
    accounts = profile(directory) if directory else None
    query = f"sslmode=verify-full&sslrootcert={sslrootcert}" if sslrootcert else "sslmode=disable"
    for role, relative in files.items():
        path = dest / relative
        path.parent.mkdir(mode=0o700)
        if accounts:
            url = accounts[role][0]
        else:
            url = f"postgresql://relay_{role}_{suffix}:{secrets.token_hex(32)}@{host}:{port}/relay_{suffix}?{query}"
        create_secret(path, f"{url}\n".encode("ascii"))
    for name in ("api/vault-key", "web/totp-key", "web/browser-key"):
        create_secret(dest / name, secrets.token_bytes(32))


def scram(password):
    salt = secrets.token_bytes(16)
    salted = hashlib.pbkdf2_hmac("sha256", password.encode("ascii"), salt, 4096)
    client = hmac.digest(salted, b"Client Key", "sha256")
    stored = hashlib.sha256(client).digest()
    server = hmac.digest(salted, b"Server Key", "sha256")
    salt64, stored64, server64 = (base64.b64encode(item).decode() for item in (salt, stored, server))
    return f"SCRAM-SHA-256$4096:{salt64}${stored64}:{server64}"


def provision_sql(directory, host, *, sslrootcert=None, files=FILES):
    roles = {role: read_url(directory / relative)[1] for role, relative in files.items()}
    migrator = roles["migrator"]
    database = migrator["PGDATABASE"]
    mode = "verify-full" if sslrootcert else "disable"
    if any(env["PGHOST"] != host or env["PGPORT"] != migrator["PGPORT"]
           or env["PGSSLMODE"] != mode or env.get("PGSSLROOTCERT") != sslrootcert
           or env["PGDATABASE"] != database or not re.fullmatch(r"[a-f0-9]{64}", env["PGPASSWORD"])
           for env in roles.values()):
        raise ValueError
    if not re.fullmatch(r"relay_[a-f0-9]{16}", database):
        raise ValueError
    statements = ["SET log_statement = 'none';", "BEGIN;"]
    for role, env in roles.items():
        user = env["PGUSER"]
        if user != f"relay_{role}_{database[6:]}":
            raise ValueError
        verifier = scram(env["PGPASSWORD"])
        # Only fresh installation-specific names. On resume never change passwords.
        statements += [
            f"SELECT 'CREATE ROLE {user} LOGIN PASSWORD ''{verifier}''' "
            f"WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname='{user}') \\gexec"
        ]
    readers = ", ".join(env["PGUSER"] for role, env in roles.items() if role != "migrator")
    statements += [
        "COMMIT;",
        f"SELECT 'CREATE DATABASE {database} TEMPLATE template0' "
        f"WHERE NOT EXISTS (SELECT FROM pg_database WHERE datname='{database}') \\gexec",
        f"REVOKE ALL ON DATABASE {database} FROM PUBLIC;",
        f"GRANT CONNECT, CREATE ON DATABASE {database} TO {migrator['PGUSER']};",
        f"GRANT CONNECT ON DATABASE {database} TO {readers};",
    ]
    return "\n".join(statements) + "\n", migrator["PGPORT"]


def provision():
    sql, port = provision_sql(INSTALLED_CREDENTIALS, "127.0.0.1")
    run = subprocess.run(
        ["/usr/sbin/runuser", "-u", "postgres", "--", PSQL, "-Xqw", "-v", "ON_ERROR_STOP=1",
         "-h", "/var/run/postgresql", "-p", port, "-d", "postgres"],
        input=sql, encoding="ascii",
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60,
        env={"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "PGCONNECT_TIMEOUT": "5"}, check=False,
    )
    if run.returncode:
        raise ValueError


def exec_psql(account, params):
    # Do not inherit a service, SSL overrides, a passfile or PGOPTIONS.
    os.execve(PSQL, ["psql", "-XAtqw", "-v", "ON_ERROR_STOP=1", *params], {
        **account, "PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "PGCONNECT_TIMEOUT": "5",
        "PGOPTIONS": "-c search_path=pg_catalog -c lock_timeout=5000 -c statement_timeout=30000",
    })


def psql(params):
    _, account = read_url(INSTALLED_CREDENTIALS / FILES["migrator"], root_only=True)
    exec_psql(account, params)


def main(args):
    match args:
        case ["profile", path]:
            profile(path)
        case ["credentials", dest, suffix, port, directory]:
            credentials(stage_path(dest), suffix, port, directory)
        case ["provision"]:
            provision()
        case ["role", role] if role in FILES:
            print(read_url(INSTALLED_CREDENTIALS / FILES[role])[1]["PGUSER"])
        case ["psql", *params]:
            psql(params)
        case _:
            raise ValueError


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except (ValueError, OSError, subprocess.SubprocessError):
        print("Relay: PostgreSQL setup failed. Check private URL files, role access and PostgreSQL availability.", file=sys.stderr)
        sys.exit(1)
