"""Prepare the Compose installation with separate database logins."""
import os
import re
import secrets
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "deploy/installer"))
import db
from preflight import domain

STATE = Path("/state")
DB_HOST = "db"
DB_CA = "/run/relay/postgres-ca.crt"
MIGRATOR_URL_FILE = Path("/run/relay/credentials/db-url")
POSTGRES_UID = 999  # postgres:16-bookworm
CREDS = {"web": 10001, "api": 10002, "setup": 10003, "migrator": 10005}
TEXT_FILES = {"inference": "inference/db-url", "qualification": "qualifier/db-url"}


def text_enabled():
    value = os.environ.get("RELAY_HOSTED_TEXT_API", "false")
    if value not in ("true", "false"):
        raise ValueError("Invalid text API mode.")
    return value == "true"


def credential_files(text_api):
    return db.FILES | TEXT_FILES if text_api else db.FILES


def own(path, uid, mode):
    os.chown(path, uid, uid)
    path.chmod(mode)


def prepare_db_tls(data):
    tls = data / "postgres-tls"
    tls.mkdir(mode=0o700)
    ca = data / "postgres-ca.crt"
    key = tls / "server.key"
    cert = tls / "server.crt"

    def openssl(*args):
        subprocess.run(
            ["openssl", *args, "-sha256"], check=True, timeout=30,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )

    # Keep only the server key and the public trust anchor after signing.
    with tempfile.TemporaryDirectory(prefix=".sign-", dir=data.parent) as temporary:
        ca_key = Path(temporary) / "ca.key"
        csr = Path(temporary) / "db.csr"
        openssl("req", "-new", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
                "-noenc", "-days", "3652", "-subj", "/CN=Relay PostgreSQL",
                "-addext", "basicConstraints=critical,CA:TRUE,pathlen:0",
                "-addext", "keyUsage=critical,keyCertSign", "-keyout", ca_key, "-out", ca)
        openssl("req", "-new", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256",
                "-noenc", "-subj", f"/CN={DB_HOST}",
                "-addext", "basicConstraints=critical,CA:FALSE",
                "-addext", f"subjectAltName=DNS:{DB_HOST}",
                "-addext", "keyUsage=critical,digitalSignature",
                "-addext", "extendedKeyUsage=serverAuth", "-keyout", key, "-out", csr)
        openssl("x509", "-req", "-in", csr, "-CA", ca, "-CAkey", ca_key,
                "-copy_extensions", "copy", "-days", "3650", "-out", cert)
    ca.chmod(0o444)
    hba = tls / "pg_hba.conf"
    hba.write_text("local all postgres peer\nhostssl all all all scram-sha-256\n", encoding="ascii")
    for file in (key, cert, hba):
        own(file, POSTGRES_UID, 0o400)
    own(tls, POSTGRES_UID, 0o700)


def check_db_tls(data):
    files = ("postgres-ca.crt", "postgres-tls/server.crt",
             "postgres-tls/server.key", "postgres-tls/pg_hba.conf")
    if not all((data / file).is_file() for file in files):
        print("Relay: PostgreSQL TLS files are missing. Restore them from this installation's backup.", file=sys.stderr)
        raise ValueError


def prepare(hostname, suffix, text_api):
    config = (ROOT / "server/config.example.toml").read_text(encoding="utf-8")
    config = config.replace('public_origin = "http://localhost:1443"', f'public_origin = "https://{hostname}"')
    config = config.replace('admin_rp_id = "localhost"', f'admin_rp_id = "{hostname}"')
    config = config.replace("# web_api_intake = true", "web_api_intake = true")
    if text_api:
        config = config.replace("# source_catalog_refresh = true", "source_catalog_refresh = true")
    files = credential_files(text_api)
    identity = f"{hostname}\n{suffix}\n"
    target = STATE / "data"
    if target.exists():
        if (target / "identity").read_text(encoding="ascii") != identity:
            raise ValueError("Installation settings do not match this data directory.")
        if (STATE / "database-ready").exists() and not (target / "postgres/PG_VERSION").is_file():
            raise ValueError("PostgreSQL data is missing. Restore it before restarting Relay.")
        check_db_tls(target)
        if not all((target / relative).is_file() for relative in files.values()):
            raise ValueError("Installation credentials are missing.")
        return
    if (STATE / "database-ready").exists():
        raise ValueError("Installation data is missing. Restore it before restarting Relay.")
    with tempfile.TemporaryDirectory(prefix=".prepare-", dir=STATE) as temp:
        data = Path(temp) / "data"
        data.mkdir(mode=0o700)
        (data / "identity").write_text(identity, encoding="ascii")
        settings = data / "config.toml"
        settings.write_text(config, encoding="utf-8")
        settings.chmod(0o644)
        prepare_db_tls(data)
        db.credentials(data, suffix, 5432, "", host=DB_HOST, sslrootcert=DB_CA, files=files)
        owners = CREDS | {"inference": CREDS["api"], "qualifier": CREDS["api"]} if text_api else CREDS
        for name, uid in owners.items():
            directory = data / name
            own(directory, uid, 0o700)
            for file in directory.iterdir():
                own(file, uid, 0o400)
        password = data / "postgres-password"
        password.write_text(secrets.token_hex(32) + "\n", encoding="ascii")
        # Only PostgreSQL mounts this file; its entrypoint reads it before and after dropping root.
        password.chmod(0o444)
        for name, uid, mode in (("postgres", 0, 0o700), ("edge", 10004, 0o700),
                                ("setup-socket", 10003, 0o750), ("vault", 10002, 0o700)):
            directory = data / name
            directory.mkdir(mode=mode)
            own(directory, uid, mode)
        data.rename(target)


