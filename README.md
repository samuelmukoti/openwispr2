# openwispr

> Local-first voice dictation for Windows, Android and the web.

OpenWispr is an open-source voice dictation app in the style of Wispr Flow and superwhisper. On Windows you hold
a hotkey and speak. On Android you tap the mic key of the OpenWispr keyboard. The audio is transcribed, cleaned up
(filler words removed, punctuation and capitalization fixed, your custom vocabulary applied) and the text is
inserted into the app you are using.

- **Windows desktop** (Tauri v2 + Rust): global push-to-talk hotkey (hold or toggle), a tray icon, a recording pill
  that never takes focus, and paste-and-restore insertion into the focused window.
- **Android keyboard** (Kotlin `InputMethodService`): a mic-centric IME that commits text into any text field, plus
  a companion app for onboarding, settings, dictionary, API keys and history.
- **Web app** (optional, React + a small Node proxy): dictate into an in-page editor, then copy the text.

Transcription runs **locally** by default with whisper.cpp on desktop and Android. OpenAI cloud transcription and
LLM cleanup (Anthropic or OpenAI) are optional and use your own API keys.

## How it works

```
 hotkey / mic key
        │
        ▼
 ┌──────────────┐  cpal (WASAPI) on desktop, AudioRecord on Android, MediaRecorder on the web
 │   capture    │
 └──────┬───────┘
        ▼
 ┌──────────────┐  downmix + resample to 16 kHz mono f32, trim silence,
 │  16 kHz PCM  │  drop clips with < 300 ms of speech ("Didn't catch that")
 └──────┬───────┘
        ▼
 ┌──────────────┐  local whisper.cpp (default on desktop/Android) or OpenAI
 │     STT      │  /v1/audio/transcriptions (cloud falls back to local if a model is installed)
 └──────┬───────┘
        ▼
 ┌──────────────┐  strip [BLANK_AUDIO]-style artifacts, normalize whitespace,
 │ post-process │  remove fillers (rules/llm modes), apply dictionary replacements
 └──────┬───────┘
        ▼
 ┌──────────────┐  llm mode only: Anthropic or OpenAI with a hard timeout (default 4 s)
 │   cleanup    │  and an output guard; any failure falls back to the rules text
 └──────┬───────┘
        ▼
 ┌──────────────┐  desktop: paste + restore clipboard (or type);
 │    insert    │  Android: commitText; web: insert at the editor caret
 └──────────────┘
```

The platform-neutral logic lives in the Rust crate `crates/openwispr-core`, with a TypeScript port
(`packages/core-ts`, used by the web app and server) and a Kotlin port (`apps/android/core`). All three run the same
conformance vectors from `shared/test-vectors/postprocess.json`. See [docs/architecture.md](docs/architecture.md)
for the trait boundaries, platform adapters and threading model.

## Repository layout

| Path | What it is |
|---|---|
| `crates/openwispr-core` | Rust core: traits, pipeline, hotkey state machine, DSP, post-processing, providers, settings, history, models |
| `apps/desktop` | Tauri v2 Windows app (`src-tauri/` Rust adapters, `src/` React settings UI and overlay pill) |
| `apps/android` | Gradle project: `:core` (pure Kotlin), `:whisper` (whisper.cpp via JNI), `:app` (IME + companion Activity) |
| `packages/core-ts` | TypeScript port of post-processing, dictionary, cleanup guard and provider clients |
| `apps/server` | Hono proxy that holds the cloud API keys for the web app |
| `apps/web` | React SPA with an in-page editor |
| `shared/` | Cleanup prompt, filler words, model manifest and conformance vectors used by every implementation |
| `third_party/whisper.cpp` | Git submodule, used by the Android native build only |

## Prerequisites

Every platform needs **Node 22+ with npm** (the repo uses npm workspaces; there is no pnpm or yarn setup) and the
Rust toolchain pinned in `rust-toolchain.toml` (`rustup` installs it on first use).

**Windows desktop**

- Rust with the MSVC target (`x86_64-pc-windows-msvc`, the default on Windows)
- Microsoft C++ Build Tools, with the "Desktop development with C++" workload
- WebView2 runtime (preinstalled on Windows 10 1803+ and Windows 11)
- CMake (whisper.cpp is built from source by `whisper-rs`)
- LLVM/libclang for the `whisper-rs` bindgen step. Set `LIBCLANG_PATH` to LLVM's `bin` directory if it isn't found.

**Android**

- JDK 17 or newer
- Android SDK with platform `android-36`
- Android NDK `29.0.14206865` and CMake `3.22.1` (from the SDK manager)
- The whisper.cpp submodule: `git submodule update --init --recursive`
- `ANDROID_HOME` pointing at the SDK (the `npm run gradle` script defaults it to `/opt/android-sdk`)

