import json
import os
from pathlib import Path
import pty
import select
import sqlite3
import subprocess
import sys
import tempfile
import unittest

FLEET = sys.argv.pop(1)


class HoldTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        host = self.root / "oxidepm"
        host.write_text(
            "#!/bin/sh\n"
            "test -z \"$FIXTURE_OUTSIDE_ENV\" || exit 2\n"
            "printf '%s\\n' \"$@\" > \"$HOME/argv\"\n"
            "if [ -f \"$HOME/refuse\" ]; then\n"
            "  printf '\\033[31mfixture refused\\033[0m\\n' >&2\n"
            "  exit 4\n"
            "fi\n"
            "if [ \"$1\" = guard ] && [ \"$3\" = list ]; then cat \"$HOME/guard.json\"; fi\n"
        )
        host.chmod(0o700)
        self.env = {**os.environ, "PATH": f"{self.root}:/usr/bin:/bin",
                    "FLEET_HOME": str(self.root), "HOME": str(self.root),
                    "OXIDEPM_HOME": str(self.root / "host-home"), "FIXTURE_OUTSIDE_ENV": "private"}
        config = Path(__file__).resolve().parent / "../../fleetd/tests/fixtures/fleet.toml"
        self.write("fleet.toml", config.read_text())

    def write(self, name, data):
        path = self.root / name
        path.write_text(data)
        path.chmod(0o600)
        return path

    def fleet(self, *args, check=True):
        return subprocess.run((FLEET, *args), env=self.env, stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=10, check=check)

    def confirm(self, *args, answer=b"yes\n"):
        master, slave = pty.openpty()
        try:
            command = subprocess.Popen((FLEET, *args), env=self.env, stdin=slave,
                                       stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            try:
                ready, _, _ = select.select([command.stdout], [], [], 10)
                self.assertTrue(ready, "confirmation prompt timed out")
                prompt = command.stdout.readline()
                self.assertIn(b"Type yes", prompt)
                self.assertFalse((self.root / "argv").exists())
                os.write(master, answer)
                stdout, stderr = command.communicate(timeout=12)
                return command.returncode, prompt + stdout, stderr
            finally:
                if command.poll() is None:
                    command.kill()
                    command.communicate(timeout=5)
        finally:
            os.close(master)
            os.close(slave)

    def audit(self):
        with sqlite3.connect(self.root / "fleet.sqlite3") as db:
            return [json.loads(payload) for payload, in db.execute("SELECT payload FROM audit ORDER BY seq")]

    def sticky(self):
        with sqlite3.connect(self.root / "fleet.sqlite3") as db:
            return db.execute("SELECT lane FROM sticky ORDER BY lane").fetchall()

    def test_set_requires_tty_and_exact_confirmation(self):
        args = ("hold", "set", "sample", "--reason", "maintenance")
        refused = self.fleet(*args, check=False)
        self.assertNotEqual(refused.returncode, 0)
        self.assertIn("interactive terminal", refused.stderr)
        self.assertFalse((self.root / "argv").exists())
        rc, _, stderr = self.confirm(*args, answer=b"yes please\n")
        self.assertNotEqual(rc, 0)
        self.assertIn(b"cancelled", stderr)
        self.assertFalse((self.root / "argv").exists())

    def test_set_and_lift_clear_project_sticky_and_audit(self):
        for lane in ("compile", "tests"):
            self.fleet("route", "--project", "sample", "--lane", lane)
        self.assertEqual(self.sticky(), [("compile",), ("tests",)])
        reason = "maintenance " + "x" * 100
        rc, prompt, stderr = self.confirm("hold", "set", "sample", "--reason", reason, "--for", "30m")
        self.assertEqual(rc, 0, stderr)
        self.assertIn(b'"--for", "30m"', prompt)
        self.assertEqual((self.root / "argv").read_text().splitlines(),
                         ["hold", "sample", "--reason", reason, "--for", "30m"])
        self.assertEqual(self.sticky(), [])
        rows = self.audit()
        self.assertEqual(rows[-1]["kind"], "hold.set")
        self.assertEqual(rows[-1]["data"]["reason"]["value"], reason[:80])
        decision = json.loads(self.fleet("route", "--project", "sample", "--json").stdout)
        self.assertIsNone(decision["chosen"])
        self.assertEqual(decision["reason"], reason)
        self.assertGreater(decision["until"], rows[-1]["at"])
        (self.root / "argv").unlink()
        rc, _, stderr = self.confirm("hold", "lift", "sample")
        self.assertEqual(rc, 0, stderr)
        self.assertEqual((self.root / "argv").read_text().splitlines(), ["release", "sample"])
        self.assertEqual(self.audit()[-1]["kind"], "hold.lift")
        self.assertEqual(json.loads(self.fleet("hold", "list", "--json").stdout)["rows"], [])

    def test_failure_is_clean_and_records_no_action(self):
        self.fleet("route", "--project", "sample", "--lane", "compile")
        self.write("refuse", "fixture")
        rc, _, stderr = self.confirm("hold", "set", "sample", "--reason", "maintenance")
        self.assertNotEqual(rc, 0)
        self.assertIn(b"fixture refused", stderr)
        self.assertNotIn(b"\x1b", stderr)
        self.assertEqual(self.sticky(), [("compile",)])
        self.assertEqual([row["kind"] for row in self.audit()], ["router.decision"])

    def test_guard_list_is_cached_and_feeds_account_routing(self):
        self.write("guard.json", json.dumps({"exit_code": 0, "result": {"active_holds": [{
            "tag": "account:slot-b", "reason": "quota pause", "expires_at": "2099-01-01T00:00:00Z"
        }]}}))
        rows = json.loads(self.fleet("hold", "list", "--refresh-guard", "--json").stdout)["rows"]
        self.assertEqual(rows[0]["source"], "guard")
        self.assertEqual(rows[0]["waiting"], "waiting: quota pause")
        self.assertEqual((self.root / "argv").read_text().splitlines(), ["guard", "hold", "list", "--json"])
        (self.root / "argv").unlink()
        decision = json.loads(self.fleet("route", "--project", "sample", "--json").stdout)
        self.assertEqual(decision["chosen"], "thorough")
        self.assertFalse((self.root / "argv").exists())


if __name__ == "__main__":
    unittest.main()
