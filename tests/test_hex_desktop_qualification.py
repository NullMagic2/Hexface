"""Module: hexface.tests.hex_desktop_qualification
Purpose: Refuse incomplete, altered or overstated acceptance inventories.
Created: 2026-12-10
Architecture: Disposable evidence trees exercise the standalone qualification tool without
starting services or accepting a recorded bounded trace as full release qualification.
"""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

SPEC = importlib.util.spec_from_file_location(
    "qualification", Path(__file__).resolve().parents[1] / "tools/qualify_hex_desktop.py")
qualification = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(qualification)


class QualificationTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="hex-desktop-qualification-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        (self.root / "reports").mkdir()
        (self.root / "milestones").mkdir()
        (self.root / "evidence.rs").write_text("source and implementation and acceptance\n")
        self.matrix = {
            "implementation_scoring": {"testing_counts": False},
            "evidence": {"code": {"path": "evidence.rs", "sha256": qualification.sha(self.root / "evidence.rs"),
                "anchors": [{"text": "source and implementation", "line": 1}]}},
            "behaviors": [{"id": f"XD{i:02}", "behavior": "contract", "contract_kind": "upstream-parity",
                "status": "existing" if i <= 56 else "gap",
                **{field: [{"file": "code", "anchor": 0}] for field in ["source_refs", "rust_refs", "test_refs"]}}
                for i in range(1, 65)],
        }
        self.write("reports/hex-desktop-source-baseline.json", {"baseline": {"version": "4.20.3"}})
        self.traces = self.root / "traces.json"
        self.receipt = {"schema_version": 1, "traces": [
            {"engine": engine, "sha256": "a" * 64, "version": version,
             "headless_information": [{"success": True}],
             "assertions": sorted(qualification.ASSERTIONS),
             "isolation": "private Xvfb, session bus, Xfconf and temporary XDG roots"}
            for engine, version in [("installed-upstream", "This is xfdesktop version 4.20.1"), ("rust", "Hex-desktop 0.5.0")]]}
        self.flush()

    def write(self, path, value):
        (self.root / path).write_text(json.dumps(value))

    def flush(self):
        self.write("milestones/hex-desktop-milestones.json", self.matrix)
        self.traces.write_text(json.dumps(self.receipt))

    def test_inventory_keeps_implementation_test_reference_and_release_boundaries_separate(self):
        result = qualification.inventory(self.root, self.traces)
        self.assertEqual(result["implementation"], {"total": 64, "implemented": 56, "testing_credit": 0})
        self.assertFalse(result["release_qualified"])
        self.assertFalse(result["reference"]["executed_version_matches_frozen"])
        self.assertFalse(result["reference"]["full_frozen_engine_differential"])

    def test_missing_contract_or_implementation_evidence_is_rejected(self):
        self.matrix["behaviors"][0]["rust_refs"] = []
        self.flush()
        with self.assertRaisesRegex(ValueError, "lacks source, code or test"):
            qualification.inventory(self.root, self.traces)
        self.matrix["behaviors"].pop()
        self.flush()
        with self.assertRaisesRegex(ValueError, "64-contract"):
            qualification.inventory(self.root, self.traces)

    def test_changed_evidence_hash_and_missing_anchor_are_rejected(self):
        (self.root / "evidence.rs").write_text("changed source\n")
        with self.assertRaisesRegex(ValueError, "Changed evidence"):
            qualification.inventory(self.root, self.traces)
        self.matrix["evidence"]["code"]["sha256"] = qualification.sha(self.root / "evidence.rs")
        self.flush()
        with self.assertRaisesRegex(ValueError, "Missing evidence anchor"):
            qualification.inventory(self.root, self.traces)

    def test_incomplete_engine_traces_and_test_derived_implementation_credit_are_rejected(self):
        self.receipt["traces"][0]["assertions"].pop()
        self.flush()
        with self.assertRaisesRegex(ValueError, "Incomplete bounded"):
            qualification.inventory(self.root, self.traces)
        self.matrix["implementation_scoring"]["testing_counts"] = True
        self.flush()
        with self.assertRaisesRegex(ValueError, "Testing cannot"):
            qualification.inventory(self.root, self.traces)


if __name__ == "__main__":
    unittest.main()
