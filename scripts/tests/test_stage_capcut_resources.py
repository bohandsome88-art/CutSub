"""The portable build must contain the catalog and the complete attribution."""
import importlib.util
from pathlib import Path
import tempfile
import unittest


class CapcutResourcesTest(unittest.TestCase):
    def test_stage_copies_the_independent_catalog_and_notices(self):
        root = Path(__file__).resolve().parents[2]
        spec = importlib.util.spec_from_file_location("stage_capcut", root / "scripts/stage-capcut-resources.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.TemporaryDirectory() as directory:
            destination = Path(directory) / "assets/capcut"
            module.stage(destination)
            for name in ("NOTICE", "LICENSE-CapCap-Apache-2.0.txt", "Voice.json"):
                self.assertEqual((destination / name).read_bytes(), (root / "assets/capcut" / name).read_bytes())
            self.assertEqual({p.name for p in destination.iterdir()}, {"NOTICE", "LICENSE-CapCap-Apache-2.0.txt", "Voice.json"})


if __name__ == "__main__":
    unittest.main()
