import base64
import hashlib
import hmac
import json
import os
import socket
import stat
import sys
import tempfile
import unittest
from pathlib import Path, PurePosixPath
from types import SimpleNamespace
from unittest.mock import patch

import db
import preflight

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "compose"))
import bootstrap


class InstallerChecks(unittest.TestCase):
    def test_domain_rejects_config_and_argument_injection(self):
        self.assertEqual(preflight.domain("Relay.Example.com"), "relay.example.com")
        for value in ("127.0.0.1", "https://relay.example.com", "relay.example.com:443",
                      "-x.example.com", "relay.example.com\n", "a" * 64 + ".example.com"):
            with self.subTest(value=value), self.assertRaises(ValueError):
                preflight.domain(value)

    def test_dns_checks_both_families_and_the_configured_nat_address(self):
        output = json.dumps([{"addr_info": [{"local": "1.1.1.1"}, {"local": "2606:4700::1111"}]}])
        a = (socket.AF_INET, socket.SOCK_STREAM, 0, "", ("1.1.1.1", 443))
        aaaa = (socket.AF_INET6, socket.SOCK_STREAM, 0, "", ("2001:4860::8888", 443, 0, 0))
        with patch.object(preflight.subprocess, "check_output", return_value=output), \
                patch.object(preflight.socket, "getaddrinfo", return_value=[a, aaaa]), \
                patch("builtins.print"):
            with self.assertRaises(ValueError):
                preflight.verify_dns("relay.example.com", "managed", "")
            preflight.verify_dns("relay.example.com", "managed", "2001:4860::8888")
            preflight.verify_dns("relay.example.com", "existing", "")

    def test_database_profile_requires_one_database_and_distinct_roles(self):
        def credential(path, *, root_only):
            return "", {"PGHOST": "localhost", "PGPORT": "5432", "PGDATABASE": "relay",
                        "PGUSER": path.stem}

        with patch.object(db, "private_directory", side_effect=PurePosixPath):
            with patch.object(db, "read_url", side_effect=credential):
                db.profile(preflight.Path("/private"))
            with patch.object(db, "read_url", return_value=credential(PurePosixPath("same"), root_only=True)):
                with self.assertRaises(ValueError):
                    db.profile("/private")

    def test_data_and_database_directories_require_owned_canonical_ancestors(self):
        modes = {"/": 0o755, "/srv": 0o755, "/srv/db": 0o700, "/srv/shared": 0o777}
        checked = []

        class LinuxFixturePath(PurePosixPath):
            def lstat(self):
                value = self.as_posix()
                checked.append(value)
                if value not in modes:
                    raise FileNotFoundError()
                return SimpleNamespace(st_mode=stat.S_IFDIR | modes[value], st_uid=0)

        with patch.object(preflight, "Path", LinuxFixturePath), \
                patch.object(preflight.os.path, "realpath", side_effect=lambda p: "/srv/db" if p == "/srv/link" else p):
            self.assertEqual(preflight.private_directory("/srv/db"), PurePosixPath("/srv/db"))
            self.assertEqual(checked, ["/", "/srv", "/srv/db"])
            self.assertEqual(preflight.private_directory("/srv/relay", data=True), PurePosixPath("/srv/relay"))
            for path in ("/srv", "/srv-other/relay", "/srv/shared/relay", "/srv/link"):
                with self.subTest(path=path), self.assertRaises(ValueError):
                    preflight.private_directory(path, data=True)
            with self.assertRaises(FileNotFoundError):
                preflight.private_directory("/srv/missing/relay", data=True)
            with self.assertRaises(ValueError):
                preflight.private_directory("/srv")

    def test_native_database_commands_use_installer_owned_paths(self):
        stage = "/etc/relay-hosted/.credentials.aBcd1234"
        with patch.object(db.os.path, "realpath", side_effect=lambda p: p), \
                patch.object(db, "private_directory", side_effect=PurePosixPath) as checked:
            self.assertEqual(db.stage_path(stage), PurePosixPath(stage))
            for path in (stage + "/child", "/tmp/.credentials.aBcd1234", "/etc/relay-hosted/credentials"):
                with self.subTest(path=path), self.assertRaises(ValueError):
                    db.stage_path(path)
            checked.assert_called_once_with(stage)
        with patch.object(db, "read_url") as read:
            with self.assertRaises(ValueError):
                db.main(["role", "/srv/db/runtime.url"])
            read.assert_not_called()

    def test_compose_migrates_and_applies_grants_with_the_same_role_file(self):
        installation = "0123456789abcdef" * 2
        suffix = installation[:16]
        account = {
            "PGHOST": "db", "PGPORT": "5432", "PGDATABASE": f"relay_{suffix}",
            "PGUSER": f"relay_migrator_{suffix}", "PGSSLMODE": "verify-full",
            "PGSSLROOTCERT": bootstrap.DB_CA, "PGPASSWORD": "fixture-password",
        }
        setting = "ZENITH_RELAY_HOSTED_DATABASE_URL_FILE"
        with patch.dict(os.environ, {"RELAY_HOSTED_ID": installation, setting: "/other/db-url"}), \
                patch.object(db, "read_url", return_value=("", account)) as read, \
                patch.object(bootstrap.subprocess, "run") as run, \
                patch.object(db.os, "execve", create=True) as execve:
            bootstrap.migrate()
            read.assert_called_once_with(bootstrap.MIGRATOR_URL_FILE)
            run.assert_called_once()
            self.assertEqual(run.call_args.args[0], [
                bootstrap.ROOT / "server/zenith-relay-hosted", "migrate", "--workspace",
            ])
            self.assertEqual(run.call_args.kwargs["env"][setting], str(bootstrap.MIGRATOR_URL_FILE))
            execve.assert_called_once()
            binary, args, env = execve.call_args.args
            self.assertEqual(binary, db.PSQL)
            self.assertEqual(args[-8:], [
                "-v", f"runtime_role=relay_runtime_{suffix}", "-v", f"setup_role=relay_setup_{suffix}",
                "-v", f"vault_role=relay_vault_{suffix}", "-f", str(bootstrap.ROOT / "deploy/installer/grants.sql"),
            ])
            self.assertEqual({key: env[key] for key in account}, account)
            self.assertNotIn(account["PGPASSWORD"], args)
            execve.reset_mock()
            bootstrap.migrate(text_api=True)
            _, enabled_args, _ = execve.call_args.args
            self.assertEqual(enabled_args[:len(args)], args)
            self.assertEqual(enabled_args[len(args):], [
                "-v", f"inference_role=relay_inference_{suffix}", "-f",
                str(bootstrap.ROOT / "server/inference-grants.sql"),
                "-v", f"qualification_role=relay_qualification_{suffix}", "-f",
                str(bootstrap.ROOT / "server/qualification-grants.sql"),
            ])

    def test_compose_text_roles_do_not_extend_external_native_profiles(self):
        self.assertEqual(set(db.FILES), {"migrator", "runtime", "setup", "vault"})
        self.assertEqual(bootstrap.credential_files(False), db.FILES)
        self.assertEqual(bootstrap.credential_files(True).keys() - db.FILES.keys(), {"inference", "qualification"})
        with patch.dict(os.environ, {"RELAY_HOSTED_TEXT_API": "invalid"}):
            with self.assertRaises(ValueError):
                bootstrap.text_enabled()

    def test_local_role_creation_sends_a_scram_verifier_not_the_password(self):
        password = "synthetic-test-password"
        format_, salts, keys = db.scram(password).split("$")
        rounds, salt = salts.split(":")
        stored, server = (base64.b64decode(key) for key in keys.split(":"))
        self.assertEqual((format_, rounds), ("SCRAM-SHA-256", "4096"))
        salted = hashlib.pbkdf2_hmac("sha256", password.encode(), base64.b64decode(salt), int(rounds))
        self.assertEqual(stored, hashlib.sha256(hmac.digest(salted, b"Client Key", "sha256")).digest())
        self.assertEqual(server, hmac.digest(salted, b"Server Key", "sha256"))
        self.assertNotIn(password, f"{format_}${salts}${keys}")

    @unittest.skipUnless(hasattr(os, "O_NOFOLLOW"), "requires Linux file protection")
    def test_compose_database_requires_verified_tls_and_distinct_role_files(self):
        with tempfile.TemporaryDirectory() as directory:
            root = preflight.Path(directory)
            suffix = "0123456789abcdef"
            ca = "/run/relay/postgres-ca.crt"
            files = bootstrap.credential_files(True)
            before = os.umask(0)
            try:
                db.credentials(root, suffix, 5432, "", host="db", sslrootcert=ca, files=files)
            finally:
                os.umask(before)
            sql, port = db.provision_sql(root, "db", sslrootcert=ca, files=files)
            self.assertEqual(port, "5432")
            self.assertTrue((root / "inference/db-url").is_file())
            self.assertTrue((root / "qualifier/db-url").is_file())
            for role, filename in files.items():
                path = root / filename
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
                _, env = db.read_url(path)
                self.assertEqual(env["PGHOST"], "db")
                self.assertEqual(env["PGSSLMODE"], "verify-full")
                self.assertEqual(env["PGSSLROOTCERT"], ca)
                self.assertEqual(env["PGUSER"], f"relay_{role}_{suffix}")
                self.assertIn(f"CREATE ROLE {env['PGUSER']} LOGIN", sql)
                self.assertNotIn(env["PGPASSWORD"], sql)
            self.assertIn(f"REVOKE ALL ON DATABASE relay_{suffix} FROM PUBLIC", sql)
            with self.assertRaises(ValueError):
                db.provision_sql(root, "db", sslrootcert="/other-ca.crt", files=files)
            path = root / db.FILES["runtime"]
            url = path.read_text(encoding="ascii").split("?", 1)[0]
            path.write_text(f"{url}?sslmode=disable\n", encoding="ascii")
            with self.assertRaises(ValueError):
                db.read_url(path)


if __name__ == "__main__":
    unittest.main()
