# Subtitle translation fixtures

The numbered Unicode reply is a synthetic fixture written for CutSub. Its
expected values are hand-checked in `tests/parser.rs`; it contains no user
media, account data, API response or credentials.

The parser cases cover the output contract found in CapCap's
`app/translation/srt_utils.py` and provider tests. The Rust tests execute the
new production parser, rather than importing or replacing the Python code.

Overlapping and exact-tick subtitle cases belong to `cutsub-doc/tests/subtitles.rs`,
where the real document timing and undo machinery can be exercised.
