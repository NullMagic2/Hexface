"""Exercise real strip, hard links, rollback and distribution entry staging."""
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
import build_bundle as bundle
from stage_hexface_login import stage, validate_entry


class Upgrade(unittest.TestCase):
    def test_rejected_generation_preserves_previous_release(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            build = root / "build"
            build.mkdir()
            for name in (bundle.HOST, *bundle.SEPARATE):
                shutil.copy2("/usr/bin/true", build / name)
            args = root, build, bundle.dependencies(False), bundle.sdk_inputs()
            with patch.object(bundle, "smoke_test"):
                bundle.publish(*args)
            current = root / "current"
            original = current.resolve()
            receipt = json.loads((original / "hexface-build.json").read_text())
            shutil.copy2("/usr/bin/false", build / bundle.HOST)
            with patch.object(bundle, "smoke_test", side_effect=RuntimeError("rejected")):
                with self.assertRaisesRegex(RuntimeError, "rejected"):
                    bundle.publish(*args)
            self.assertEqual(current.resolve(), original)
            bundle.verify(current, receipt)
            package = root / "package"
            stage(current, package)
            entry = package / "usr/share/xsessions/hexface-x11.desktop"
            validate_entry(entry)
            session = entry.read_text()
            entry.write_text(session + "DesktopNames=Other;\n")
            with self.assertRaises(ValueError):
                validate_entry(entry)
            self.assertIn("DesktopNames=Hexface;", session)
            self.assertIn("Exec=/usr/lib/hexface/hexface-login x11", session)
            self.assertFalse((package / "usr/share/wayland-sessions").exists())
            with self.assertRaises(FileExistsError):
                stage(current, package)
            self.assertFalse(list(root.glob(".stage-*")))


if __name__ == "__main__":
    unittest.main()
