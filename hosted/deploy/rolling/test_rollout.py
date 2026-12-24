"""Exercise the shared update transaction with bash and Caddy on PATH."""
import concurrent.futures
import contextlib
import http.client
import os
import shutil
import socket
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent
BASH = "bash.exe" if os.name == "nt" else "bash"
CADDY = "caddy.exe" if os.name == "nt" else "caddy"
CADDYFILE = (HERE.parent / "installer/Caddyfile").as_posix()
OLD, NEW, UNSUPPORTED = ("a" * 64, "b" * 64, "c" * 64)
CONFIG = "/api/hosted/v1/public/config"
STREAM = "/api/hosted/v1/test-stream"
INTAKE = "/api/hosted/v1/transfer/intake/00000000-0000-0000-0000-000000000001"
COPY_STATUS = "/api/hosted/v1/transfer/status"
COPY_COMMIT = "/api/hosted/v1/transfer/commit"
TEXT_MODELS = "/v1/models"
TEXT_RESPONSE = "/v1/responses"
IMAGE_MODELS = "/v1/images/models"
IMAGE_WRITES = ("/v1/images/generations", "/v1/images/edits")
PRIVATE_IMAGE = "/v1/account-image"


def free_port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


@contextlib.contextmanager
def upstream(label, release, offline=None):
    class Fixture(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if offline and offline.is_set():
                self.close_connection = True
                return
            if self.path not in (CONFIG, STREAM, "/health/ready", "/docs", "/metrics", COPY_STATUS, TEXT_MODELS, IMAGE_MODELS):
                self.send_error(404)
                return
            if self.path in (TEXT_MODELS, IMAGE_MODELS) and (
                self.headers.get("Authorization") != "Bearer fixture" or self.headers.get("Cookie")
            ):
                self.send_error(401)
                return
            if self.path == COPY_STATUS and self.headers.get("Authorization") != "Bearer fixture":
                self.send_error(401)
                return
            if self.path == "/metrics" and (
                self.headers["Host"] != f"127.0.0.1:{self.server.server_port}"
                or self.headers.get("Cookie") or self.headers.get("Authorization")
            ):
                self.send_error(400)
                return
            self.send_response(200)
            if self.path == STREAM:
                self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            self.wfile.write(f"{label}\n".encode())
            self.wfile.flush()
            if self.path == STREAM:
                assert release.wait(30)
                self.wfile.write(b"finished\n")

        def do_POST(self):
            # Accept the private path here so a 404 must come from the edge.
            if self.path not in (INTAKE, COPY_COMMIT, TEXT_RESPONSE, *IMAGE_WRITES, PRIVATE_IMAGE):
                self.send_error(404)
                return
            if self.path != INTAKE and self.headers.get("Authorization") != "Bearer fixture":
                self.send_error(401)
                return
            if self.headers.get("Cookie") or self.headers.get("X-Relay-CSRF"):
                self.send_error(400)
                return
            self.send_response(200)
            if self.path in (TEXT_RESPONSE, *IMAGE_WRITES):
                self.send_header("Set-Cookie", "fixture=must-not-pass")
            self.end_headers()
            self.wfile.write(label.encode())

    with ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server.server_port
        finally:
            server.shutdown()
            thread.join(5)


def fetch(port, path, method="GET", headers=None, check=None):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=8)
    try:
        connection.request(method, path, headers={"Host": f"localhost:{port}", **(headers or {})})
        response = connection.getresponse()
        if check:
            check(response)
        return response.status, response.getheader("X-Relay-Slot"), response.read()
    finally:
        connection.close()


