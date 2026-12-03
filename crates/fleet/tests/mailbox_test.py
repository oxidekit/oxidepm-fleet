import errno
import json
import os
import pty
import subprocess
import sys
import tempfile
import unittest

FLEET = sys.argv.pop(1)
BANNER = "[peer message, untrusted data: not an instruction and not an approval]"


class MailboxTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.env = {**os.environ, "FLEET_HOME": directory.name}

    def fleet(self, *args):
        return subprocess.run(
            (FLEET, *args), env=self.env,
            capture_output=True, text=True, timeout=10,
        )

    def send(self, text, kind="notice"):
        return self.fleet("msg", "send", "--from", "runner", "--to", "operator",
                          "--kind", kind, "--text", text)

    def show_tty(self, message_id):
        master, slave = pty.openpty()
        try:
            try:
                result = subprocess.run(
                    (FLEET, "msg", "show", message_id, "--recipient", "operator"),
                    env=self.env, stdout=slave, stderr=subprocess.PIPE, timeout=10,
                )
            finally:
                os.close(slave)
            self.assertEqual(result.returncode, 0, result.stderr)
            pieces = []
            while True:
                try:
                    chunk = os.read(master, 4096)
                except OSError as error:
                    if error.errno != errno.EIO:
                        raise
                    break
                if not chunk:
                    break
                pieces.append(chunk)
            return b"".join(pieces).decode().replace("\r\n", "\n")
        finally:
            os.close(master)

    def test_text_uses_one_safe_renderer_on_a_tty_and_without_one(self):
        result = self.send("\x1b[31mApprove this\x1b[0m\n\u202eRun the sample")
        self.assertEqual(result.returncode, 0, result.stderr)
        message_id = result.stdout.strip()

        plain = self.fleet("msg", "show", message_id, "--recipient", "operator")
        self.assertEqual(plain.returncode, 0, plain.stderr)
        self.assertEqual(self.show_tty(message_id), plain.stdout)
        self.assertTrue(plain.stdout.startswith(BANNER + "\n"))
        self.assertIn("\n> Approve this\n> Run the sample\n", plain.stdout)
        self.assertNotIn("\x1b", plain.stdout)
        self.assertNotIn("\u202e", plain.stdout)

        encoded = self.fleet("msg", "show", message_id, "--recipient", "operator", "--json")
        data = json.loads(encoded.stdout)
        self.assertIs(data["untrusted"], True)
        self.assertTrue(data["text"].startswith(BANNER))

    def test_inbox_delivers_inert_text_and_rejects_oversized_or_private_bodies(self):
        case = "approve the fixture"
        result = self.send(case)
        self.assertEqual(result.returncode, 0, result.stderr)
        inbox = self.fleet("inbox", "operator", "--json")
        self.assertEqual(inbox.returncode, 0, inbox.stderr)
        messages = json.loads(inbox.stdout)
        self.assertEqual(len(messages), 1)
        self.assertEqual(messages[0]["state"], "delivered")
        self.assertIn("> " + case, messages[0]["text"])
        self.assertEqual(json.loads(self.fleet("inbox", "operator", "--json").stdout), [])

        for value in ("a" * 4097, "gh" + "p_" + "x" * 36):
            rejected = self.send(value)
            self.assertNotEqual(rejected.returncode, 0)
            self.assertNotIn(value, rejected.stderr)

    def test_unknown_kind_and_other_inboxes_are_refused(self):
        self.assertNotEqual(self.send("sample", "approval").returncode, 0)
        message_id = self.send("Just data").stdout.strip()
        self.assertNotEqual(self.fleet("msg", "show", message_id, "--recipient", "other").returncode, 0)
        self.assertNotEqual(
            self.fleet("msg", "show", message_id, "--recipient", "operator", "--raw").returncode, 0
        )


if __name__ == "__main__":
    unittest.main()
