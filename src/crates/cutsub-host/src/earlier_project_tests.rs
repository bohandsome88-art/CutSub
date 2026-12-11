// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! An unsupported monolithic manifest must never be opened as an empty
//! project or automatically rewritten into the current format.

use crate::{projects, session::Session};

#[test]
fn monolithic_manifests_are_rejected_without_writing_a_document() {
    for edit_key in ["tracks", "timelines", "clips", "media"] {
        let scratch = tempfile::tempdir().expect("scratch");
        let info = projects::create(
            &scratch.path().to_string_lossy(),
            "Old",
            1280,
            720,
            25,
            1,
            [0, 0, 0, 255],
        )
        .expect("creates settings");
        let root = std::path::Path::new(&info.path);
        let manifest = serde_json::json!({
            "cutsub": "0.1.0",
            "version": 2,
            "name": "Old",
            "video": { "width": 1280, "height": 720, "rateNum": 25, "rateDen": 1 },
            edit_key: [],
        });
        let bytes = serde_json::to_vec(&manifest).expect("encodes manifest");
        std::fs::write(root.join("cutsub.json"), &bytes).expect("writes old edit");

        assert!(Session::open_info(&info).is_err(), "{edit_key}");
        assert_eq!(std::fs::read(root.join("cutsub.json")).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(root).unwrap().count(), 1);
    }
}