def suffix(value):
    if not re.fullmatch(r"[a-f0-9]{32}", value):
        raise ValueError("Invalid installation identity.")
    return value[:16]


def prepare_edge():
    branding = STATE / "data/branding"
    if not branding.exists() and not branding.is_symlink():
        branding.mkdir(mode=0o755)
        branding.chmod(0o755)
    if not stat.S_ISDIR(branding.lstat().st_mode):
        raise ValueError("Invalid public branding directory.")
    admin = STATE / "data/edge-admin"
    if not admin.exists() and not admin.is_symlink():
        admin.mkdir(mode=0o700)
        os.chown(admin, 10004, 10003)
    info = admin.lstat()
    if not stat.S_ISDIR(info.st_mode) or (info.st_uid, info.st_gid, stat.S_IMODE(info.st_mode)) != (10004, 10003, 0o700):
        raise ValueError("Invalid edge admin directory.")
    for name, mode, kind in (("rollout", "rwx", stat.S_ISDIR), ("install.lock", "r", stat.S_ISREG)):
        target = STATE / name
        if not kind(target.lstat().st_mode):
            raise ValueError("Invalid recovery state.")
        subprocess.run(["setfacl", "-m", f"u:10004:{mode}", "--", target], check=True)


def migrate(text_api=False):
    expected = suffix(os.environ["RELAY_HOSTED_ID"])
    _, account = db.read_url(MIGRATOR_URL_FILE)
    if (account["PGUSER"], account["PGDATABASE"], account["PGHOST"], account.get("PGSSLROOTCERT")) != (
            f"relay_migrator_{expected}", f"relay_{expected}", DB_HOST, DB_CA):
        raise ValueError("Migrator credentials do not belong to this installation.")
    subprocess.run([ROOT / "server/zenith-relay-hosted", "migrate", "--workspace"], check=True, env={
        **os.environ, "ZENITH_RELAY_HOSTED_DATABASE_URL_FILE": str(MIGRATOR_URL_FILE),
    })
    grants = [
        "-1", "-v", f"runtime_role=relay_runtime_{expected}", "-v", f"setup_role=relay_setup_{expected}",
        "-v", f"vault_role=relay_vault_{expected}", "-f", str(ROOT / "deploy/installer/grants.sql"),
    ]
    if text_api:
        for role in TEXT_FILES:
            grants.extend(("-v", f"{role}_role=relay_{role}_{expected}",
                           "-f", str(ROOT / f"server/{role}-grants.sql")))
    db.exec_psql(account, grants)


if __name__ == "__main__":
    os.umask(0o077)
    try:
        match sys.argv[1:]:
            case ["domain", value]:
                print(domain(value))
            case ["prepare", hostname, installation]:
                prepare(domain(hostname), suffix(installation), text_enabled())
            case ["prepare-edge"]:
                prepare_edge()
            case ["check-db-tls"]:
                check_db_tls(STATE / "data")
            case ["provision"]:
                sql, _ = db.provision_sql(STATE / "data", DB_HOST, sslrootcert=DB_CA,
                                          files=credential_files(text_enabled()))
                sys.stdout.write(sql)
            case ["migrate"]:
                migrate(text_enabled())
            case _:
                raise ValueError("Invalid Compose bootstrap command.")
    except (OSError, ValueError, subprocess.SubprocessError, KeyError):
        print("Relay: Compose bootstrap failed. Check installation data and PostgreSQL access.", file=sys.stderr)
        sys.exit(1)
