# Windows release 1.0.0

Repository and source: https://github.com/bohandsome88-art/CutSub

This fork includes subtitle style selection in the inspector, compact style
previews, Effects/Filter rectangular masks, aligned outlines and selection of
masked layers in the preview. Application home, issue reporting, release notes
and updates use this repository. Model and audio downloads retain their
existing upstream sources. Ordinary vertical, horizontal and Shift+wheel scrolling
keeps the preview picture fixed, including after zooming. Ctrl/Command+wheel
zoom, drag panning and Fit remain available.

Release files:

- `CutSub-1.0.0-windows-x86_64-portable.zip`: extract the whole folder and run
  `cutsub.exe`; the initially empty `portable/` folder keeps settings and models
  beside the application.
- `CutSub-1.0.0-windows-x86_64-setup.exe`: current-user installation with Start
  menu shortcuts and an uninstaller. The setup does not include portable data.
- `CutSub-1.0.0-source.zip`: complete application source, build scripts,
  vendored patches, embedded resources and licence notices.
- `manifest.json` and `SHA256SUMS.txt`: download metadata and SHA-256 checksums.

Build uses the existing `src/Cargo.toml` app profile, with FFmpeg development
files available through `FFMPEG_DIR`, Ninja/CMake and the Visual Studio C++
toolchain. Run native tests sequentially before building:

```powershell
cargo test -p cutsub-host --lib --locked --offline -- --test-threads=1
cargo test -p cutsub --lib --locked --offline -- --test-threads=1
cargo build --profile app -p cutsub --bin cutsub --locked --offline
```

The `--offline` commands require dependencies to have been downloaded first.
Stage `cutsub.exe`, its runtime DLLs, licences, CapCut catalogue and browser
extension according to `.github/workflows/build-app.yml`. The FFmpeg runtime
for this release is Gyan's shared GPL-3.0 build documented in
`ffmpeg-build.txt`, not the upstream workflow's LGPL build. Compile the existing
`assets/windows/cutsub.iss` with `Version=1.0.0`, `Arch=x64compatible`,
`Suffix=x86_64` and a clean `Stage` folder. For the portable ZIP, add an empty
`portable/` folder to the same payload. Never include an existing user's
settings, recents, projects, model cache or logs.

Windows program and setup are unsigned. See `CODE_SIGNING.md` and
`THIRD_PARTY_NOTICES.md`. The existing GPU shader 4K timing benchmark can exceed
its budget on the tested RTX 3060; it was reproduced on the original source
before the mask changes. Runtime tests cover this release's requested fixes;
this known performance limitation remains.
