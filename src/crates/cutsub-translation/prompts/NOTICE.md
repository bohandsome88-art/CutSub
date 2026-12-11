# CapCap prompt attribution

The prompt catalogues, preset Markdown files, and subtitle translation,
refinement, dubbing rewrite and OCR templates in this directory are copied
unchanged from the local CapCap source snapshot inspected on 2026-11-29.
The context_analysis.*.system.md files preserve the analysis f-string text
from app/translation/context_analyzer.py, with interpolations represented as
named template placeholders.

Upstream project: https://github.com/notepower2k1/CapCap
Source directory: app/translation/prompts/
Licence: Apache-2.0; its complete text is retained in LICENSE-CapCap.txt.
Original authorship and any notices remain with the CapCap contributors.

The Rust renderer preserves CapCap's message format and required output
contract. Source-executed fixture payloads and SHA-256 provenance are retained
under tests/fixtures/capcap/. No hidden model reasoning is requested or retained.
