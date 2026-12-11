#![allow(dead_code)]
use cutsub_translation::model::*;

pub fn request(count: usize, provider: ProviderId) -> TranslationRequest {
    let cues = (0..count)
        .map(|i| InputCue {
            key: CueKey(format!("cue-{i}")),
            source: "a".into(),
            draft: None,
            speaker: None,
        })
        .collect();
    let mut profile = ProviderProfile::new("primary", provider);
    profile.model = Some("fixture-model".into());
    let mut request = TranslationRequest::new("job-test", cues, "auto", "vi", profile);
    request.online_allowed = true;
    request.context.auto_analyze = false;
    request.context.review_before_translation = false;
    request
}
