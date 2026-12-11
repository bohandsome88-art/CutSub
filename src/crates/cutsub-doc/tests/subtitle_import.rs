//! Native subtitle import keeps every supplied clock, including overlap/equal starts.
mod fixture;
use cutsub_doc::{
    Tick, TickLen,
    commands::{self, Command, Cue},
    model::{CaptionLook, Content, SubtitleRole},
};

#[test]
fn subtitle_import_preserves_overlapping_equal_starts_and_one_original_group() {
    let f = fixture::fixture();
    let command = Command::ImportSubtitles {
        look: CaptionLook::default(),
        cues: vec![
            Cue {
                start: Tick::new(705_600_001),
                len: TickLen::new(1_411_200_001).unwrap(),
                words: "A".into(),
            },
            Cue {
                start: Tick::new(1_411_200_001),
                len: TickLen::new(1_411_200_001).unwrap(),
                words: "B".into(),
            },
            Cue {
                start: Tick::new(1_411_200_001),
                len: TickLen::new(705_600_001).unwrap(),
                words: "C".into(),
            },
        ],
    };
    let (doc, _) = commands::made(&f.doc, &command).unwrap();
    let mut rows = doc.items.iter().map(|(_, i)| i).collect::<Vec<_>>();
    rows.sort_by_key(|i| i.start);
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows.iter()
            .map(|i| (i.start.get(), i.len.get()))
            .collect::<Vec<_>>(),
        [
            (705_600_001, 1_411_200_001),
            (1_411_200_001, 1_411_200_001),
            (1_411_200_001, 705_600_001)
        ]
    );
    let lanes = rows
        .iter()
        .map(|i| i.lane)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(lanes.len(), 3);
    let groups = lanes
        .iter()
        .map(|id| doc.lanes.get(*id).unwrap().subtitle_track.as_ref().unwrap())
        .collect::<Vec<_>>();
    assert!(
        groups
            .iter()
            .all(|t| t.role == SubtitleRole::Original && t.group_key == groups[0].group_key)
    );
    let mut keys = std::collections::BTreeSet::new();
    for row in rows {
        let meta = row.subtitle.as_ref().unwrap();
        assert!(keys.insert(meta.cue_key.clone()));
        assert!(matches!(&row.content,Content::Title(t) if t.content==meta.original_text));
    }
}

#[test]
fn subtitle_import_rejects_invalid_source_without_changing_document() {
    let f = fixture::fixture();
    for (at, words) in [(-1, "negative"), (0, " ")] {
        let command = Command::ImportSubtitles {
            look: CaptionLook::default(),
            cues: vec![Cue {
                start: Tick::new(at),
                len: TickLen::new(705_600_000).unwrap(),
                words: words.into(),
            }],
        };
        assert!(commands::made(&f.doc, &command).is_err());
        assert!(f.doc.items.is_empty());
    }
}
