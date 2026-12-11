"""Locale checks keep production keys and fail without changing translations."""
import contextlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("locales", ROOT / "scripts/locales.py")
locales = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(locales)


class LocaleInventoryTest(unittest.TestCase):
    def keys_in_rust(self, source):
        with tempfile.TemporaryDirectory() as directory:
            crate = Path(directory)
            (crate / "src").mkdir()
            (crate / "src/main.rs").write_text(source, encoding="utf-8")
            with patch.object(locales, "CRATE", crate):
                return locales.code_keys()

    def test_keeps_production_between_and_after_inline_test_modules(self):
        source = '''
fn before() { t("common.before"); }
#[cfg(test)]
mod tests {
    fn nested() { if true { t("test.first"); } }
}
fn between() { t("common.between"); }
#[cfg(test)]
pub(crate) mod more_tests { fn test() { t("test.second"); } }
fn after() { t("common.after"); }
'''
        self.assertEqual(self.keys_in_rust(source), {
            "common.before", "common.between", "common.after",
        })

    def test_test_module_braces_ignore_literals_and_nested_comments(self):
        tokens = [
            '// }',
            '/* } /* nested */ } */',
            r'let text = "} \\\" }";',
            'let raw = r###"} "## }"###;',
            'let bytes = br##"} "# }"##;',
            "let close = '}';",
            "let close = b'}';",
            r"let escaped = '\u{7d}';",
        ]
        for token in tokens:
            source = r'''
#[cfg(test)]
mod tests {
    fn sample<'a>(value: &'a str) {
        TOKEN
        if true { t("test.only"); }
    }
}
fn after() { t("common.after"); }
'''.replace("TOKEN", token)
            with self.subTest(token=token):
                self.assertEqual(self.keys_in_rust(source), {"common.after"})

    def test_cfg_test_use_and_external_mod_do_not_end_inventory(self):
        source = '''
#[cfg(test)]
use crate::helpers;
#[cfg(test)]
mod external_tests;
fn after() { t("common.after"); }
'''
        self.assertEqual(self.keys_in_rust(source), {"common.after"})

    def test_cfg_text_in_comments_and_raw_strings_is_not_a_module(self):
        source = '''
/* #[cfg(test)] mod example { */
const EXAMPLE: &str = r#"#[cfg(test)] mod example {"#;
fn after() { t("common.after"); }
'''
        self.assertEqual(self.keys_in_rust(source), {"common.after"})


class LocaleCheckTest(unittest.TestCase):
    def test_missing_only_locale_fails_check_without_writing_json(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            crate = root / "src/crates/cutsub"
            source = crate / "src"
            source.mkdir(parents=True)
            translations = crate / "locales"
            translations.mkdir()
            docs = root / "docs"
            docs.mkdir()
            (root / "README.md").write_text("English", encoding="utf-8")
            (docs / "README.vi.md").write_text("Vietnamese", encoding="utf-8")
            (source / "i18n.rs").write_text('''
const BUILT_IN = [
    ("en", include_str!("../locales/en.json")),
    ("vi", include_str!("../locales/vi.json")),
];
fn text() { t("common.present"); t("common.missing"); }
''', encoding="utf-8")
            (translations / "en.json").write_text(json.dumps({
                "common.present": "Present", "common.missing": "Missing",
            }), encoding="utf-8")
            (translations / "vi.json").write_text(json.dumps({
                "common.present": "Hien co",
            }), encoding="utf-8")
            before = {path.name: path.read_bytes() for path in translations.glob("*.json")}
            output = io.StringIO()
            with patch.multiple(locales, ROOT=root, CRATE=crate, LOCALES=translations,
                                I18N=source / "i18n.rs", DOCS=docs), \
                    patch.object(locales.sys, "argv", ["locales.py", "--check"]), \
                    contextlib.redirect_stdout(output):
                status = locales.main()
            self.assertEqual(status, 1, output.getvalue())
            self.assertIn("missing: common.missing", output.getvalue())
            self.assertNotIn("stale:", output.getvalue())
            self.assertEqual(before, {
                path.name: path.read_bytes() for path in translations.glob("*.json")
            })


if __name__ == "__main__":
    unittest.main()