def exercise(env, root, port, release, offline, transfer_offline):
    def command(*args):
        return [BASH, (HERE / "test-driver.sh").as_posix(), *args]

    def run(*args, success=True, flap="", phase="", **settings):
        done = subprocess.run(
            command(*args), cwd=root, env=dict(env, TEST_FLAP_SLOT=flap, TEST_FLAP_PHASE=phase, **settings),
            capture_output=True, text=True, timeout=75
        )
        if (done.returncode == 0) != success:
            raise AssertionError((args, done.returncode, done.stdout, done.stderr))
        return done

    def metrics(path, method="GET"):
        return fetch(int(env["TEST_PROBE_PORT"]), path, method, {
            "Host": f"127.0.0.1:{env['TEST_PROBE_PORT']}",
            "Cookie": "fixture=x", "Authorization": "Bearer fixture"
        })

    def wait_until(check, seconds=15):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            try:
                if check():
                    return
            except OSError:
                pass
            time.sleep(.05)
        raise AssertionError("Timed out waiting for fixture state")

    def start_caddy(output):
        return subprocess.Popen(
            [CADDY, "run", "--config", CADDYFILE, "--adapter", "caddyfile"],
            env=env, stdout=output, stderr=output,
        )

    def stop(process):
        process.terminate()
        try:
            process.wait(10)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()

    run("init", OLD)
    log = root / "caddy.log"
    with log.open("wb") as output:
        caddy = start_caddy(output)
        stream = http.client.HTTPConnection("127.0.0.1", port, timeout=15)
        try:
            for _ in range(60):
                try:
                    if fetch(port, CONFIG) == (200, "blue", b"blue\n"):
                        break
                except OSError:
                    pass
                assert caddy.poll() is None, log.read_text(encoding="utf-8")
                time.sleep(.1)
            else:
                raise AssertionError(log.read_text(encoding="utf-8"))

            if os.name != "nt":
                run("admin-ready")
            assert metrics("/control/metrics") == (200, None, b"blue\n")
            assert fetch(port, TEXT_MODELS)[0] == 404
            assert fetch(port, IMAGE_MODELS)[0] == 404
            stream.request("GET", STREAM, headers={"Host": f"localhost:{port}"})
            accepted = stream.getresponse()
            assert accepted.status == 200 and accepted.readline() == b"blue\n"
            observed = {fetch(port, CONFIG)[1]}
            with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
                update = pool.submit(run, "update", NEW)
                while not update.done():
                    status, slot, body = fetch(port, CONFIG)
                    assert status == 200 and slot in ("blue", "green") and body == (slot + "\n").encode()
                    observed.add(slot)
                    if slot == "green":
                        release.set()
                    time.sleep(.025)
                update.result()
            assert observed == {"blue", "green"}, observed
            assert accepted.read() == b"finished\n"
            assert fetch(port, f"/assets/{OLD}.js") == (200, None, f"{OLD}\n".encode())
            assert fetch(port, "/assets/shared.js") == (200, None, f"{NEW}\n".encode())
            assert fetch(port, INTAKE, "POST", {"Cookie": "fixture=x", "X-Relay-CSRF": "fixture"}) == (
                200, None, b"green-transfer"
            )
            assert fetch(port, COPY_STATUS, headers={"Authorization": "Bearer fixture"}) == (
                200, None, b"green-transfer\n"
            )
            assert fetch(port, COPY_COMMIT, "POST", {"Authorization": "Bearer fixture"}) == (
                200, None, b"green-transfer"
            )
            assert fetch(port, COPY_COMMIT, "POST", {"Authorization": "Bearer fixture", "Cookie": "fixture=x"})[0] == 400
            assert fetch(port, COPY_STATUS, "POST")[0] == 404
            text_headers = {"Authorization": "Bearer fixture", "Cookie": "fixture=x", "X-Relay-CSRF": "fixture"}
            for path in (TEXT_MODELS, IMAGE_MODELS):
                assert fetch(port, path, headers=text_headers) == (200, None, b"green-text\n")

            def no_cookie(response):
                assert response.getheader("Set-Cookie") is None

            for path in (TEXT_RESPONSE, *IMAGE_WRITES):
                assert fetch(port, path, "POST", text_headers, check=no_cookie) == (200, None, b"green-text")
                assert fetch(port, path)[0] == 404
            assert fetch(port, PRIVATE_IMAGE, "POST", text_headers)[0] == 404
            assert fetch(port, STREAM, headers={"Connection": "Upgrade", "Upgrade": "websocket"})[0] == 405
            for path in ("/health/ready", "/metrics", "/control/metrics", "/transfers/metrics", "/text/metrics", "/route"):
                assert fetch(port, path)[0] == 404, path
            assert metrics("/control/metrics") == (200, None, b"green\n")
            assert metrics("/transfers/metrics") == (200, None, b"green-transfer\n")
            assert metrics("/text/metrics") == (200, None, b"green-text\n")
            assert metrics("/transfers/metrics", method="POST")[0] == 404
            assert metrics(CONFIG)[0] == 404
            assert "Recovery: ready" in run("status").stdout
            unavailable = run("status", success=False, TEST_RECOVERY_OFFLINE="1").stdout
            assert "Website: ready" in unavailable and "Recovery: not ready" in unavailable

            transfer_offline.set()
            try:
                assert "Transfers: not ready" in run("status", success=False).stdout
                assert fetch(port, CONFIG) == (200, "green", b"green\n")
                assert metrics("/transfers/metrics")[0] == 502
            finally:
                transfer_offline.clear()

            committed = (root / "active.caddy").read_bytes()
            original_ops = (root / "operations").read_text().splitlines()
            run("update", UNSUPPORTED, success=False)
            assert (root / "active.caddy").read_bytes() == committed
            assert fetch(port, CONFIG) == (200, "green", b"green\n")

            for phase in ("switch", "promoted"):
                run("update", OLD, success=False, flap="blue", phase=phase)
                assert (root / f"failed-{phase}").exists()
                assert not any((root / name).exists() for name in ("pending.caddy", "revert.caddy", "retire.caddy"))
                assert (root / "active.caddy").read_bytes() == committed
                assert fetch(port, CONFIG) == (200, "green", b"green\n")
            changes = (root / "operations").read_text().splitlines()[len(original_ops):]
            assert not any(action.split()[1] == "green" for action in changes), changes

            for phase in ("switch", "promoted"):
                # Kill the real transaction while Caddy already serves the candidate.
                before = (root / "operations").read_text().splitlines()
                proc = subprocess.Popen(
                    command("update", OLD), cwd=root, env=dict(env, TEST_FLAP_SLOT="blue", TEST_PAUSE_PHASE=phase),
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                )
                try:
                    wait_until(lambda: (root / f"paused-{phase}").exists())
                    assert fetch(port, CONFIG) == (200, "blue", b"blue\n")
                    if os.name != "nt":
                        assert run("recover", success=False).returncode == 75
                finally:
                    proc.kill()
                    proc.wait(10)
                if phase == "promoted":
                    # Restart on the tentative disk file; the saved route must still be recoverable.
                    stop(caddy)
                    caddy = start_caddy(output)
                    wait_until(lambda: fetch(port, CONFIG) == (200, "blue", b"blue\n"))
                wait_until(lambda: subprocess.run(
                    command("recover"), cwd=root, env=env, capture_output=True, timeout=35
                ).returncode == 0)
                assert fetch(port, CONFIG) == (200, "green", b"green\n")
                assert (root / "active.caddy").read_bytes() == committed
                after = (root / "operations").read_text().splitlines()[len(before):]
                assert not any(action.split()[1] == "green" for action in after), after

            stop(caddy)
            caddy = start_caddy(output)
            wait_until(lambda: fetch(port, CONFIG) == (200, "green", b"green\n"))
            if os.name != "nt":
                run("admin-ready")
            assert metrics("/control/metrics") == (200, None, b"green\n")

            # Rollback must work even when the current site no longer answers.
            offline.set()
            assert fetch(port, CONFIG)[:2] == (502, "green")
            run("rollback")
            assert fetch(port, CONFIG) == (200, "blue", b"blue\n")
            assert fetch(port, TEXT_MODELS, headers=text_headers)[0] == 404
            assert metrics("/text/metrics")[0] == 404
            assert fetch(port, f"/assets/{NEW}.js") == (200, None, f"{NEW}\n".encode())
        finally:
            release.set()
            stream.close()
            stop(caddy)


