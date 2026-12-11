const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const slintPath = path.join(__dirname, '../../src/crates/cutsub/ui/dialogs/translation.slint');
const slint = fs.readFileSync(slintPath, 'utf8');

test('translation UI removes the online permission control and keeps workers under provider', () => {
  assert.doesNotMatch(slint, /translation\.online|Translation\.toggle\("online"/);
  const provider = slint.indexOf('Select { options: Translation.data.profiles;');
  const workers = slint.indexOf('placeholder: I18n.t("translation.workers")', provider);
  const fallback = slint.indexOf('translation.fallback', provider);
  assert.ok(provider >= 0 && workers > provider, 'workers picker must follow provider picker');
  assert.ok(fallback < 0 || workers < fallback, 'workers picker must precede fallback');
});

test('translation preview is a bounded scrollable surface sized like the prompt editor', () => {
  const preview = slint.slice(slint.indexOf('translation.preview'));
  assert.match(preview, /Flickable/);
  assert.match(preview, /height: 190px/);
  assert.match(preview, /ThinScrollbar/);
});
