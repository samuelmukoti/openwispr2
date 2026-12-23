# openwispr

> Local-first voice dictation for Windows (Tauri v2), Android (Kotlin IME) and the web (React + Node proxy).

This file is the agent's first-touch context for the project. Keep it short, current, and honest.
Product overview: `README.md`. Design: `docs/architecture.md`.

## Toolchain

Three build systems in one repo:

- **npm workspaces** (Node 22+): `apps/desktop`, `apps/web`, `apps/server`, `packages/*`. TypeScript strict
  (`tsconfig.base.json`), Vite, Vitest, Playwright. Cross-workspace deps use `"*"` (npm has no `workspace:`
  protocol). `package-lock.json` is committed; there is no pnpm setup.
- **Cargo workspace** (`Cargo.toml`): `crates/openwispr-core` and `apps/desktop/src-tauri` (`openwispr-desktop`).
  Toolchain pinned in `rust-toolchain.toml`. Shared versions in `[workspace.dependencies]`; tauri, its plugins,
  cpal, whisper-rs, enigo and keyring are pinned exactly.
- **Gradle** (`apps/android`, wrapper committed): Kotlin, AGP, versions in `gradle/libs.versions.toml`. Native
  whisper.cpp comes from the `third_party/whisper.cpp` submodule through NDK + CMake.

Agent sessions invoke Gradle **only** via `npm run gradle -- <tasks>` (run from the repo root). pnpm, gradle,
gradlew and pkg-config are not on the command allowlist, so the root `package.json` scripts wrap them.

## Conventions

- Run tests before claiming any change is complete.
- Prefer the smallest change that makes the test pass.
- Match the existing code style; don't introduce unrelated formatting churn.
- When in doubt, ask the user a single clarifying question rather than guessing.
- Post-processing behavior is defined by `shared/test-vectors/postprocess.json`. Change Rust, Kotlin and TS together,
  and add a vector for any behavior change.
- After editing anything in `shared/`, run `node scripts/sync-shared.mjs` and commit
  `packages/core-ts/src/generated/shared.ts` (CI runs `--check`).
- `openwispr-core` must stay free of platform deps (no tauri, cpal, enigo, whisper-rs or `windows`). Logic goes in
  core behind ports; the desktop crate holds thin adapters.
- Never log transcripts or keys at info level or above. Never put keys in source, settings, fixtures or bundles.

## Commands

Run everything from the repo root.

| Service | Test | Dev | Build |
|---|---|---|---|
| openwispr-core | `cargo test -p openwispr-core` (also `npm run test:rust`) | — | `cargo clippy -p openwispr-core --all-targets -- -D warnings`, `cargo fmt --all -- --check` |
| core-ts | `npm run test -w @openwispr/core-ts` (pretest regenerates `shared.ts`) | — | `npm run typecheck -w @openwispr/core-ts` |
| server | `npm run test -w @openwispr/server` | `cp apps/server/.env.example apps/server/.env`, then `npm run dev -w @openwispr/server` (:8787) | `npm run start -w @openwispr/server` |
| web | `npm run test -w @openwispr/web`; E2E `npm run test:e2e -w @openwispr/web` | `npm run dev -w @openwispr/web` (:5173, proxies `/api` to :8787) | `npm run build -w @openwispr/web` |
| desktop UI | `npm run test -w @openwispr/desktop` | `npm run dev -w @openwispr/desktop` (Vite only, :1420) | `npm run build -w @openwispr/desktop` |
| desktop (Windows) | `cargo test -p openwispr-desktop` (after the UI build) | `npm run tauri -w @openwispr/desktop -- dev` | `npm run tauri -w @openwispr/desktop -- build` (NSIS) |
| android | `npm run gradle -- :core:test :app:testDebugUnitTest` | `npm run gradle -- :app:installDebug` (device) | `npm run gradle -- :app:assembleDebug` |

