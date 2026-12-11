use std::{env, fs, path::PathBuf};

fn main() {
    let ui = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let source = ui.join("dialogs/translation.slint");
    println!("cargo:rerun-if-changed={}", source.display());
    let source = fs::read_to_string(source).unwrap().replace("\r\n", "\n");
    // Compile the actual private component verbatim; do not maintain a test copy
    // or add test-only properties/callbacks to production UI.
    let start = source.find("component Words inherits Rectangle {").unwrap();
    let end = source[start..]
        .find("\nexport component TranslationDialog")
        .unwrap()
        + start;
    let words = &source[start..end];
    let path = |p: &str| {
        ui.join(p)
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/")
            .trim_start_matches("//?/")
            .to_owned()
    };
    let structs = &source[source.find("export struct TranslationRow").unwrap()
        ..source.find("component TranslationOption").unwrap()];
    let rows_start = source
        .find("for row in Translation.data.rows: HorizontalLayout {")
        .unwrap();
    let mut depth = 0;
    let mut rows_end = rows_start;
    for (offset, c) in source[rows_start..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    rows_end = rows_start + offset + 1;
                    break;
                }
            }
            _ => (),
        }
    }
    assert!(rows_end > rows_start, "preview row block must be complete");
    let preview_rows = &source[rows_start..rows_end];
    let preview_start = source
        .find("if Translation.data.rows.length > 0: DialogSection {")
        .unwrap();
    let preview_end = source.rfind("\n    }\n}").unwrap();
    let preview_section = &source[preview_start..preview_end];
    let harness = format!(
        r#"
import {{ Theme }} from "{}";
import {{ ThinScrollbar }} from "{}";
import {{ Modal, Field, DialogSection }} from "{}";
import {{ I18n }} from "{}";
{words}
{structs}
export component PreviewSurfaceHarness inherits Window {{
    width: 610px;
    height: 600px;
    VerticalLayout {{
        {preview_section}
        Rectangle {{ vertical-stretch: 1; }}
    }}
}}
export component PreviewRowsHarness inherits Window {{
    width: 460px;
    height: 300px;
    VerticalLayout {{
        prompt-name := Field {{ value: "Custom prompt"; }}
        {preview_rows}
    }}
}}
export component WordsHarness inherits Window {{
    width: 460px;
    height: 300px;
    in property <string> value;
    in property <bool> read-only;
    in property <length> editor-height: 80px;
    out property <string> last-edit;
    out property <int> edit-count;
    out property <length> outer-y: outer.content-y;
    outer := Flickable {{
        x: 0px; y: 0px; width: 400px; height: 260px;
        content-width: self.width;
        content-height: 1000px;
        mouse-drag-pan-enabled: false;
        editor := Words {{
            x: 20px; y: 20px; width: 360px; height: root.editor-height;
            value: root.value;
            read-only: root.read-only;
            edited(text) => {{ root.last-edit = text; root.edit-count += 1; }}
        }}
    }}
    sink := TextInput {{ x: 405px; y: 20px; width: 50px; height: 28px; }}
}}
export component ModalWordsHarness inherits Window {{
    width: 460px;
    height: 300px;
    in property <string> value;
    modal := Modal {{
        open: true;
        title: "Translation";
        surface-width: 420px;
        mouse-drag-pan-enabled: false;
        VerticalLayout {{
            editor := Words {{
                min-height: 80px;
                max-height: 80px;
                value: root.value;
            }}
            Rectangle {{ min-height: 1000px; max-height: 1000px; }}
        }}
    }}
}}
"#,
        path("theme/theme.slint"),
        path("primitives/scrollbar.slint"),
        path("primitives/modal.slint"),
        path("i18n.slint")
    );
    let generated = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("words-harness.slint");
    fs::write(&generated, harness).unwrap();
    slint_build::compile_with_config(
        generated,
        slint_build::CompilerConfiguration::new().with_debug_info(true),
    )
    .unwrap();
}
