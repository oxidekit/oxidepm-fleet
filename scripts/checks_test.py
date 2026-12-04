import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
AUTHOR = "Fixture Author <fixture@example.invalid>"
ENV = {
    **os.environ,
    "GIT_CONFIG_GLOBAL": os.devnull,
    "GIT_CONFIG_SYSTEM": os.devnull,
    "GIT_AUTHOR_NAME": "Fixture Author",
    "GIT_COMMITTER_NAME": "Fixture Author",
    "GIT_AUTHOR_EMAIL": "fixture@example.invalid",
    "GIT_COMMITTER_EMAIL": "fixture@example.invalid",
}


def git(repo, *args):
    return subprocess.check_output(("git", "-C", repo, *args), env=ENV, text=True).strip()


def check(*args):
    return subprocess.run(
        (sys.executable, ROOT / "scripts/checks.py", *args),
        capture_output=True,
        text=True,
    )


class CheckTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.repo = self.root / "repo"
        self.repo.mkdir()
        self.rules = self.root / "rules"
        self.rules.write_text("fixture-marker\tfixture-only-tag\n")
        git(self.repo, "init", "--template=", "-q")
        git(self.repo, "commit", "-qm", "Initial fixture", "--allow-empty")
        self.base = git(self.repo, "rev-parse", "HEAD")

    def commit(self, content, subject="Update fixture"):
        (self.repo / "sample.txt").write_text(content + "\n")
        git(self.repo, "add", "sample.txt")
        git(self.repo, "commit", "-qm", subject)
        return f"{self.base}..HEAD"

    def marker(self, revision, author=AUTHOR):
        return check("markers", self.repo, revision, "--rules", self.rules, "--author", author)

    def test_marker_scan_accepts_ordinary_changes(self):
        self.assertEqual(self.marker(self.commit("ordinary text")).returncode, 0)

    def test_marker_scan_flags_commit_message(self):
        result = self.marker(self.commit("ordinary text", "fixture-only-tag"))
        self.assertEqual(result.returncode, 1)
        self.assertIn("fixture-marker", result.stdout)
        self.assertNotIn("fixture-only-tag", result.stdout)

    def test_marker_scan_flags_added_line_even_if_later_removed(self):
        self.commit("fixture-only-tag")
        result = self.marker(self.commit("ordinary text"))
        self.assertEqual(result.returncode, 1)
        self.assertIn("sample.txt:1 fixture-marker", result.stdout)

    def test_marker_scan_flags_unexpected_author(self):
        result = self.marker(self.commit("ordinary text"), "Another <other@example.invalid>")
        self.assertEqual(result.returncode, 1)
        self.assertIn("unexpected-author", result.stdout)

    def test_secret_scan_accepts_ordinary_changes(self):
        self.assertEqual(check("secrets", self.repo, self.commit("ordinary text")).returncode, 0)

    def test_secret_scan_prints_only_location_and_rule(self):
        values = {
            "private-key": "-----BEGIN " + "PRIVATE KEY-----",
            "github-token": "gh" + "p_" + "x" * 36,
            "service-token": "sk" + "-" + "x" * 32,
            "access-key": "AK" + "IA" + "X" * 16,
            "secret-assignment": "api_key=" + "b" * 64,
            "bearer-header": "Authorization: " + "Bearer " + "fixture-sample",
        }
        result = check("secrets", self.repo, self.commit("\n".join(values.values())))
        self.assertEqual(result.returncode, 1)
        for line, (rule, value) in enumerate(values.items(), 1):
            self.assertIn(f"sample.txt:{line} {rule}", result.stdout)
            self.assertNotIn(value, result.stdout)

    def write_pinned_schemas(self):
        for path in (ROOT / "contract/PINNED").read_text().splitlines()[1:]:
            target = self.repo / path
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes((ROOT / "contract/schemas" / target.name).read_bytes())
    def test_drift_refuses_an_added_schema(self):
        self.write_pinned_schemas()
        (self.repo / "ui-web/schemas/extra.schema.json").write_text("{}\n")
        git(self.repo, "add", ".")
        git(self.repo, "commit", "-qm", "Add schemas")
        result = check("drift", self.repo, "HEAD")
        self.assertEqual(result.returncode, 1)
        self.assertIn("added ui-web/schemas/extra.schema.json", result.stdout)

    def test_drift_refuses_changed_and_missing_schemas(self):
        self.write_pinned_schemas()
        git(self.repo, "add", ".")
        git(self.repo, "commit", "-qm", "Add schemas")
        self.assertEqual(check("drift", self.repo, "HEAD").returncode, 0)
        changed = self.repo / "ui-web/schemas/lane.schema.json"
        changed.write_text("{}\n")
        (changed.parent / "agents.schema.json").unlink()
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "-qm", "Change schemas")
        result = check("drift", self.repo, "HEAD")
        self.assertEqual(result.returncode, 1)
        self.assertIn("changed ui-web/schemas/lane.schema.json", result.stdout)
        self.assertIn("missing ui-web/schemas/agents.schema.json", result.stdout)


if __name__ == "__main__":
    unittest.main()
