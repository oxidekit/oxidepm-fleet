import datetime
import hashlib
import json
import os
import subprocess
import tempfile
import sys
import re
import unittest

from pathlib import Path

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry

from checks import ROOT, SCHEMAS, load_pin


FORMATS = FormatChecker()


@FORMATS.checks("date-time", raises=ValueError)
def date_time(value):
    if not isinstance(value, str):
        return True
    if not re.fullmatch(
        r"[0-9]{4}-[0-9]{2}-[0-9]{2}[Tt][0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]+)?"
        r"(?:[Zz]|[+-](?:[01][0-9]|2[0-3]):[0-5][0-9])",
        value,
    ):
        return False
    datetime.datetime.fromisoformat(value.upper())
    return True


class ContractTests(unittest.TestCase):
    def test_pin_integrity(self):
        load_pin()
        manifest = {
            path: digest
            for digest, path in (
                line.split("  ", 1)
                for line in (ROOT / "contract/SHA256SUMS").read_text().splitlines()
            )
        }
        pinned = set(SCHEMAS.glob("*.schema.json"))
        pinned.add(ROOT / "contract/LICENSE-APACHE")
        self.assertEqual(set(manifest), {str(path.relative_to(ROOT / "contract")) for path in pinned})
        for path in pinned:
            self.assertEqual(
                hashlib.sha256(path.read_bytes()).hexdigest(),
                manifest[str(path.relative_to(ROOT / "contract"))],
            )

    def test_pin_against_configured_source(self):
        if repo := os.environ.get("FLEET_VIEW_SCHEMA_SRC"):
            commit, _ = load_pin()
            for ref in (commit, "origin/main"):
                with self.subTest(ref=ref):
                    subprocess.run((ROOT / "scripts/contract-drift.sh", repo, ref), check=True)

    def test_local_records_against_their_schemas(self):
        path = ROOT / "crates/fleet-types/tests/fixtures/records.json"
        fixtures = json.loads(path.read_text())
        schemas = {
            path.name.removesuffix(".schema.json"): json.loads(path.read_text())
            for path in (ROOT / "schemas").glob("*.schema.json")
        }
        self.assertEqual(set(fixtures), set(schemas))
        for name, sample in sorted(fixtures.items()):
            with self.subTest(schema=name):
                schema = schemas[name]
                Draft202012Validator.check_schema(schema)
                check = Draft202012Validator(schema, registry=Registry())
                check.validate(sample)
                if name != "lane":
                    self.assertFalse(check.is_valid({**sample, "schema": 2}))
                else:
                    self.assertNotIn("schema", sample)
                self.assertFalse(check.is_valid({**sample, "extra": None}))

    def test_records_only_view_fixture_data(self):
        fixture = json.loads((ROOT / "contract/fixtures/lanes-document.json").read_text())
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            snapshot = root / "input.json"
            frames = root / "input.jsonl"
            output = root / "fixtures"
            snapshot.write_text(json.dumps(fixture["valid"][1]))
            frames.write_text("\n".join(json.dumps({
                "type": "event", "seq": seq, "data": {"unused": "fixture-canary"},
            }) for seq in range(21)))
            subprocess.run((ROOT / "scripts/record-view-fixtures.sh", snapshot, frames, output),
                           env={**os.environ, "FLEET_PYTHON": sys.executable}, check=True)
            self.assertEqual(output.stat().st_mode & 0o777, 0o700)
            self.assertEqual((output / "snapshot.json").stat().st_mode & 0o777, 0o600)
            self.assertEqual(json.loads((output / "snapshot.json").read_text()), fixture["valid"][1])
            self.assertEqual([json.loads(line) for line in (output / "events.jsonl").read_text().splitlines()],
                             [{"type": "event", "seq": seq} for seq in range(20)])

    def test_wire_fixtures(self):
        fixture_dir = ROOT / "contract/fixtures"
        fixtures = {path.stem: json.loads(path.read_text()) for path in fixture_dir.glob("*.json")}
        self.assertEqual(set(fixtures), {path.name.removesuffix(".schema.json") for path in SCHEMAS.glob("*.json")})
        for name, examples in sorted(fixtures.items()):
            schema = json.loads((SCHEMAS / (name + ".schema.json")).read_text())
            Draft202012Validator.check_schema(schema)
            validator = Draft202012Validator(schema, registry=Registry(), format_checker=FORMATS)
            for classification, expected_valid in [("valid", True), ("invalid", False)]:
                self.assertTrue(examples[classification])
                for sample in examples[classification]:
                    with self.subTest(schema=name, classification=classification, sample=sample):
                        self.assertEqual(validator.is_valid(sample), expected_valid)


if __name__ == "__main__":
    unittest.main()
