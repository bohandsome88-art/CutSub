"""The release carries only browser runtime files and all its referenced assets."""
import json,pathlib,subprocess,sys,tempfile,unittest
ROOT=pathlib.Path(__file__).resolve().parents[2]
class BrowserPackage(unittest.TestCase):
    def test_stage_runtime_without_test_dependencies(self):
        with tempfile.TemporaryDirectory() as temporary:
            out=pathlib.Path(temporary)/"browser_extension"
            result=subprocess.run([sys.executable,str(ROOT/"scripts/stage-browser-extension.py"),str(out)],capture_output=True,text=True)
            self.assertEqual(result.returncode,0,result.stderr)
            manifest=json.loads((out/"manifest.json").read_text(encoding="utf-8"))
            for name in [manifest["background"]["service_worker"],manifest["action"]["default_popup"],*manifest["icons"].values(),"content.js","popup.js","NOTICE","LICENSE-CapCap-Apache-2.0.txt"]:
                self.assertTrue((out/name).is_file(),name)
            self.assertFalse((out/"node_modules").exists());self.assertFalse((out/"tests").exists())
    def test_all_desktop_stages_copy_the_extension(self):
        workflow=(ROOT/".github/workflows/build-app.yml").read_text(encoding="utf-8")
        self.assertGreaterEqual(workflow.count("scripts/stage-browser-extension.py"),3)
if __name__=="__main__":unittest.main()
