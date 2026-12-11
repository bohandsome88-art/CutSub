//! Installed CapCut native transport. Its library stays inside a CutSub worker.
use super::{
    Settings,
    api::{HttpRequest, HttpResponse, Transport, Web},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

/// Resolve an explicit installation or the numerically newest discovered version.
pub fn find_library(configured: Option<&Path>) -> Result<PathBuf, String> {
    if !cfg!(target_os = "windows") {
        return Err("CapCut PC requires Windows".into());
    }
    let mut roots = Vec::new();
    if let Some(path) = configured.filter(|p| !p.as_os_str().is_empty()) {
        if path
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("sscronet.dll"))
        {
            return path
                .is_file()
                .then(|| path.to_path_buf())
                .ok_or_else(|| "The selected CapCut DLL was not found".into());
        }
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            && !path.is_file()
        {
            return Err("The selected CapCut executable was not found".into());
        }
        roots.push(
            if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            {
                path.parent().unwrap_or(path).to_path_buf()
            } else {
                path.to_path_buf()
            },
        );
    } else {
        for name in ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(root) = std::env::var_os(name) {
                roots.push(PathBuf::from(root).join("CapCut"));
            }
        }
        #[cfg(target_os = "windows")]
        roots.extend(native::registry_roots());
    }
    let mut candidates = Vec::new();
    for root in roots {
        if root.join("sscronet.dll").is_file() {
            candidates.push(root.join("sscronet.dll"));
        }
        for directory in [root.clone(), root.join("Apps")] {
            if let Ok(entries) = std::fs::read_dir(directory) {
                for entry in entries.flatten() {
                    let dll = entry.path().join("sscronet.dll");
                    if dll.is_file() {
                        candidates.push(dll);
                    }
                }
            }
        }
    }
    fn version(path: &Path) -> Vec<u64> {
        path.parent()
            .and_then(Path::file_name)
            .map(|s| {
                s.to_string_lossy()
                    .split(|c: char| !c.is_ascii_digit())
                    .filter_map(|n| n.parse().ok())
                    .collect()
            })
            .unwrap_or_default()
    }
    candidates.sort_by_key(|p| version(p));
    candidates.pop().ok_or_else(||"CapCut PC library sscronet.dll was not found. Install CapCut or choose its installation folder.".into())
}
pub(crate) struct Native {
    #[cfg(target_os = "windows")]
    engine: native::Engine,
}
impl Native {
    pub fn new(settings: &Settings, device: &BTreeMap<String, String>) -> Result<Self, String> {
        let path = find_library(settings.pc_path.as_deref())?;
        #[cfg(target_os = "windows")]
        {
            Ok(Self {
                engine: native::Engine::new(&path, device)?,
            })
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (path, device);
            Err("CapCut PC requires Windows".into())
        }
    }
}
impl Transport for Native {
    fn send(&self, request: HttpRequest, cancel: Arc<AtomicBool>) -> Result<HttpResponse, String> {
        let url = url::Url::parse(&request.url).map_err(|_| "Invalid CapCut URL")?;
        if !matches!(
            url.host_str(),
            Some("editor-api-sg.capcutapi.com" | "lv-pc-api-sinfonlinec.ulikecam.com")
        ) {
            return Web.send(request, cancel);
        }
        #[cfg(target_os = "windows")]
        {
            self.engine.send(request, cancel)
        }
        #[cfg(not(target_os = "windows"))]
        {
            Err("CapCut PC requires Windows".into())
        }
    }
}
#[cfg(target_os = "windows")]
#[path = "pc_native.rs"]
mod native;
