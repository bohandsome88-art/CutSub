# Executed CapCap payload fixtures

`payloads.json` contains outgoing **system and user messages**, plus rolling
context results, captured by executing the local CapCap reference implementation.
The expected values do not import or invoke CutSub code.

Regenerate with Python's standard library only:

```powershell
python src/crates/cutsub-translation/tests/fixtures/capcap/generate.py D:/abc/CapCap
```

Run from the CutSub repository root, or invoke the generator by its absolute
path. The source tree is read-only: bytecode writes are disabled, and a synthetic
Python package prevents GUI package initialization. A recorder replaces only the
external model call; CapCap builds the actual arguments. Context continuity is
produced by its real `RollingContextLedger`, `update_ledger_from_batch`, and
`build_rolling_context_guidance` functions.

`provenance.json` pins SHA-256 hashes for all four reference modules, source
prompt assets and the generated fixture. A changed reference snapshot requires
review of the regenerated payload differences.

The cases cover all 11 genre presets, custom edits and exact placeholders,
leading/trailing and internal whitespace, speakers and duplicate speaker
instructions, Vietnamese and non-Vietnamese targets, approved context,
refinement genre inheritance, dubbing mode, OCR, character analysis, prior
profiles and review feedback, the last four accepted pairs, a shorter next
batch replacing the tail, confirmed address extraction, persistent deduplication,
pronoun frequency ties, and negative address-memory guards.

CutSub intentionally keeps its existing strict input/key/draft validation;
invalid requests are not sent even where the reference builder permits them.
The fixtures contain invented dialogue only and no project IDs, timestamps,
credentials or model reasoning.
