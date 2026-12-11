# Translation multiline editor regression

This standalone headless Slint harness compiles the actual private `Words`
component from `dialogs/translation.slint` without changing or copying it. It
drives Slint pointer, wheel and keyboard events and checks the runtime item
geometry, accessible text and edit callbacks. No desktop app is opened.

Run from the source workspace, reusing its target directory:

```powershell
cargo test --offline --manifest-path crates/cutsub/ui/tests/words-scroll/Cargo.toml --target-dir target -- --test-threads=1
```

The tests cover both field heights, nested dialog scrolling, scrollbar drag,
Ctrl+Home/End, visible final-line typing, read-only scrolling, and draft/focus
preservation across external model updates.

An integration case imports the actual `Modal` primitive, reproduces the
translation dialog's mouse gesture setting and verifies that its editor
scrollbar can be dragged while the outer body still responds to the wheel.
The harness uses Slint's deterministic headless text metrics; it does not open
the application or replace user-operated visual acceptance.

The preview integration case compiles the actual repeated row markup and calls
the same Rust publication helper as the pane. It types twice at a middle caret
position with a full TranslationData publication between keystrokes, then checks
that changing job identity refreshes the focused editor instead of retaining an
old draft.
