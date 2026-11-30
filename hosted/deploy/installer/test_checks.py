import base64
import hashlib
import hmac
import json
import os
import socket
import tempfile
import unittest
from unittest.mock import patch

import db
import preflight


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

        with patch.object(db, "read_url", side_effect=credential):
            db.profile(preflight.Path("/private"))
        with patch.object(db, "read_url", return_value=credential(preflight.Path("same"), root_only=True)):
            with self.assertRaises(ValueError):
                db.profile(preflight.Path("/private"))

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
            before = os.umask(0o077)
            try:
                db.credentials(root, suffix, 5432, "", host="db", sslrootcert=ca)
            finally:
                os.umask(before)
            sql, port = db.provision_sql(root, "db", sslrootcert=ca)
            self.assertEqual(port, "5432")
            for role, filename in db.FILES.items():
                path = root / filename
                _, env = db.read_url(path)
                self.assertEqual(env["PGHOST"], "db")
                self.assertEqual(env["PGSSLMODE"], "verify-full")
                self.assertEqual(env["PGSSLROOTCERT"], ca)
                self.assertEqual(env["PGUSER"], f"relay_{role}_{suffix}")
                self.assertIn(f"CREATE ROLE {env['PGUSER']} LOGIN", sql)
                self.assertNotIn(env["PGPASSWORD"], sql)
            self.assertIn(f"REVOKE ALL ON DATABASE relay_{suffix} FROM PUBLIC", sql)
            with self.assertRaises(ValueError):
                db.provision_sql(root, "db", sslrootcert="/other-ca.crt")
            path = root / db.FILES["runtime"]
            url = path.read_text(encoding="ascii").split("?", 1)[0]
            path.write_text(f"{url}?sslmode=disable\n", encoding="ascii")
            with self.assertRaises(ValueError):
                db.read_url(path)


if __name__ == "__main__":
    unittest.main()
