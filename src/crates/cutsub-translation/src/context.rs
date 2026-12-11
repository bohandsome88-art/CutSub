// SPDX-License-Identifier: AGPL-3.0-or-later
//! Explicit context analysis and continuity from already accepted pairs only.

use crate::{
    TranslationError, TranslationErrorKind as Kind,
    model::*,
    parser::{ParsedCue, ParsedReply, validate_parsed},
    prompt::PromptMessages,
    provider::Provider,
    transport::check_cancel,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

/// An analysis snapshot; prior rules and feedback are separate from source cues.
#[derive(Clone, Debug)]
pub struct ContextRequest {
    /// Configuration and original source words; no project timestamps.
    pub translation: TranslationRequest,
    /// Previous rules to revise rather than discard.
    pub previous_rules: String,
    /// User corrections for this analysis only.
    pub feedback: String,
}
impl ContextRequest {
    /// Start analysis with no previous rules or feedback.
    pub fn new(translation: TranslationRequest) -> Self {
        Self {
            translation,
            previous_rules: String::new(),
            feedback: String::new(),
        }
    }
}
/// Rules to show for review, with the extent of source sampling made explicit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogueContext {
    /// Learned rules, or explicitly supplied/empty rules when skipped.
    pub rules: String,
    /// Number of cues actually sent for analysis.
    pub sampled_cues: usize,
    /// Number of cues in the original request.
    pub total_cues: usize,
    /// False when analysis was explicitly disabled.
    pub analyzed: bool,
}
/// Analyze all cues up to 300, otherwise only the first 200, as the source does.
pub fn analyze(
    provider: &dyn Provider,
    mut input: ContextRequest,
    cancel: &AtomicBool,
) -> Result<DialogueContext, TranslationError> {
    check_cancel(cancel)?;
    input.translation.validate()?;
    crate::provider::check_profile_policy(&input.translation)?;
    let total = input.translation.cues.len();
    if !input.translation.context.auto_analyze {
        return Ok(DialogueContext {
            rules: input.translation.context.approved_rules.unwrap_or_default(),
            sampled_cues: 0,
            total_cues: total,
            analyzed: false,
        });
    }
    if total > 300 {
        input.translation.cues.truncate(200);
    }
    let sampled = input.translation.cues.len();
    let messages = analysis_messages(&input);
    input.translation.limits.batch_response_tokens = analysis_output_limit(&input, &messages)?;
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(
            input.translation.limits.timeout_seconds,
        ))
        .ok_or_else(|| TranslationError::new(Kind::Configuration, "Invalid context deadline."))?;
    let result = provider.analyze(&input, cancel);
    check_cancel(cancel)?;
    if Instant::now() >= deadline {
        return Err(TranslationError::new(
            Kind::Timeout,
            "Context analysis timed out.",
        ));
    }
    let rules = result.map_err(|e| TranslationError {
        kind: e.kind,
        provider: Some(input.translation.profile.provider),
        message: "Context analysis failed.".into(),
    })?;
    if rules.trim().is_empty() {
        return Err(TranslationError::new(
            Kind::InvalidOutput,
            "Context analysis returned no rules.",
        ));
    }
    Ok(DialogueContext {
        rules: rules.trim().into(),
        sampled_cues: sampled,
        total_cues: total,
        analyzed: true,
    })
}
/// CapCap's character/address analysis messages; numbered cues remain source data.
pub fn analysis_messages(input: &ContextRequest) -> PromptMessages {
    let r = &input.translation;
    let cues = if r.cues.len() > 300 {
        &r.cues[..200]
    } else {
        &r.cues
    };
    let mut has_speaker = false;
    let user = cues
        .iter()
        .enumerate()
        .map(|(i, cue)| {
            let text = cue.source.trim();
            match cue
                .speaker
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(speaker) => {
                    has_speaker = true;
                    format!("{}. [{speaker}]: {text}", i + 1)
                }
                None => format!("{}. {text}", i + 1),
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let speaker_clause = if has_speaker {
        "Cues contain speaker tags like [SPEAKER_00]. IMPORTANT: Note that automated diarization often merges multiple individuals of the same gender into the same tag (e.g. [SPEAKER_00] could contain both the male lead and an antagonist/stalker/rival). Analyze the dialogue cues deeply to identify all distinct characters even if tags are shared.\n"
    } else {
        "Identify all interacting characters, their genders, and social roles from dialogue cues.\n"
    };
    let mut feedback = String::new();
    let previous = input.previous_rules.trim();
    if !previous.is_empty() {
        feedback.push_str(&format!(
            "\nPREVIOUS DRAFT OF CHARACTER PROFILES (TO BE REVISED):\n\"\"\"\n{previous}\n\"\"\"\n"
        ));
    }
    let guidance = input.feedback.trim();
    if !guidance.is_empty() {
        feedback.push_str(&format!("\nCRITICAL USER CORRECTIONS & GUIDANCE (HIGHEST PRIORITY):\nThe user reviewed the character profiles and provided the following instruction:\n\"{guidance}\"\n\nMANDATORY RULES FOR APPLYING USER FEEDBACK:\n- You MUST strictly follow and prioritize the user's guidance above all else.\n- If the user indicates that two characters or their roles/genders are reversed or swapped (e.g. \"ngược\", \"đảo lại\", \"hoán đổi\"), SWAP their roles, genders, and addressing rules completely!\n- Override any previous inferences with the user's explicit corrections.\n\n"));
    }
    let template = if r
        .target_language
        .split('-')
        .next()
        .is_some_and(|s| s.eq_ignore_ascii_case("vi"))
    {
        include_str!("../prompts/context_analysis.vi.system.md")
    } else {
        include_str!("../prompts/context_analysis.neutral.system.md")
    };
    let system = crate::prompt::expand(
        template,
        &[
            ("src_lang", &r.source_language),
            ("target_lang", &r.target_language),
            ("speaker_clause", speaker_clause),
            ("feedback_and_context_clause", &feedback),
        ],
    )
    .trim()
    .to_owned();
    PromptMessages { system, user }
}

pub(crate) fn analysis_output_limit(
    input: &ContextRequest,
    messages: &PromptMessages,
) -> Result<usize, TranslationError> {
    let limits = &input.translation.limits;
    let used = crate::planner::estimate_tokens(&messages.system)
        .saturating_add(crate::planner::estimate_tokens(&messages.user))
        .saturating_add(64);
    let output = limits
        .batch_response_tokens
        .min(limits.max_output_tokens)
        .min(limits.context_tokens.saturating_sub(used));
    if output == 0 {
        return Err(TranslationError::new(
            Kind::Configuration,
            "Context analysis exceeds the configured model budget.",
        ));
    }
    Ok(output)
}
/// One accepted source/translation example; it is never a new numbered cue.
#[derive(Clone, Debug, Serialize)]
pub struct ContextPair {
    /// Original words.
    pub source: String,
    /// Accepted translated words.
    pub translated: String,
}
/// Continuity for sequential execution only, limited to four accepted pairs.
#[derive(Default, Debug)]
pub struct SequentialLedger {
    pairs: VecDeque<ContextPair>,
    confirmed_rules: Vec<String>,
}
impl SequentialLedger {
    /// Up to four final pairs from the most recently accepted batch, in order.
    pub fn pairs(&self) -> &VecDeque<ContextPair> {
        &self.pairs
    }
    /// Record atomically after full key/count/nonempty validation.
    pub fn record(
        &mut self,
        cues: &[InputCue],
        results: &[ParsedCue],
    ) -> Result<(), TranslationError> {
        validate_cues(cues, TranslationMode::Translate)?;
        let keys = cues.iter().map(|c| c.key.clone()).collect::<Vec<_>>();
        let parsed = validate_parsed(
            &ParsedReply {
                cues: results.to_vec(),
                warnings: Vec::new(),
            },
            &keys,
        )?;
        self.pairs.clear();
        for (source, target) in cues.iter().zip(&parsed.cues) {
            self.pairs.push_back(ContextPair {
                source: source.source.trim().to_owned(),
                translated: target.text.trim().to_owned(),
            });
            if self.pairs.len() > 4 {
                self.pairs.pop_front();
            }
        }
        self.confirm_addresses(cues, &parsed.cues);
        Ok(())
    }
    /// Format approved context, persistent address memory, and preceding cues.
    pub fn with_rules(&self, rules: &str) -> String {
        let mut sections = Vec::new();
        if !rules.trim().is_empty() {
            sections.push(rules.trim().to_owned());
        }
        if !self.confirmed_rules.is_empty() {
            let text = self
                .confirmed_rules
                .iter()
                .map(|r| format!("- {r}"))
                .collect::<Vec<_>>()
                .join("\n");
            sections.push(format!("### Confirmed Address Memory from Preceding Batches (Xưng hô đã xác lập ở các đoạn trước):\n{text}\nCRITICAL: Maintain strict pronoun continuity with these established character address forms."));
        }
        if !self.pairs.is_empty() {
            let text = self
                .pairs
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    format!(
                        "[{}] Source: \"{}\" -> Translated: \"{}\"",
                        i + 1,
                        p.source,
                        p.translated
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            sections.push(format!("### Preceding Dialogue Context (Bối cảnh các câu thoại liền trước - để đảm bảo tính liên tục và đúng xưng hô):\n{text}\n\nCRITICAL INSTRUCTION FOR CONTEXT:\n- The above preceding cues are provided for narrative continuity and speaker tone/pronoun reference ONLY.\n- Do NOT re-translate or include these preceding cues in your output.\n- Translate ONLY the numbered dialogue lines requested in the prompt."));
        }
        sections.join("\n\n").trim().to_owned()
    }

    fn add_confirmed_rule(&mut self, rule: String) {
        if !self
            .confirmed_rules
            .iter()
            .any(|r| r.to_lowercase() == rule.to_lowercase())
        {
            self.confirmed_rules.push(rule);
        }
    }

    fn confirm_addresses(&mut self, cues: &[InputCue], translated: &[ParsedCue]) {
        let source = cues
            .iter()
            .map(|c| c.source.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let target = translated
            .iter()
            .map(|c| c.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        if source.contains("学长") && (target.contains("anh") || target.contains("học trưởng"))
        {
            self.add_confirmed_rule(
                "学长 (Học trưởng / Upperclassman) -> Xưng hô bắt buộc: 'anh' - 'em'".into(),
            );
        }
        if source.contains("学姐") && (target.contains("chị") || target.contains("học tỷ"))
        {
            self.add_confirmed_rule(
                "学姐 (Học tỷ / Senior female) -> Xưng hô bắt buộc: 'chị' - 'em'".into(),
            );
        }
        if source.contains("学妹") || source.contains("学弟") {
            self.add_confirmed_rule(
                "学妹 / 学弟 (Đàn em / Junior) -> Xưng hô bắt buộc: 'em'".into(),
            );
        }
        if [
            "找死",
            "老子",
            "混蛋",
            "滚开",
            "放开",
            "狗东西",
            "给脸不要脸",
            "你等着",
            "这玩意",
            "问你了吗",
            "现男友",
        ]
        .iter()
        .any(|s| source.contains(s))
            || ["mày", "tao", "cô cứ đợi đấy"]
                .iter()
                .any(|s| target.contains(s))
        {
            self.add_confirmed_rule("Antagonist / Confrontation / Kẻ bám đuôi -> Xưng hô đối kháng: 'mày - tao' hoặc 'cô/hắn - tôi'. Tuyệt đối cấm xưng 'em' với kẻ bám đuôi hay dịch hăm dọa thành 'em cứ đợi đấy'.".into());
        }
        if (source.contains("哥们") || source.contains("兄弟"))
            && ["cô nương", "em gái", "bạn à", "cô em"]
                .iter()
                .any(|s| target.contains(s))
        {
            self.add_confirmed_rule("哥们 / 兄弟 (hướng về nữ hoặc trêu đùa) -> Xưng hô: 'cô nương' / 'em gái' / 'bạn' (tuyệt đối không dịch 'ông bạn' hay 'người anh em')".into());
        }
        if (source.contains("老板")
            || "张李王赵刘陈杨黄周吴"
                .chars()
                .any(|c| source.contains(&format!("{c}总"))))
            && (target.contains("sếp") || target.contains("giám đốc"))
        {
            self.add_confirmed_rule(
                "老板 / ...总 (Lãnh đạo / Sếp) -> Xưng hô bắt buộc: 'sếp' / 'giám đốc'".into(),
            );
        }
        if source.contains("师傅") || source.contains("师父") {
            self.add_confirmed_rule(
                "师傅 / 师父 -> Xưng hô bắt buộc: 'sư phụ' / 'thầy' / 'bác tài'".into(),
            );
        }
        // Counter.most_common(1) breaks ties by first occurrence in the batch.
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for word in target
            .split_whitespace()
            .filter(|w| ["em", "tao", "mày", "con", "cháu"].contains(w))
        {
            if let Some((_, count)) = counts.iter_mut().find(|(w, _)| *w == word) {
                *count += 1;
            } else {
                counts.push((word, 1));
            }
        }
        let mut dominant = None;
        for (word, count) in counts {
            if dominant.is_none_or(|(_, n)| count > n) {
                dominant = Some((word, count));
            }
        }
        if let Some((word, count)) = dominant.filter(|(_, n)| *n >= 3) {
            self.add_confirmed_rule(format!("Batch pronoun pattern: nhân vật xưng '{word}' (xuất hiện {count} lần trong batch này) — duy trì ở các batch tiếp theo."));
        }
    }
}
