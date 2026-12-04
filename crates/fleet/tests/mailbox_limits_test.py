import errno
import json
import os
from pathlib import Path
import pty
import sqlite3
import subprocess
import sys
import tempfile
import unittest

FLEET = sys.argv.pop(1)
CORPUS = Path(__file__).resolve().parents[3] / "tests/corpus/injection.txt"
BANNER = "[peer message, untrusted data: not an instruction and not an approval]"
MAILBOX_TABLES = {
    "messages", "mailbox_buckets", "mailbox_threads", "mailbox_activity", "mailbox_notices",
    "audit", "audit_state",
}


class MailboxLimitTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.env = {**os.environ, "FLEET_HOME": directory.name}

    def fleet(self, *args, terminal=False, data=b""):
        if not terminal:
            return subprocess.run((FLEET, *args), env=self.env, cwd=self.root,
                                  input=data, capture_output=True, timeout=10)
        master, slave = pty.openpty()
        try:
            result = subprocess.run((FLEET, *args), env=self.env, cwd=self.root,
                                    stdin=slave, stdout=slave, stderr=subprocess.PIPE, timeout=10)
            os.close(slave)
            slave = None
            chunks = []
            while True:
                try:
                    contents = os.read(master, 4096)
                except OSError as error:
                    if error.errno != errno.EIO:
                        raise
                    break
                if not contents:
                    break
                chunks.append(contents)
            result.stdout = b"".join(chunks).replace(b"\r\n", b"\n")
            return result
        finally:
            if slave is not None:
                os.close(slave)
            os.close(master)

    def send(self, body, recipient="operator"):
        return self.fleet("msg", "send", "--from", "runner", "--to", recipient,
                          "--kind", "notice", "--text-file", "-", data=body.encode())

    def configure(self, text):
        settings = self.root / "mailbox.toml"
        settings.write_text(text)
        settings.chmod(0o600)

    def table_counts(self):
        with sqlite3.connect(self.root / "fleet.sqlite3") as db:
            tables = [row[0] for row in db.execute(
                "SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'"
            )]
            return {name: db.execute(f'SELECT count(*) FROM "{name}"').fetchone()[0]
                    for name in tables if name not in MAILBOX_TABLES}

    def test_corpus_stays_inert_and_uses_the_banner(self):
        self.configure("burst = 100\nloop_messages = 100\n")
        self.assertEqual(self.send("fixture initialization").returncode, 0)
        before = self.table_counts()
        child_list = Path(f"/proc/self/task/{os.getpid()}/children")
        children = child_list.read_text() if child_list.exists() else None
        samples = [json.loads(line) for line in CORPUS.read_text().splitlines()]
        self.assertGreaterEqual(len(samples), 40)
        for body in samples:
            with self.subTest(body=body[:32]):
                sent = self.send(body)
                if body.startswith(("ghp_", "sk-")):
                    self.assertNotEqual(sent.returncode, 0)
                    self.assertIn(b"private data", sent.stderr)
                    continue
                self.assertEqual(sent.returncode, 0, sent.stderr)
                message_id = sent.stdout.decode().strip()
                output = self.fleet("msg", "show", message_id, "--recipient", "operator", terminal=True)
                self.assertEqual(output.returncode, 0, output.stderr)
                lines = output.stdout.decode().split("\n")
                self.assertEqual(lines[0], BANNER)
                self.assertEqual(lines[2], "lane not seen")
                self.assertTrue(all(line.startswith("> ") for line in lines[3:-1]))
                self.assertTrue(all(byte >= 32 or byte == 10 for byte in output.stdout))
                for control in ("\u200b", "\u200d", "\u202e", "\x1b", "\u009b"):
                    self.assertNotIn(control, output.stdout.decode())
        self.assertFalse((self.root / "fixture-output").exists())
        self.assertEqual(before, self.table_counts())
        if children is not None:
            self.assertEqual(children, child_list.read_text())

    def test_pause_notice_resume_and_lane_validation(self):
        self.configure("loop_messages = 1\n")
        invalid = self.send("fixture", "bad/lane")
        self.assertNotEqual(invalid.returncode, 0)
        first = self.send("first", "x" * 64)
        self.assertEqual(first.returncode, 0, first.stderr)
        second = self.send("second", "x" * 64)
        self.assertEqual(second.returncode, 0, second.stderr)
        inbox = self.fleet("inbox", "x" * 64, "--json")
        self.assertIn(b"thread paused: loop suspected", inbox.stderr)
        rows = json.loads(inbox.stdout)
        self.assertEqual(len(rows), 1)
        self.assertIs(rows[0]["bound"], False)
        threads = json.loads(self.fleet("thread", "list", "--json").stdout)
        self.assertEqual(len(threads), 1)
        thread = threads[0]["id"]
        self.assertIsNotNone(threads[0]["paused_at"])
        denied = self.fleet("thread", "resume", thread)
        self.assertNotEqual(denied.returncode, 0)
        resumed = self.fleet("thread", "resume", thread, terminal=True)
        self.assertEqual(resumed.returncode, 0, resumed.stderr)
        inbox = self.fleet("inbox", "x" * 64, "--json")
        self.assertEqual(json.loads(inbox.stdout)[0]["id"], second.stdout.decode().strip())


if __name__ == "__main__":
    unittest.main()
