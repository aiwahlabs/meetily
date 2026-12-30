# Aiwah Minutes: fork notes

This repository is Aiwah Labs' fork of
[Zackriya-Solutions/meetily](https://github.com/Zackriya-Solutions/meetily) (MIT).
It ships **Aiwah Minutes**, a desktop meeting recorder. Every meeting it records
is synced to **HQ Workshop → Meetings**.

- HQ project: "Aiwah Minutes Desktop (Meetily fork)" (`cmwndwtnt00j09t01kncm9dz8`)
- Targets: Windows x64 (`.exe`, NSIS) and Apple Silicon macOS (`.dmg`)

## Branches and upstream sync

| Branch | Purpose |
|---|---|
| `main` | The Aiwah product branch. It is always buildable. |
| `aiwah/<topic>` | Feature work. Merge into `main` through a PR on this fork. |
| `upstream/main` | Zackriya's branch. Read only. |

To pull in upstream changes, about once a month or when a fix we need lands:

```bash
git fetch upstream
git checkout -b aiwah/upstream-sync-YYYY-MM main
git merge upstream/main        # resolve conflicts, keeping Aiwah behaviour
# run the Aiwah build workflow, then open a PR into main
```

Rules that keep merges cheap:

1. **Isolate Aiwah code in modules.** Put Rust in `frontend/src-tauri/src/hq/` and the
   React UI in `frontend/src/components/hq/`. In upstream files, add only small
   hook calls (`// AIWAH:` comment), not rewrites.
2. **Keep upstream workflow files.** Our CI is `.github/workflows/aiwah-build.yml`.
3. **Don't rename storage keys, DB names or legacy-import strings.** Branding covers
   only user-visible text, icons and `tauri.conf.json`.
4. **Never open PRs or issues upstream** from Aiwah work unless someone decides to.

## Building

Run **Actions → "Aiwah Minutes - Build (Windows + Apple Silicon)" → Run workflow**.
The run uploads the installers as workflow artifacts.

Unless a build is being published as an update (below), it passes
`src-tauri/tauri.aiwah-noupdater.conf.json` to turn off updater artifacts.

### Updates

A macOS build of `main` is published to `https://minutes-updates.aiwahconnect.com` (Windows apps do
not update themselves yet), and installed Mac apps
show it in the sidebar, the tray menu and one pop-up. The app restarts into it only when nothing
is being recorded or transcribed. The server needs the token compiled into the app, because the
build carries API keys. Never publish updates as GitHub releases.

Publishing is on when the repository variable `AIWAH_UPDATES` is `true`. It needs:

| Secret | Value |
| --- | --- |
| `TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Signs updates. Its public key is `plugins.updater.pubkey` in `tauri.conf.json`. Losing it means every machine reinstalls by hand. |
| `AIWAH_UPDATE_TOKEN` | Read access to the server, compiled into the app |
| `AIWAH_UPDATE_SSH_KEY`, `AIWAH_UPDATE_KNOWN_HOSTS`, `AIWAH_UPDATE_SSH_DEST` | Upload access, limited on the server to the updates folder |

### Sarvam keys

The app carries its Sarvam keys. Locally the build reads the git-ignored
`frontend/src-tauri/keys/sarvam.txt` (one key per line); CI reads the repository secret
`AIWAH_SARVAM_KEYS` (comma separated). The build log shows only their number.

This repository is public, and anyone signed in to GitHub can download its workflow
artifacts. With the secret `AIWAH_ARTIFACT_KEY` set, the run uploads only
gpg-encrypted installers (`*-encrypted` artifact). Decrypt with
`gpg --pinentry-mode loopback -o <installer> -d <installer>.gpg` and that passphrase.
Never attach a build with keys to a public GitHub release.

### macOS signing and notarisation

Without it, macOS shows "Apple could not verify ... is free of malware". To turn it
on, you need a paid Apple Developer Program membership. Add these repository secrets:

| Secret | Value |
| --- | --- |
| `APPLE_CERTIFICATE` | Base64 of the "Developer ID Application" certificate exported as `.p12` |
| `APPLE_CERTIFICATE_PASSWORD` | The `.p12` export password |
| `KEYCHAIN_PASSWORD` | Any new random string (temporary CI keychain) |
| `APPLE_ID` | Apple ID email of a team member |
| `APPLE_PASSWORD` | An app-specific password for that Apple ID |
| `APPLE_TEAM_ID` | The 10-character team ID |

Then set the repository **variable** `AIWAH_SIGN_MACOS` to `true` and run the build.
It fails if the app or `.dmg` would be rejected by Gatekeeper.

### Installing unsigned builds

- **macOS:** open the app once and press **Done**, then **System Settings → Privacy &
  Security → Open Anyway**. Or, after copying it to Applications, run
  `xattr -dr com.apple.quarantine "/Applications/Aiwah Minutes.app"`.
- **Windows:** SmartScreen → More info → Run anyway.

## HQ integration (overview)

- **English meetings:** transcribed locally. After the meeting is saved, the app posts
  the transcript to `POST {HQ}/v1/meetings/ingest`.
- **Indic meetings** (Malayalam, Tamil, Hindi and others): with the Indian languages pack,
  IndicConformer transcribes them on the device, then the summary model translates the
  transcript into English (Settings → "Transcribe into English"; the original is saved as
  `transcript-original-<code>.json` in the meeting folder). Without the pack, the recording
  is uploaded to HQ, which transcribes it with Sarvam (company key, server-side).
- **Credentials:** each user pastes their own HQ API key in Settings → HQ.
  The key never leaves the device except in requests to HQ.
