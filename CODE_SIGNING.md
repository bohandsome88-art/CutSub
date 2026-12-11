# Code signing policy

**This fork's Windows program and setup EXE are unsigned.** They do not
carry a publisher code signature. Windows may show a SmartScreen warning
(**More info** › **Run anyway**) or block them under Smart App Control.
Checksums verify file contents; they do not provide a publisher signature.

## What will be signed

Everything in the Windows download: the program (`cutsub.exe`), its installers
(the setup `.exe` and the `.msi`), and the libraries shipped beside it. Smart
App Control checks every library a program loads, so a signed program with
unsigned libraries is still refused.

## How this fork release is made

- The Windows **v0.2.13** fork release is built locally from the source
  published at [bohandsome88-art/CutSub, tag v0.2.13](https://github.com/bohandsome88-art/CutSub/tree/v0.2.13).
  The release includes the complete source ZIP, portable ZIP and setup EXE.
- `SHA256SUMS.txt` records the published files' SHA-256 digests.
  `manifest.json` records the download URLs, sizes and digests used by
  the updater. These files verify downloaded bytes, not the publisher's
  identity.
- The release notes record the validation performed and any limitations.
  The upstream GitHub Actions workflows remain in the source for reference;
  they did not produce this local fork release.

## What CutSub sends over the network

CutSub reaches the network only when you ask it to:

- **Settings › Version** asks GitHub for the list of releases when you open
  it or press **Check for updates**, and installing one downloads it from
  GitHub.
- **Downloading a model** (transcription, speech, cutout) fetches it from the
  source picked under **Downloads** in Settings › General, and tries the other
  sources listed there if that one fails.
- **The Remote API** is off by default. Turned on, it listens on this computer
  (`127.0.0.1`) unless you give it another address, and answers only callers
  that hold its token.

Nothing is sent about you, your projects or your media, and there is no
telemetry.
