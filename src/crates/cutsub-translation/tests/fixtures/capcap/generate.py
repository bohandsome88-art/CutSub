"""Regenerate expected payloads by executing the read-only CapCap reference.

Usage: python generate.py D:/abc/CapCap
No CutSub implementation is imported, and no CapCap source is changed.
The synthetic package avoids executing CapCap's GUI package initializers.
"""

from __future__ import annotations

import contextlib
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import sys
import types

sys.dont_write_bytecode = True


def main() -> None:
    root = Path(sys.argv[1]).resolve()
    source = root / "app" / "translation"
    package_name = "capcap_payload_reference"
    package = types.ModuleType(package_name)
    package.__path__ = [str(source)]
    sys.modules[package_name] = package

    def load(name):
        full_name = f"{package_name}.{name}"
        spec = importlib.util.spec_from_file_location(full_name, source / f"{name}.py")
        module = importlib.util.module_from_spec(spec)
        sys.modules[full_name] = module
        spec.loader.exec_module(module)
        return module

    loader = load("prompt_loader")
    # Avoid runtime_paths imports, whose application startup can import GUI code.
    loader.prompt_directory = lambda: source / "prompts"
    scope = load("prompt_context")
    builder = load("prompt_builder")
    context = load("context_analyzer")
    out = Path(__file__).resolve().parent

    translations = []

    def translation(name, *, preset="general_default", src="zh", target="vi", texts=None,
                    drafts=None, speakers=None, style="", custom="", rules="", ocr=False):
        texts = texts or ["你好", "谢谢", "再见"]
        # CutSub's explicit OCR checkbox maps to CapCap's style mode marker.
        with scope.translation_prompt_scope(preset):
            system, user = builder.build_translation_messages(
                source_texts=texts, translated_texts=drafts, source_speakers=speakers,
                src_lang=src, target_lang=target, style_instruction=style,
                custom_system_prompt=custom, context_guidance=rules,
            )
        translations.append(dict(
            name=name, source=src, target=target,
            mode="rewrite" if drafts else "translate",
            options=dict(preset_id=preset, style_instruction=style,
                         custom_system_prompt=custom, ocr_capture=ocr),
            cues=[dict(key=f"cue-{i}", source=text,
                       draft=drafts[i] if drafts else None,
                       speaker=speakers[i] if speakers else None)
                  for i, text in enumerate(texts)],
            context=rules, system=system, user=user,
        ))

    for preset in loader.load_translation_presets():
        translation(f"preset_{preset['id']}", preset=preset["id"],
                    style="  spoken and concise  ", rules="  APPROVED: anh - em  ")
    translation("non_vi", preset="zh_wuxia_xianxia", target="ja-JP", rules="  Reviewed names  ")
    translation("underscore_target_uses_neutral_prompt", target="vi_VN")
    translation("custom_trim_and_exact_placeholders", src="auto", target="en",
                texts=["  source  A  ", "line\nnext"], speakers=[" SPEAKER_00 ", "  "],
                custom=" \nCUSTOM {{source_lang}} -> {{target_lang}}.{{style_clause}}\n{{context_guidance}}\n{{ target_lang }}  ",
                style="  preserve pauses  ", rules="  Reviewed {{target_lang}} stays literal  ")
    translation("custom_existing_guidance_and_speaker_instruction", texts=["你好"],
                speakers=[" S0 "], rules="RULES", custom="Custom RULES\n### Speaker Tags Instruction:\nMine.")
    translation("speaker_tags", speakers=[" SPEAKER_00 ", "", "SPEAKER_01"])
    translation("refinement_inherits_genre", preset="zh_urban", drafts=["Xin chào", "Cảm ơn", "Tạm biệt"],
                custom="Ignored for rewrite", rules=" Reviewed context ", style="  natural  ")
    translation("non_vi_refinement_does_not_inherit", preset="zh_urban", target="en",
                drafts=["Hello", "Thanks", "Bye"])
    translation("dubbing_rewrite", preset="ja_anime_school", drafts=["Xin chào", "Cảm ơn", "Tạm biệt"],
                style="[MODE=DUBBING_REWRITE] Speak briefly")
    translation("ocr_preserves_spaces", texts=["  A  B\r\n C\tD  ", "X\u2028Y"],
                style="[mode=ocr_capture]", ocr=True, speakers=["S0", ""])
    translation("ocr_custom", texts=[" A  B\nC "], custom=" OCR {{target_lang}} ",
                style="[mode=ocr_capture]", ocr=True)

    analyses = []
    for name, target, speakers, previous, feedback in [
        ("vi_plain", "vi", [None, None], "", ""),
        ("vi_speaker_feedback", "vi-VN", [" SPEAKER_00 ", ""], "  PRIOR: roles reversed.  ", "  Đảo lại vai và giới tính.  "),
        ("non_vi_feedback", "en", ["S0", "S1"], " Existing rules ", " Use formal titles "),
    ]:
        texts = ["  学长，你好  ", "再见\n朋友"]
        captured = {}

        class Recorder:
            def generate_text(self, **kwargs):
                captured.update(kwargs)
                return "accepted rules"

        with contextlib.redirect_stdout(io.StringIO()):
            context.learn_dialogue_context(
                source_segments=[dict(text=t, speaker=s) for t, s in zip(texts, speakers)],
                polisher=Recorder(), src_lang="zh-Hans", target_lang=target,
                existing_context=previous, user_guidance=feedback, raise_on_error=True,
            )
        analyses.append(dict(name=name, source="zh-Hans", target=target,
                             cues=[dict(key=f"cue-{i}", source=t, draft=None, speaker=s)
                                   for i, (t, s) in enumerate(zip(texts, speakers))],
                             previous_rules=previous, feedback=feedback,
                             system=captured["system_msg"], user=captured["user_msg"]))

    ledger_scenarios = []
    for name, rules, batches in [
        ("four_tail_and_short_batch_replacement", "  APPROVED RULES  ", [
            [(f"  source {i}  ", f"  target {i}  ") for i in range(6)],
            [("new source", "new target")],
        ]),
        ("confirmed_addresses_and_dedup", "BASE", [
            [("学长 学姐 学妹 学弟", "anh chị em em em"),
             ("找死 哥们", "cô nương mày tao"),
             ("老板 张总 师父", "sếp giám đốc sư phụ")],
            [("学长 师傅", "anh em em em")],
        ]),
        ("generic_pronoun_tie_uses_first_seen", "", [
            [("one", "con cháu con cháu con cháu"), ("two", "plain")],
        ]),
        ("negative_memory_guards", "", [[("学长 学姐 兄弟 王总", "hello friend")]]),
    ]:
        ledger = context.RollingContextLedger(rules)
        expected_steps = []
        for pairs in batches:
            context.update_ledger_from_batch(ledger, [p[0] for p in pairs], [p[1] for p in pairs])
            expected_steps.append(dict(pairs=pairs, guidance=context.build_rolling_context_guidance(ledger),
                                       preceding_cues=ledger.preceding_cues.copy()))
        ledger_scenarios.append(dict(name=name, rules=rules, steps=expected_steps))

    fixture = dict(translations=translations, analyses=analyses, ledgers=ledger_scenarios)
    output = out / "payloads.json"
    output.write_text(json.dumps(fixture, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    sources = [source / f"{name}.py" for name in
               ("prompt_builder", "prompt_loader", "prompt_context", "context_analyzer")]
    sources += sorted((source / "prompts").rglob("*.md"))
    sources += sorted((source / "prompts").glob("*.json"))
    provenance = dict(reference_root=str(root), generated_on="2026-11-29",
                      execution="Unmodified source modules loaded in a synthetic package; fake generate_text captures outgoing arguments only.",
                      source_sha256={str(p.relative_to(root)).replace("\\", "/"): hashlib.sha256(p.read_bytes()).hexdigest()
                                     for p in sources},
                      fixture_sha256=hashlib.sha256(output.read_bytes()).hexdigest())
    (out / "provenance.json").write_text(json.dumps(provenance, indent=2) + "\n", encoding="utf-8")
    print(f"Generated {len(translations)} translations, {len(analyses)} analyses and {len(ledger_scenarios)} ledger scenarios.")


if __name__ == "__main__":
    main()
