"""Exercise the source gate against harmless text in an isolated checkout."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
GATE = ROOT / "ci/security-gates.sh"


class SourceGate(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        for crate in (ROOT / "crates").iterdir():
            shutil.copytree(crate / "src", self.root / "crates" / crate.name / "src")
        shutil.copytree(ROOT / "collectors", self.root / "collectors")
        (self.root / "ci").mkdir()
        self.script = self.root / "ci/security-gates.sh"
        shutil.copyfile(GATE, self.script)
        subprocess.run(
            ("git", "init", "--quiet", self.root), check=True, capture_output=True,
            env=os.environ | {"GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"},
        )

    def run_gate(self):
        return subprocess.run(
            ("bash", self.script), capture_output=True, text=True, timeout=10
        )

    def test_forbidden_calls_are_rejected_across_the_workspace(self):
        baseline = self.run_gate()
        self.assertEqual(baseline.returncode, 0, baseline.stdout + baseline.stderr)
        probe = self.root / "crates/fleet-web/src/policy_probe.rs"
        for marker in ("git push", "git tag", "git -C repo push", "remote-exec", "ssh"):
            with self.subTest(marker=marker):
                probe.write_text(f'const SAMPLE: &str = "{marker}";\n')
                result = self.run_gate()
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("policy_probe.rs", result.stdout)
        probe.unlink()

    def test_standalone_fleet_has_no_adapter_manifest(self):
        manifest = self.root / "crates/fleet/manifest.json"
        manifest.write_text("{}\n")
        result = self.run_gate()
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("manifest.json", result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
