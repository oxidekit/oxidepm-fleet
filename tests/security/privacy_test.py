"""Follow synthetic private inputs through the Fleet CLI and loopback web views."""

from contextlib import contextmanager
import http.client
import json
from pathlib import Path
import secrets
import selectors
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from urllib.parse import urlsplit


FLEET = Path(sys.argv.pop(1))
SSH = Path(__file__).with_name("fixtures") / "ssh"


def private_file(path, data):
    path.write_bytes(data)
    path.chmod(0o600)


def private_json(path, data):
    private_file(path, json.dumps(data).encode())


class Privacy(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.canaries = {
            kind: secrets.token_hex(24).encode()
            for kind in ("environment", "log", "mailbox")
        }

    def clean(self, data, location):
        for kind, canary in self.canaries.items():
            self.assertFalse(canary in data, f"{kind} canary reached {location}")

    def home(self, name):
        path = self.root / name
        path.mkdir(mode=0o700)
        return path

    def env(self, home, path="/usr/bin:/bin"):
        return {
            "HOME": str(home),
            "OXIDEPM_HOME": str(home / "oxidepm"),
            "FLEET_HOME": str(home),
            "PATH": str(path),
            "TMPDIR": str(self.root),
            "GITHUB_TOKEN": self.canaries["environment"].decode(),
        }

    def fleet(self, home, *args, path="/usr/bin:/bin", input=None, ok=True):
        result = subprocess.run(
            (FLEET, *args), env=self.env(home, path), input=input, capture_output=True,
            timeout=10,
        )
        self.clean(result.stdout, f"{args[0]} stdout")
        self.clean(result.stderr, f"{args[0]} stderr")
        if ok:
            self.assertEqual(result.returncode, 0, result.stderr.decode())
            return result.stdout
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, b"")
        return result.stderr

    def scan_home(self, home, inputs=()):
        for path in sorted(home.rglob("*")):
            if path.is_file() and not path.is_symlink() and path not in inputs:
                self.clean(path.read_bytes(), str(path.relative_to(home)))

    def report(self, home):
        report = self.fleet(home, "report", "--since", "1d", "--format", "markdown")
        self.assertTrue(report.startswith(b"# Fleet morning report\n"))
        snapshot = self.fleet(home, "report", "--since", "1d", "--format", "json")
        self.assertEqual(json.loads(snapshot)["schema"], 1)
        private_file(home / "morning-report.txt", report)

    @contextmanager
    def web(self, home):
        with subprocess.Popen(
            (FLEET, "web", "--listen", "127.0.0.1:0"),
            env=self.env(home), stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        ) as child:
            try:
                with selectors.DefaultSelector() as poll:
                    poll.register(child.stdout, selectors.EVENT_READ)
                    self.assertTrue(poll.select(timeout=5), "Fleet web did not start")
                line = child.stdout.readline()
                self.clean(line, "web startup stdout")
                url = urlsplit(line.decode().strip())
                self.assertEqual(url.hostname, "127.0.0.1")
                self.assertIsNotNone(url.port)
                key = (home / "web.key").read_text().strip()

                def request(path):
                    connection = http.client.HTTPConnection(url.hostname, url.port, timeout=5)
                    try:
                        connection.request("GET", path, headers={"Authorization": "Bearer " + key})
                        response = connection.getresponse()
                        body = response.read()
                        self.clean(body, path)
                        self.clean(repr(response.getheaders()).encode(), f"{path} headers")
                        self.assertEqual(response.status, 200)
                        return body
                    finally:
                        connection.close()

                yield request
            finally:
                child.terminate()
                try:
                    stdout, stderr = child.communicate(timeout=5)
                except subprocess.TimeoutExpired:
                    child.kill()
                    stdout, stderr = child.communicate()
                self.clean(stdout, "web stdout")
                self.clean(stderr, "web stderr")

    def test_environment_and_log_canaries_stay_out_of_peer_and_local_outputs(self):
        sender = self.home("build")
        receiver = self.home("desk")
        export = self.home("export")
        bin_dir = self.home("bin")
        fake = bin_dir / "ssh"
        shutil.copyfile(SSH, fake)
        fake.chmod(0o700)
        (bin_dir / "fleet-fixture").symlink_to(FLEET)

        private_file(sender / "hosts.toml", b"schema = 1\nlocal = 'build'\npeers = []\n")
        key = self.fleet(sender, "hosts", "init-key").decode().strip()
        private_file(receiver / "hosts.toml", f"""
schema = 1
local = 'desk'

[[peers]]
name = 'build'
signing_key = '{key}'
[peers.transport]
transport = 'ssh'
access = 'build-export'
jumps = ['hop-a', 'hop-b']
""".encode())
        for file in ("ssh_config", "known_hosts"):
            private_file(receiver / file, b"# fixture\n")
        private_json(sender / "health.json", {
            "schema": 1, "observed_at": int(time.time()), "health": "healthy",
            "push_blocked": True, "surviving_processes": 0,
            "resources": {"disks": {"scratch": {"available": 5, "limit": 10}}},
        })
        log_input = sender / "log-excerpts.json"
        private_json(log_input, {
            "schema": 1,
            "entries": [
                {"seq": 1, "level": "error", "text": "token: " + self.canaries["log"].decode()},
                {"seq": 2, "level": "error", "text": "build diagnostic <sample>\n"},
            ],
        })

        self.fleet(sender, "hosts", "publish")
        signed = (sender / "export.json").read_bytes()
        self.clean(signed, "published snapshot")
        self.assertEqual([row["seq"] for row in json.loads(signed)["excerpts"]], [2])
        private_file(export / "export.json", signed)
        self.assertEqual(json.loads(self.fleet(export, "export")), json.loads(signed))
        pulled = json.loads(self.fleet(receiver, "hosts", "pull", "build", path=bin_dir))
        self.assertEqual(pulled["payload"]["host"], "build")
        self.assertNotIn("excerpts", pulled)

        collected = json.loads(self.fleet(receiver, "hosts", "collect", path=bin_dir))
        self.assertEqual(collected["hosts"][0]["freshness"], "fresh")
        self.assertEqual([alert["kind"] for alert in collected["alerts"]], ["disk_below_floor"])
        self.assertNotIn("build diagnostic", json.dumps(collected))
        logs = json.loads(self.fleet(receiver, "hosts", "logs", "build"))
        self.assertEqual(logs, [{
            "seq": 2, "level": "error", "text": {
                "value": r"build diagnostic \u{3c}sample\u{3e}\n", "untrusted": True,
            },
        }])
        self.assertTrue((receiver / "collected-build.json").is_file())

        self.report(receiver)
        with self.web(receiver) as request:
            self.assertIn(b"Fleet", request("/"))
            dashboard = json.loads(request("/api/dashboard"))
            self.assertEqual(dashboard["morning_report"]["url"], "/morning-report")
            self.assertIn(b"Fleet morning report", request("/morning-report"))
        self.scan_home(sender, inputs=(log_input,))
        self.scan_home(export)
        self.scan_home(receiver)

    def test_mailbox_canary_is_rejected_before_storage_or_rendering(self):
        home = self.home("desk")
        send = ("msg", "send", "--from", "runner", "--to", "operator",
                "--kind", "notice", "--text-file", "-")
        message = self.fleet(home, *send, input=b"Build status <sample>").decode().strip()
        rejected = self.fleet(home, *send, input=b"token: " + self.canaries["mailbox"], ok=False)
        self.assertIn(b"private data", rejected)
        self.assertTrue((home / "fleet.sqlite3").is_file())

        inbox = json.loads(self.fleet(home, "inbox", "operator", "--all", "--json"))
        self.assertEqual([record["id"] for record in inbox], [message])
        self.assertTrue(inbox[0]["untrusted"])
        self.assertIn("Build status <sample>", inbox[0]["text"])
        self.report(home)
        with self.web(home) as request:
            self.assertIn(b"Build status &lt;sample&gt;", request(f"/threads/{message}"))
            self.assertIn(b"Build status <sample>", request(f"/api/threads/{message}"))
            self.assertIn(b"Fleet morning report", request("/morning-report"))
        self.scan_home(home)


if __name__ == "__main__":
    unittest.main()