All JS workspaces at once: `npm test`, `npm run typecheck`. Shared-data drift: `node scripts/sync-shared.mjs --check`.
CI (`.github/workflows/ci.yml`) runs the same commands in the jobs rust-core, ts, web-e2e, desktop-windows and android.

**Agent-environment notes (this Linux box):**

- `/usr/local/cargo` is read-only: prefix cargo with `CARGO_HOME=$PWD/.cargo-home` (or `$PWD/target/cargo-home`).
- Gradle runs with `JAVA_HOME=/opt/java-25` (no JDK 17 installed; the build targets JVM 17 via `--release`).
- Playwright: `PLAYWRIGHT_BROWSERS_PATH=$HOME/.cache/ms-playwright` (the default `/ms-playwright` is root-owned and
  holds older Chromium builds). Install once with `npm exec -w @openwispr/web -- playwright install chromium`.
- The container exports `PORT=4477`, and `--env-file` doesn't override it: pass `PORT=8787` explicitly for the server.
  The platform's own workspace app can already own 8787 here; then run the server on 8788 and start the web dev server
  with `OPENWISPR_API_TARGET=http://localhost:8788` (the spec dir's `init.sh` does this automatically).
- The desktop crate can't link here (no GTK/WebKit), but it type-checks: put a stub `pkg-config` that exits 0 (and
  prints `99.0` for `--modversion`) first on `PATH`, set `WHISPER_DONT_GENERATE_BINDINGS=1 DOCS_RS=1`, then run
  `cargo clippy -p openwispr-desktop --all-targets -- -D warnings`. Running its tests needs Windows CI.
- The Bash hook rejects some tokens (e.g. `last`, `dist`, `decode`, annotations like `@Serializable` in heredocs,
  `sha256sum`, `javap`). Use the Read/Write/Grep tools or Python instead.

## Project structure

```
Cargo.toml, package.json        workspace roots (Cargo + npm); rust-toolchain.toml, tsconfig.base.json
shared/                         cleanup-prompt.md, filler-words.json, models.json, test-vectors/postprocess.json
scripts/sync-shared.mjs         shared/ -> packages/core-ts/src/generated/shared.ts (committed; --check in CI)
crates/openwispr-core/          Rust core (no platform deps)
  src/traits.rs                 Recorder, Transcriber, Cleaner, Inserter, HistorySink, AudioClip, InsertOutcome
  src/pipeline.rs               orchestrator + PipelineEvent
  src/hotkey_machine.rs         pure hold/toggle state machine
  src/audio_dsp.rs, wav.rs      downmix/resample/trim, WAV encoder
  src/postprocess.rs, dictionary.rs, cleanup_guard.rs
  src/insert.rs                 ClipboardPort, KeyboardPort, PasteInserter (paste-and-restore)
  src/settings.rs, history.rs, models.rs, error.rs
  src/providers/                OpenAI STT, Anthropic/OpenAI cleanup, ProviderFactory
  tests/                        pipeline (fakes), providers_http (wiremock), conformance (vectors)
apps/desktop/                   @openwispr/desktop
  src/                          React UI: App.tsx (settings tabs), overlay.tsx (pill), api.ts, components/
  src-tauri/src/                lib.rs (builder), state.rs, commands.rs, hotkey.rs, audio.rs (cpal),
                                stt_local.rs (whisper-rs), insert.rs (clipboard/enigo), secrets.rs (keyring),
                                tray.rs, overlay.rs
apps/android/                   Gradle project
  core/                         :core pure Kotlin ports (PostProcessor, Dictionary, CleanupGuard, AudioDsp,
                                WavEncoder, Settings, Providers, Pipeline); reads shared/ as resources
  whisper/                      :whisper JNI bridge (CMakeLists.txt, jni.c, WhisperContext.kt)
  app/                          :app ime/ (DictationImeService, ImeController), audio/AudioRecorder,
                                data/ (SettingsRepository, SecretStore, ModelManager, HistoryStore),
                                MainActivity + ui/ (Compose onboarding/settings)
packages/core-ts/               @openwispr/core-ts: postprocess, dictionary, cleanupGuard, providers/
apps/server/                    @openwispr/server: Hono proxy (app.ts, config, auth, rateLimit, routes/)
apps/web/                       @openwispr/web: SPA (App, recorder, api, dictation, storage, components/), e2e/
third_party/whisper.cpp         submodule (Android native build only)
docs/architecture.md            pipeline, trait boundaries, adapter matrix, threading, privacy
docs/manual-verification.md     Windows/Android device E2E checklist with per-row results
.github/workflows/ci.yml        CI
```

