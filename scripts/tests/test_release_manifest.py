"""Published binary downloads belong to the fork; model mirrors stay upstream."""
import importlib.util
from pathlib import Path
import tempfile
import unittest


class ReleaseManifestTest(unittest.TestCase):
    def test_manifest_lists_only_present_fork_bundles_with_upstream_models(self):
        root = Path(__file__).resolve().parents[2]
        spec = importlib.util.spec_from_file_location("release_models", root / "scripts/models.py")
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        with tempfile.TemporaryDirectory() as directory:
            bundles = Path(directory)
            (bundles / "CutSub-9.8.7-windows-x86_64-setup.exe").write_bytes(b"abc")
            (bundles / "CutSub-9.8.7-windows-x86_64-portable.zip").write_bytes(b"hello")
            manifest = module.release_manifest("9.8.7", "v9.8.7", bundles)

        self.assertEqual(set(manifest["binaries"]), {"windows"})
        self.assertEqual(set(manifest["binaries"]["windows"]), {"x86_64"})
        windows = manifest["binaries"]["windows"]["x86_64"]
        self.assertEqual(windows["setup"], {
            "file": "CutSub-9.8.7-windows-x86_64-setup.exe",
            "url": "https://github.com/bohandsome88-art/CutSub/releases/download/v9.8.7/CutSub-9.8.7-windows-x86_64-setup.exe",
            "bytes": 3,
            "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        })
        self.assertEqual(windows["portable"], {
            "file": "CutSub-9.8.7-windows-x86_64-portable.zip",
            "url": "https://github.com/bohandsome88-art/CutSub/releases/download/v9.8.7/CutSub-9.8.7-windows-x86_64-portable.zip",
            "bytes": 5,
            "sha256": "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824",
        })
        self.assertEqual(set(windows), {"setup", "portable"})
        self.assertTrue(manifest["models"])
        for model in manifest["models"].values():
            self.assertTrue(model["url"].startswith("https://github.com/jub0t/Concat/releases/download/"))
            self.assertEqual(model["sources"][0], model["url"])


if __name__ == "__main__":
    unittest.main()