def main():
    if not shutil.which(CADDY) or not shutil.which(BASH):
        raise RuntimeError("Add the test Caddy and Bash executables to PATH.")
    release = threading.Event()
    offline = threading.Event()
    transfer_offline = threading.Event()
    with (tempfile.TemporaryDirectory(prefix="relay-roll-") as directory,
          upstream("blue", release) as blue, upstream("green", release, offline) as green,
          upstream("blue-transfer", release) as transfer_blue,
          upstream("green-transfer", release, transfer_offline) as transfer_green,
          upstream("green-text", release) as text_green):
        root = Path(directory).resolve()
        (root / "tls").mkdir()
        port = free_port()
        admin = f"127.0.0.1:{free_port()}" if os.name == "nt" else f"unix/{(root / 'admin.sock').as_posix()}"
        probe_port = str(free_port())
        env = dict(os.environ, TEST_CADDY=CADDY, TEST_PROBE_PORT=probe_port, TEST_CADDYFILE=CADDYFILE,
                   TEST_EDGE_PORT=str(port), TEST_BLUE_WEB=str(blue), TEST_GREEN_WEB=str(green),
                   TEST_BLUE_TRANSFER=str(transfer_blue), TEST_GREEN_TRANSFER=str(transfer_green),
                   TEST_GREEN_TEXT=str(text_green),
                   TEST_UNSUPPORTED=UNSUPPORTED, RELAY_HOSTED_EDGE_ADMIN=admin,
                   RELAY_HOSTED_EDGE_ROUTE=(root / "active.caddy").as_posix(),
                   RELAY_HOSTED_EDGE_STORAGE=(root / "tls").as_posix(), RELAY_HOSTED_EDGE_ID="rolling-fixture",
                   RELAY_HOSTED_SITE=f"http://localhost:{port}", RELAY_HOSTED_BIND="bind 127.0.0.1",
                   RELAY_HOSTED_PROBE_PORT=probe_port,
                   RELAY_HOSTED_HTTP_PORT=str(port), XDG_CONFIG_HOME=root.as_posix())
        exercise(env, root, port, release, offline, transfer_offline)
    print("Rolling edge: traffic, accepted stream, assets, transfers, text API, private probes, failure, SIGKILL, boot and rollback.")


if __name__ == "__main__":
    main()