**Web (optional)**

- Node 22+ with npm
- An OpenAI API key for the proxy (transcription is cloud-only on the web), and optionally an Anthropic key for
  cleanup

On a Linux dev box, core tests need none of the desktop system libraries. Compiling the desktop crate on Linux needs
`libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libasound2-dev libxdo-dev libssl-dev cmake clang`.
Linux is a dev-check target only; release builds are Windows-only.

## Quickstart

```bash
# One-time setup
rustup show                                 # installs the toolchain from rust-toolchain.toml
git submodule update --init --recursive     # third_party/whisper.cpp (Android)
npm install                                 # npm workspaces

# Tests that run on Linux
cargo test -p openwispr-core
npm test
npm run test:e2e -w @openwispr/web          # Playwright (Chromium)
npm run gradle -- :core:test                # wraps apps/android/gradlew

# Optional web stack
cp apps/server/.env.example apps/server/.env     # set OPENWISPR_ACCESS_TOKEN and OPENAI_API_KEY
npm run dev -w @openwispr/server                 # http://localhost:8787 (GET /api/health)
npm run dev -w @openwispr/web                    # http://localhost:5173, proxies /api to 8787

# Windows only
npm run tauri -w @openwispr/desktop -- dev       # Vite on http://localhost:1420 inside Tauri
npm run tauri -w @openwispr/desktop -- build     # unsigned NSIS installer

# Android (SDK + NDK + CMake)
npm run gradle -- :app:assembleDebug :app:installDebug
```

### First run

- **Windows:** the app starts in the tray. Open Settings from the tray icon, download a model (`base.en` is
  suggested on first run), then hold `Ctrl+Shift+Space` in any text field, speak, and release.
- **Android:** open the OpenWispr app and follow the checklist: enable the keyboard, select it, grant the
  microphone, and download a model (`base.en-q5_1` by default). Then focus any text field and tap the mic key.
- **Web:** enter the server's access token when prompted (it is kept in `sessionStorage`), then hold the record
  button or `Ctrl+Space`.

## Privacy

- **Audio is never persisted.** Recordings stay in memory and are discarded once transcribed. Nothing is written to
  disk, and with the default local engine audio never leaves the device.
- **Cloud is opt-in.** Audio goes to OpenAI only when you choose the cloud engine, and text goes to Anthropic or
  OpenAI only when you choose LLM cleanup. Both use your own key.
- **Keys live in the OS keystore.** Desktop uses Windows Credential Manager. Android uses an Android Keystore
  AES-GCM key. The web app never sees provider keys: they live in the proxy's environment. Keys are never written to
  settings files or logs, and the UI only shows whether a key is set.
- **History is local and optional.** Transcripts are kept on the device (desktop app data dir, Android app-private
  storage, browser `localStorage`). History is capped, can be cleared, and can be turned off. On Android, incognito
  fields never write history.
- **No telemetry.** There are no accounts and no analytics, and logs never contain transcript text or keys.

## Known limitations

- **Elevated and secure windows:** Windows blocks synthetic input into windows running at a higher integrity level
  (UIPI), such as an admin terminal. The transcript is then **copied only**, and the pill shows "Copied — press
  Ctrl+V".
- **Clipboard restore is text and images only:** after pasting, the previous clipboard is restored only if it held
  text or an image. Files and rich formats (HTML, RTF, Office data) are not restored; the transcript stays on the
  clipboard instead. An empty clipboard is also left holding the transcript. Choose the "type" insertion method if
  you don't want the clipboard touched at all.
- **Win+V clipboard history records transcripts:** paste insertion goes through the clipboard, so with Windows
  clipboard history enabled each transcript appears in Win+V. The "type" insertion method avoids this.
- **The web app can't type into other apps.** It inserts into its own editor; use Copy to move the text elsewhere.
- **`Ctrl+Shift+Space` conflicts with Microsoft Word**, where it inserts a non-breaking space. Rebind the hotkey in
  Settings if you use Word.
- In hold mode, Esc doesn't cancel a recording (you are holding Ctrl+Shift, so Esc becomes Ctrl+Shift+Esc, which
  opens Task Manager). Release within 250 ms to cancel, or use toggle mode, where Esc cancels.
- There are no live partial transcripts: text is transcribed once the recording ends.
- macOS, Linux desktop and iOS builds are out of scope. Installers and APKs are unsigned.

## License

MIT (see `Cargo.toml`; to be confirmed, see `AGENTS.md` → Open questions).
