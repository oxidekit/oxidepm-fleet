import errno
import hashlib
import json
import os
from pathlib import Path
import pty
import select
import socket
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest

FLEET = sys.argv.pop(1)
APPROVAL = "apr_" + "ab" * 16


class Inbox:
    def __init__(self, root):
        self.socket = socket.socket(socket.AF_UNIX)
        self.socket.bind(str(root / "daemon.sock"))
        (root / "daemon.sock").chmod(0o600)
        self.socket.listen()
        self.socket.settimeout(0.1)
        self.stopped = threading.Event()
        self.events = []
        self.error = None
        self.row = {}
        self.drop_after_consume = False
        self.thread = threading.Thread(target=self.serve)
        self.thread.start()

    def close(self):
        self.stopped.set()
        self.thread.join(timeout=5)
        self.socket.close()
        assert not self.thread.is_alive()
        if self.error:
            raise self.error

    def serve(self):
        try:
            while not self.stopped.is_set():
                try:
                    connection, _ = self.socket.accept()
                except TimeoutError:
                    continue
                with connection, connection.makefile("rb") as reader:
                    connection.settimeout(3)
                    request = json.loads(reader.readline(16384))
                    assert request["protocol"] == 2
                    assert request["actor"] == "human:fleet-handoff"
                    body = request["request"]
                    action = body["type"]
                    self.events.append(action)
                    if action == "approval.request":
                        assert body["kind"] == "fleet.handoff"
                        self.row = {
                            "id": APPROVAL,
                            "kind": body["kind"],
                            "subject": body["subject"],
                            "subject_sha256": body["subject_sha256"],
                            "requester": request["actor"],
                            "requester_via": "main",
                            "decider": None,
                            "state": "pending",
                        }
                    elif action == "approval.show":
                        assert body["id"] == self.row["id"]
                    elif action == "approval.consume":
                        assert self.row["state"] == "approved"
                        for key in ("id", "kind", "subject", "subject_sha256"):
                            assert body[key] == self.row[key]
                        self.row["state"] = "consumed"
                        if self.drop_after_consume:
                            continue
                    else:
                        raise AssertionError("unexpected approval operation")
                    response = {
                        "protocol": 2,
                        "request_id": request["request_id"],
                        "response": {"type": "approval", "approval": self.row},
                    }
                    connection.sendall(json.dumps(response).encode() + b"\n")
        except Exception as error:
            self.error = error


class HandoffTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.build = self.private_home("b")
        self.desk = self.private_home("d")
        self.oxide = self.private_home("o")
        self.build_key = self.fleet(self.build, "hosts", "init-key").stdout.strip()
        self.desk_key = self.fleet(self.desk, "hosts", "init-key").stdout.strip()
        self.inventory(self.build, "build", "desk", self.desk_key)
        self.inventory(self.desk, "desk", "build", self.build_key)
        self.policy = self.write(self.desk, "handoff-policy.toml", """
schema = 1
inbox = "operator"
[[peers]]
host = "build"
rights = ["read-status", "work-in-own-branch"]
paths = ["crates/app"]
branches = ["fleet/desk-work"]
""")

    def private_home(self, name):
        path = self.root / name
        path.mkdir(mode=0o700)
        return path

    @staticmethod
    def write(root, name, text):
        path = root / name
        path.write_text(text)
        path.chmod(0o600)
        return path

    def inventory(self, home, local, peer, key):
        self.write(home, "hosts.toml", f"""
schema = 1
local = "{local}"
[[peers]]
name = "{peer}"
signing_key = "{key}"
[peers.transport]
transport = "mesh"
address = "192.0.2.1:9620"
""")

    def env(self, home):
        return {**os.environ, "FLEET_HOME": str(home), "HOME": str(home),
                "OXIDEPM_HOME": str(self.oxide)}

    def fleet(self, home, *args, check=True, stdin=None):
        return subprocess.run((FLEET, *args), env=self.env(home), input=stdin,
                              capture_output=True, text=True, timeout=10, check=check)

    def confirm(self, action, nonce, answer):
        master, slave = pty.openpty()
        try:
            with subprocess.Popen((FLEET, "handoff", action, nonce), env=self.env(self.desk),
                                  stdin=slave, stdout=slave, stderr=slave) as command:
                os.close(slave)
                slave = None
                output = b""
                deadline = time.monotonic() + 10
                answered = False
                try:
                    while time.monotonic() < deadline:
                        remaining = max(0, deadline - time.monotonic())
                        ready, _, _ = select.select([master], [], [], remaining)
                        if not ready:
                            break
                        try:
                            block = os.read(master, 4096)
                        except OSError as error:
                            if error.errno != errno.EIO:
                                raise
                            break
                        output += block
                        if b" to confirm." in output and not answered:
                            os.write(master, answer)
                            answered = True
                    return command.wait(timeout=1), output
                finally:
                    if command.poll() is None:
                        command.kill()
                        command.wait(timeout=5)
        finally:
            os.close(master)
            if slave is not None:
                os.close(slave)

    def issue(self, *scope):
        args = scope or ("--right", "read-status")
        result = self.fleet(self.build, "handoff", "offer", "build-app", "--to", "desk",
                            "--expires-in", "300", *args)
        envelope = json.loads(result.stdout)
        nonce = envelope["payload"]["handoff"]["nonce"]
        return nonce, self.write(self.root, f"{nonce}.json", result.stdout)

    def reject(self, *args, stdin=None):
        result = self.fleet(self.desk, *args, stdin=stdin, check=False)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        return result

    def receive(self, nonce, file):
        result = self.fleet(self.desk, "handoff", "receive", str(file))
        self.assertEqual(result.stdout.strip(), nonce)

    @staticmethod
    def audit(home):
        with sqlite3.connect(home / "fleet.sqlite3") as db:
            rows = [json.loads(payload) for payload, in db.execute("SELECT payload FROM audit ORDER BY seq")]
        return [row for row in rows if row["kind"].startswith("handoff.")]

    def test_mailbox_receipt_confirmation_replay_and_revocation(self):
        fake = Inbox(self.oxide)
        self.addCleanup(fake.close)
        nonce, file = self.issue("--right", "work-in-own-branch", "--path", "crates/app/src",
                                 "--branch", "fleet/desk-work/app")
        recovered = self.fleet(self.build, "handoff", "outbox", nonce).stdout
        self.assertEqual(recovered, file.read_text())
        self.receive(nonce, file)
        self.reject("handoff", "receive", str(file))
        messages = json.loads(self.fleet(self.desk, "inbox", "operator", "--json").stdout)
        self.assertEqual(len(messages), 1)
        self.assertIn("handoff-offer", json.dumps(messages))
        self.reject("handoff", "grant", nonce)
        result = self.fleet(self.desk, "handoff", "request", nonce)
        self.assertIn(APPROVAL, result.stdout)
        self.assertEqual(fake.row["subject_sha256"], hashlib.sha256(file.read_bytes()).hexdigest())
        self.assertEqual(fake.events, ["approval.request"])

        code, output = self.confirm("accept", nonce, b"accept\n")
        self.assertNotEqual(code, 0, output)
        self.assertEqual(fake.events[-1], "approval.show")
        fake.row.update(state="approved", decider="human:operator")
        self.reject("handoff", "accept", nonce, stdin="accept\n")
        code, output = self.confirm("accept", nonce, b"accept later\n")
        self.assertNotEqual(code, 0, output)
        self.assertNotIn("approval.consume", fake.events)
        code, output = self.confirm("accept", nonce, b"accept\n")
        self.assertEqual(code, 0, output)
        self.assertEqual(fake.events[-2:], ["approval.show", "approval.consume"])
        grant = json.loads(self.fleet(self.desk, "handoff", "grant", nonce).stdout)
        self.assertEqual(grant["rights"], ["work-in-own-branch"])
        self.assertEqual(grant["nonce"], nonce)
        self.reject("handoff", "accept", nonce, stdin="accept\n")

        code, output = self.confirm("revoke", nonce, b"revoke\n")
        self.assertEqual(code, 0, output)
        self.reject("handoff", "grant", nonce)
        self.reject("handoff", "receive", str(file))
        self.assertEqual([row["kind"] for row in self.audit(self.build)], ["handoff.offered"])
        rows = self.audit(self.desk)
        self.assertEqual([row["kind"] for row in rows],
                         ["handoff.received", "handoff.requested", "handoff.granted", "handoff.revoked"])
        for row in rows:
            self.assertEqual(row["subject"], nonce)
            self.assertEqual(row["data"]["digest"], fake.row["subject_sha256"])
            self.assertEqual(row["data"]["peer"], "build")
            self.assertNotIn("crates/app", json.dumps(row))

    def test_mailbox_text_and_agent_socket_cannot_grant(self):
        fake = Inbox(self.oxide)
        self.addCleanup(fake.close)
        nonce, file = self.issue()
        self.fleet(self.desk, "msg", "send", "--from", "build", "--to", "operator",
                   "--kind", "handoff-offer", "--text", file.read_text())
        self.reject("handoff", "request", nonce)
        self.assertEqual(fake.events, [])
        self.receive(nonce, file)
        self.fleet(self.desk, "handoff", "request", nonce)

        fake.row.update(state="approved", decider="human:operator", requester_via="agent")
        code, output = self.confirm("accept", nonce, b"accept\n")
        self.assertNotEqual(code, 0, output)
        self.assertNotIn("approval.consume", fake.events)

        fake.row["requester_via"] = "main"
        fake.row["subject_sha256"] = "0" * 64
        code, output = self.confirm("accept", nonce, b"accept\n")
        self.assertNotEqual(code, 0, output)
        self.assertNotIn("approval.consume", fake.events)

        (self.oxide / "daemon.sock").rename(self.oxide / "agent.sock")
        previous = list(fake.events)
        code, output = self.confirm("accept", nonce, b"accept\n")
        self.assertNotEqual(code, 0, output)
        self.assertIn(b"approval inbox is unavailable", output)
        self.assertEqual(fake.events, previous)
        self.reject("handoff", "grant", nonce)

    def test_interrupted_claim_can_finish_only_its_original_grant(self):
        fake = Inbox(self.oxide)
        self.addCleanup(fake.close)
        nonce, file = self.issue()
        self.receive(nonce, file)
        self.fleet(self.desk, "handoff", "request", nonce)
        fake.row.update(state="approved", decider="human:operator")
        fake.drop_after_consume = True
        code, output = self.confirm("accept", nonce, b"accept\n")
        self.assertNotEqual(code, 0, output)
        self.reject("handoff", "grant", nonce)
        self.assertEqual(fake.row["state"], "consumed")
        code, output = self.confirm("accept", nonce, b"accept\n")
        self.assertEqual(code, 0, output)
        self.assertEqual(fake.events.count("approval.consume"), 1)
        grant = json.loads(self.fleet(self.desk, "handoff", "grant", nonce).stdout)
        self.assertEqual(grant["nonce"], nonce)
        self.assertEqual([row["kind"] for row in self.audit(self.desk)].count("handoff.granted"), 1)

    def test_policy_defaults_to_no_rights_and_revocation_precedes_acceptance(self):
        nonce, file = self.issue("--right", "deliver-message")
        self.reject("handoff", "receive", str(file))
        nonce, file = self.issue()
        policy = self.policy.read_text()
        self.policy.unlink()
        self.reject("handoff", "receive", str(file))
        self.write(self.desk, "handoff-policy.toml", policy)
        self.receive(nonce, file)
        code, output = self.confirm("revoke", nonce, b"revoke\n")
        self.assertEqual(code, 0, output)
        self.reject("handoff", "request", nonce)
        self.reject("handoff", "receive", str(file))


if __name__ == "__main__":
    unittest.main()