## Open questions

Decisions made without explicit requirements. Ask the user before changing them; record the answer here.

- **STT strategy:** hybrid behind one `Transcriber`. Local whisper.cpp is the default on desktop and Android;
  OpenAI `gpt-4o-mini-transcribe` is optional with the user's own key. Web is cloud-only through the proxy.
- **LLM cleanup:** optional; default mode `rules` (offline). `llm` uses Anthropic `claude-haiku-5-5` (default) or
  OpenAI, with a 4000 ms timeout and fallback to the rules text.
- **OpenAI cleanup model:** `gpt-6-luna` (`DEFAULT_OPENAI_MODEL` in `settings.rs`, mirrored in Kotlin and the
  server). Chosen 2026-12-23 from the OpenAI models page as the most efficient current text model. Confirm or pick
  another.
- **Secrets:** BYO keys in the OS keystore (Windows Credential Manager, Android Keystore AES-GCM); server-side env
  only for web.
- **Backend:** only for web (`apps/server`). Desktop and Android are fully client-side; no accounts or sync.
- **Default hotkey:** `Ctrl+Shift+Space`, hold mode, rebindable. Conflicts with Word's non-breaking space (noted in
  the Settings hint).
- **Default local model:** `base.en` on desktop, `base.en-q5_1` on Android. Multilingual models plus a language
  setting are offered.
- **Platform order:** core → Windows → Android → web.
- **Android minSdk 26**, compile/targetSdk 36. Some libraries are held back (OkHttp 5.4.0, Compose BOM 2026.06.01,
  core-ktx 1.18.0) because newer releases need compileSdk 37, which isn't installed here.
- **Latency targets (non-gating):** desktop ≤ 1.5 s, Android ≤ 3 s after release for a 10 s utterance. Not
  measured yet.
- **Android 14+ IME mic spike (subtask 8-4): PENDING MANUAL VERIFICATION.** No device or emulator was available.
  Question: can the IME capture mic audio on API 34+ while its input view is visible, without a foreground service?
  The step-by-step procedure is in `.devstation/specs/task-dba37510/build-progress.txt` (subtask-8-4). If it fails,
  adding a foreground service is a product decision for the user; it has not been added.
- **CI-only verifications:** the desktop crate has never been linked or tested on this box (no GTK/WebKit/ALSA dev
  packages); only `cargo clippy` with a stub pkg-config ran. `cargo test -p openwispr-desktop` and the NSIS build run
  only in the `desktop-windows` job. The workflow itself has not run on GitHub yet (0 runs; the branch isn't
  pushed). All 8 Windows and 3 Android device E2E rows are PENDING MANUAL VERIFICATION; steps and results go in
  `docs/manual-verification.md`.
- **Android ICU regex:** the Kotlin port retries without inline `(?U)` if Android's regex engine rejects it. Proven
  on the JVM only; confirm on a device.
- **Rust toolchain pin:** 1.99.0 (the version installed here) instead of the latest stable; bump when the box allows.
- **License:** `MIT` in `Cargo.toml` is an assumption.
- **Smaller calls:** the `anthropic-version` override lives in `providers::Endpoints`, not in Settings. The server
  also accepts `CLEANUP_PROVIDER=none`. Android history records outcome `{"kind":"committed"}`.
