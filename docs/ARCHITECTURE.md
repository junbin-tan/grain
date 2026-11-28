# Architecture

Reference map of Grain for humans and AI agents. Read this before changing anything across module boundaries. When code and this doc disagree, the code wins; fix the doc in the same change.

Grain is a private, on-device meeting notepad for macOS (Apple Silicon, macOS 14+). It records mic + system audio, transcribes locally, writes cited meeting notes with a local LLM (automatically when a recording ends), and answers questions over past meetings. It notices calls (a meeting app using the microphone, or an opt-in calendar event) and offers to start notes. Optional system-wide dictation uses the same speech model to paste text into the focused app. Grain's only outbound requests are model downloads the user starts.

## 1. System overview

```mermaid
flowchart LR
  subgraph App["Grain.app (Tauri 2)"]
    UI["React 19 + TypeScript UI<br/>(WKWebView, CSP: IPC only)"]
    Core["Rust core (grain_lib)<br/>Arc&lt;Core&gt; in Tauri state"]
    UI -- "invoke (src/lib/api.ts)" --> Core
    Core -- "events (emit)" --> UI
    Core -- "dictation / dictation-level" --> Pill["dictation overlay<br/>event listeners only"]
    Core -- "meeting-detected" --> Prompt["meeting prompt window<br/>Start notes / dismiss"]
  end
  Core -. "CoreAudio poll 3 s:<br/>apps using the mic" .-> Mic
  Tray["Menu bar tray<br/>Open, Stop, Copy last dictation, Quit"] --- Core
  Shortcut["macOS shortcut (handy-keys)"] -- "press / release / Esc" --> Core
  Core -- "local pasteboard + ⌘V" --> Target["Focused macOS app"]
  Core -- "spawn; stdin: pause/resume/stop/mic uid<br/>stdout: JSON events" --> Cap["grain-capture<br/>(Swift sidecar)"]
  Cap -- "AVCaptureSession" --> Mic[(Microphone)]
  Cap -- "ScreenCaptureKit" --> Sys[(System audio)]
  Cap -. "EventKit, opt-in:<br/>events on now" .-> Cal[(macOS Calendar)]
  Cap -- "mic.pcm / system.pcm<br/>16 kHz s16le, fsync 1 s" --> Disk[(App data folder)]
  Core -- "reads PCM" --> Disk
  Core -- "in-process engine thread" --> ASR["transcribe.cpp<br/>(ggml + Metal)"]
  Core -- "HTTP 127.0.0.1, random port,<br/>API key file 0600" --> LLM["llama-server sidecar(s)<br/>role llm + role embed<br/>(llama.cpp + Metal, --offline)"]
  Core --> DB[("SQLite grain.db<br/>WAL, FTS5 trigram, f32 vectors")]
  Core -. "user-initiated only" .-> HF["huggingface.co<br/>(model downloads)"]
  Core -. "read-only scan" .-> Other[("Other apps' models<br/>HF cache, Ollama, LM Studio…")]
```

Three OS processes at most during a meeting: the app (UI + Rust core + ASR thread), `grain-capture`, and up to two `llama-server` instances (notes/chat LLM and embeddings). Capture is isolated so app crashes or heavy inference never lose audio.

## 2. Repository map

| Path | What lives there |
|---|---|
| `src/main.tsx`, `src/App.tsx` | Window-label dispatch before mount. Main runs `Shell` (route switch, global shortcuts ⌘N ⌘K ⌘, ⌘[ ⌘J, theme attribute, onboarding gate) |
| `src/components/DictationOverlay.tsx` | Event-only RecordingPill in a transparent 360 × 56 window. It follows the theme carried by the state event |
| `src/components/MeetingPrompt.tsx` | "Meeting detected" card with Start notes / dismiss: in the transparent 380 × 88 `prompt` window and, inside Grain, above the toasts |
| `src/lib/api.ts` | **The only IPC surface.** Typed wrappers for every Tauri command + `on(event, cb)` listener helper + shared TS types (`Meeting`, `Segment`, `Note`, `ActionItem`, `CatalogModel`, …) |
| `src/lib/store.tsx` | `AppProvider` / `useApp()`: routing (`Route`), settings, meetings list, recording state, downloads, toasts, LLM status; subscribes to global events |
| `src/lib/format.ts`, `dialogs.ts` | Formatting (`fmtTs`, `fmtBytes`, `fmtDuration`), native save/confirm dialogs |
| `src/pages/` | `Home`, `MeetingPage` (notes / enhanced / transcript tabs + recording dock), `ChatPage`, `ActionsPage`, `ModelsPage`, `SettingsPage`, `Onboarding` |
| `src/components/` | `ui.tsx` (design-system primitives), `Editor` (TipTap + markdown), `EnhancedView`, `Transcript`, `AskPanel`, `SearchPalette`, `Sidebar`, `ExportDialog`, `Toasts` |
| `src/e2e/runner.ts` | In-app GUI end-to-end runner, active only when `GRAIN_E2E=1` |
| `src/styles.css`, `src/components.css`, `design/` | Design system (tokens, component CSS, assets). See `docs/DESIGN_SYSTEM.md` and root `CLAUDE.md` |
| `src-tauri/src/lib.rs` | `Core`, `Paths`, every `#[tauri::command]`, tray, window-close behaviour, startup tasks |
| `src-tauri/src/capture.rs` | Spawns/talks to `grain-capture`, live session, finalise, crash recovery, audio test, retention |
| `src-tauri/src/dictation.rs` | Dictation gestures and lifecycle, mic-only capture, local ASR, cleanup, insertion and last result |
| `src-tauri/src/dictation/macos.rs` | Shortcut registration, Accessibility, frontmost app and secure-input checks, pasteboard transaction, nonactivating overlay (`with_window`) |
| `src-tauri/src/detect.rs` | Meeting detection: meeting-app matcher, calendar event choice, debounce, the 3 s loop, Start notes / dismiss |
| `src-tauri/src/detect/macos.rs` | CoreAudio reads (process objects with input; default input running somewhere before macOS 14.2), floating prompt window |
| `src-tauri/src/audio.rs` | PCM I/O, silence gating, pause-based chunk cuts, pre-ASR echo suppression, post-ASR echo de-dup, WAV |
| `src-tauri/src/asr.rs` | ASR engine thread, live loop, post-meeting (re)transcription, language-hint policy, sentence splitting |
| `src-tauri/src/llm.rs` | `LlmManager`: llama-server lifecycle per role, chat (JSON-schema), streaming, tokenize, embeddings, idle stop |
| `src-tauri/src/notes.rs` | Enhanced notes: prompts, single-pass / map-reduce, deterministic verification, Markdown render, automatic run after a meeting, run guard (`Runs`) |
| `src-tauri/src/chat.rs` | Ask Grain RAG: keyword + semantic retrieval, RRF, date filters, sources, semantic indexing |
| `src-tauri/src/db.rs` | SQLite schema, migrations, all queries, FTS maintenance, vector storage, search |
| `src-tauri/src/models.rs`, `catalog/*.json` | Bundled model catalogue, recommendations, verified resumable downloads, import, reconcile |
| `src-tauri/src/local.rs` | Read-only scan for models other apps already downloaded; GGUF header classification |
| `src-tauri/src/export.rs` | Markdown / text / JSON / WAV export and preview |
| `src-tauri/src/hardware.rs` | RAM / chip / disk detection for recommendations |
| `src-tauri/examples/` | Dev CLIs: `e2e.rs` (headless pipeline), `scan.rs`, `words.rs` |
| `native/macos/grain-capture/main.swift` | Capture helper: subcommands `record`, `devices`, `permissions`, `request-mic`, `request-screen`, `request-calendar`, `calendar` (EventKit) |
| `src-tauri/binaries/` | Built sidecars `grain-capture-<triple>`, `llama-server-<triple>` (from `scripts/`) |
| `scripts/` | `build-capture.sh`, `build-llama-server.sh` (pinned llama.cpp commit), `reinstall.sh`, `e2e-gui.sh`, `offline.sh`, worktree helpers, site screenshots |
| `.github/workflows/` | `ci.yml` (typecheck, lint, vitest), `release.yml` (tag `v*` → sidecars → app + DMG → `.pkg` installer → GitHub release) |

## 3. Module responsibilities (backend)

| # | Module | Location | Responsibility |
|---|---|---|---|
| 1 | Desktop shell | `lib.rs` | Window, tray/menu bar (recording timer, Stop), keep recording when the window closes, command registry, startup tasks |
| 2 | Audio capture | `main.swift`, `capture.rs` | Mic + system capture, pause/resume, device switching, permissions, start/stop/finalise, crash recovery |
| 3 | Audio processing | `audio.rs` | PCM I/O, pause-based chunking, silence gating, echo suppression + de-duplication, WAV writing |
| 4 | Transcription | `asr.rs` | Engine thread owning the model; live chunked loop; post-meeting (re)transcription; language-hint policy; sentence segmentation |
| 5 | Model registry and downloads | `models.rs`, `local.rs`, `catalog/*.json` | Catalogue, recommendations, resumable verified downloads, adopting models found on this Mac, deletion, reconcile |
| 6 | LLM inference | `llm.rs` | llama-server lifecycle (start on demand, idle stop), chat (schema-constrained), streaming, tokenise, embeddings |
| 7 | Note generation | `notes.rs` | Prompting, single pass / map-reduce, verification, Markdown rendering, versioning |
| 8 | Local database | `db.rs` | Schema, migrations, queries, FTS index maintenance, vector storage |
| 9 | Search and retrieval | `db.rs` (search), `chat.rs` | FTS5 + semantic + RRF fusion, date filters, Ask Grain RAG, semantic indexing |
| 10 | Frontend | `src/` | Screens, design system, typed API (`api.ts`), app state (`store.tsx`) |
| 11 | System-wide dictation | `dictation.rs`, `dictation/macos.rs` | Own the global shortcut, mic session, paste and overlay lifecycle |
| 12 | Meeting detection | `detect.rs`, `detect/macos.rs`, `main.swift` (`calendar`) | Notice calls and calendar meetings, offer Start notes once per call or event, never record on its own |

Swapping a model is a settings change (`asrModel`, `llmModel`, `embedModel`). The UI only sees catalogue metadata, so a new model needs a catalogue entry, not UI work.

`Core` (in `lib.rs`) is the single shared object: `db`, `paths`, `emit` (event sink), `asr` (`AsrEngine`), `llm` (`LlmManager`), `downloads`, `capture` (`Mutex<Option<CaptureSession>>`, at most one meeting recording), `dictation` (dictation session and last result), `on_recording` (tray updater), `found` (last local-model scan), `enhancing` (`notes::Runs`: enhance runs in progress), `detect` (current "Start notes" offer and debounce state). Every command takes `State<Arc<Core>>`. `Emit` is an `Arc<dyn Fn(&str, Value)>` so the core also runs headless (tests, `examples/e2e.rs`).

## 4. App lifecycle

```mermaid
sequenceDiagram
  participant OS as macOS
  participant Core as Rust core (setup)
  participant UI as React UI
  OS->>Core: launch
  Core->>Core: data root = $GRAIN_DATA_DIR or ~/Library/Application Support/computer.grain.app (dirs 0700)
  Core->>Core: open grain.db, migrate, seed default settings, models::reconcile
  Core->>Core: capture::recover: recording/paused/processing meetings → interrupted (setting recoveredMeetings)
  Core->>Core: sweep temporary dictation audio and register the saved shortcut if enabled and trusted
  Core->>Core: build tray menu (Open / Stop recording / Copy last dictation / Quit)
  par background
    Core->>Core: rescan_local + adopt_found (verify + APFS-clone known models, never downloads)
  and every 60 s
    Core->>Core: llm.stop_idle (servers idle > 10 min exit)
  and every 3 s (meetingDetection on, onboarding done)
    Core->>Core: detect: CoreAudio mic users + cached calendar events (refetched every 60 s if meetingCalendar) → meeting-detected
  end
  UI->>Core: bootstrap → settings, hardware, storage, active recording, e2e config
  UI->>UI: onboardingDone? Shell : Onboarding
  Note over UI,Core: Close main while recording, or with dictation or meeting detection on → hide it, keep the tray, shortcut and detection running
```

Default settings seeded on first run: `transcriptionMode=live`, `captureSystem=true`, `languages=["en"]`, `asrLanguage=auto`, `keepAudio=true`, `defaultTemplate=general`.

## 5. Frontend architecture

```mermaid
flowchart TD
  main["main.tsx"] -->|main| App["App → AppProvider (store.tsx)"]
  main -->|dictation| Overlay["DictationOverlay → RecordingPill"]
  main -->|prompt| PromptW["MeetingPrompt (overlay)"]
  App --> Shell
  Shell -->|"!settings.onboardingDone"| Onb["Onboarding<br/>(languages, permissions, audio test, model downloads)"]
  Shell --> Sidebar & SearchPalette & Toasts
  Toasts --> MPrompt["MeetingPrompt (in-app)"]
  Shell -->|"route.name"| R{Route}
  R --> Home
  R --> MP["MeetingPage(id, tab, at)"]
  R --> Chat["ChatPage(threadId, ask)"]
  R --> Act["ActionsPage"]
  R --> Mod["ModelsPage(role)"]
  R --> Set["SettingsPage(section)"]
  MP --> Ed["Editor (My notes, TipTap)"] & EV["EnhancedView"] & TV["Transcript"] & AP["AskPanel (meeting-scoped)"] & Exp["ExportDialog"]
  Chat --> AP2["AskPanel (global)"]
  subgraph lib
    store["store.tsx: useApp()"] --> api["api.ts: invoke + on()"]
  end
  Home & MP & Chat & Act & Mod & Set & Onb -.-> store
```

- **Routing** is in-memory state (`Route` union in `store.tsx`), not URLs: `home | meeting{id,tab?,at?} | chat{threadId?,ask?} | actions | models{role?} | settings{section?}`. `navigate()` / `back()` keep a history stack.
- **State**: one React context (`useApp`). No Redux/Zustand. Pages fetch their own detail data via `api.*` and reload on relevant events.
- **Settings** are a flat key/value map persisted in SQLite through `set_setting`; the store mirrors them and applies `settings-changed` events from the backend. UI-only keys (`theme`, `sidebarCollapsed`, `sidebarWidth`, `onboardingDone`, `micDevice`) live in the same table.
- **Design system** rules are mandatory (root `CLAUDE.md`, enforced by `src/design.test.ts`).

## 6. IPC contract

All calls go through `src/lib/api.ts` → `invoke(command, args)`. Commands return `Result<T, String>`; errors surface as toasts. Adding a command means: `#[tauri::command]` fn in `lib.rs` → add to `generate_handler!` → typed wrapper in `api.ts`.

| Area | Commands |
|---|---|
| Boot / settings | `bootstrap`, `set_setting`, `storage`, `reveal_data_folder`, `open_privacy_settings`, `delete_all_data` |
| Meetings | `list_meetings`, `create_meeting`, `meeting_detail`, `update_meeting`, `delete_meeting`, `delete_audio` |
| Notes / transcript | `save_manual_note`, `save_enhanced_note`, `enhanced_version`, `update_segment`, `add_mark` |
| Action items | `list_action_items`, `set_action_status` |
| Capture | `capture_permissions`, `request_permission`, `list_devices`, `start_recording`, `pause_recording`, `resume_recording`, `stop_recording`, `switch_mic`, `audio_test` |
| Meeting detection | `detected_meeting` (current offer or null), `respond_detected_meeting({start})` (Start notes emits `meeting-start` and focuses the main window; otherwise dismiss) |
| Dictation | `dictation_status`, `set_dictation`, `dictation_history`, `delete_dictation`, `clear_dictations`, `copy_dictation` |
| AI | `transcribe_meeting`, `warm_models`, `enhance_notes`, `ask`, `list_threads`, `thread_messages`, `delete_thread`, `search`, `reindex_semantic` |
| Models | `list_catalog`, `recommend`, `download_model`, `cancel_download`, `delete_model`, `import_model`, `rescan_local_models`, `use_found_model` |
| Templates | `list_templates`, `save_template`, `delete_template` |
| Export | `export_meeting`, `export_preview`, `print_window` |
| E2E only (`GRAIN_E2E=1`) | `e2e_say`, `e2e_report`, `e2e_file`, `e2e_exit` |

Backend → UI events (`emit` / `on`):

| Event | Emitted by | Payload / meaning | Listened in |
|---|---|---|---|
| `capture` | `capture.rs` | Relayed helper events: `started`, `level` (every 100 ms: elapsed, mic, system), `paused`, `resumed`, `device_changed`, `device_lost`, `error`, `stopped` | `store.tsx`, `MeetingPage` |
| `transcript` | `asr.rs` | `{meetingId, segments}` new live segments | `MeetingPage` |
| `meeting-status` | `capture.rs` | `{meetingId, status: processing/done/interrupted}` | `store.tsx`, `MeetingPage` |
| `transcription-status` | `asr.rs`, `lib.rs` | `{meetingId, state: running(progress)/done/error/unavailable}` | `store.tsx`, `MeetingPage` |
| `enhance-status` | `notes.rs`, `lib.rs` | `{meetingId, stage: queued/loading/reading/writing/checking/done, progress, auto}` or `{meetingId, stage: error, error, auto}`. `auto` is true for the run after a meeting; its error is dropped if the meeting was deleted mid-run | `useEnhance` (`EnhancedView`, `MeetingPage`); store toasts "Enhanced notes are ready" / the error for `auto` runs, wherever the user is |
| `meeting-detected` | `detect.rs` | `{title, app, theme}` (app null for a calendar-only offer) or null to hide | `MeetingPrompt` (both windows) |
| `meeting-start` | `detect.rs` | `{title}` after Start notes: create the meeting and record, with the usual permission checks | `store.tsx` |
| `chat-token` | `chat.rs` | `{threadId, token}` streamed answer | `AskPanel` |
| `llm-status` | `llm.rs` | `{state: loading/ready, role, model}` or `{warning}` (low RAM) | `store.tsx` |
| `model-download` | `models.rs` | `{id, state: downloading/verifying/ready/cancelled/failed, downloaded, total, bytesPerSec}` every 250 ms | `store.tsx` |
| `local-models` | `lib.rs` | Scan count or `{adopted}` | `store.tsx` (refresh catalogue) |
| `settings-changed` | `lib.rs` | Partial settings the backend changed (e.g. active model) | `store.tsx` |
| `audio-test` | `capture.rs` | Live levels during the test | `SettingsPage`, `Onboarding` |
| `dictation` | `dictation.rs` | `{state, theme}`. The theme is `light`, `dark` or null (follow macOS). States and copy are in [RecordingPill](../design/components/RecordingPill/README.md) | `DictationOverlay`, Settings history refresh on `inserted` and `held` |
| `dictation-level` | `dictation.rs` | `{level}`, the helper's mic level on the meeting meter's scale | `DictationOverlay` |

`capture_permissions` and `request_permission` also cover `calendar` (`granted`, `denied`, `restricted`, `not_determined`, `write_only`); `open_privacy_settings("calendar")` opens Calendars. `meeting_detail` includes `enhancing` (`{stage, progress}` while a run is going, else null) so a page opened mid-run shows progress. `enhance_notes` fails without an event when that meeting is already being enhanced.

`set_dictation({enabled, shortcut?})` returns the actual binding and registration status, including any error. An unavailable Fn binding falls back to ⌥ Space. `dictation_status` also retries registration after an Accessibility grant. `capture_permissions` includes `accessibility` (`granted` or `not_granted`). Both `request_permission` and `open_privacy_settings` accept that kind.

`dictation_history` returns the newest entries first as `{id, createdAt, text}` with millisecond timestamps. `delete_dictation` takes one ID and `clear_dictations` removes all rows. `copy_dictation` takes an ID for a saved entry or null for the in-memory last result.

## 7. Meeting lifecycle

```mermaid
stateDiagram-v2
  [*] --> draft: create_meeting
  draft --> recording: start_recording
  recording --> paused: pause_recording
  paused --> recording: resume_recording
  recording --> processing: stop_recording / tray Stop
  paused --> processing: stop_recording
  processing --> done: flush, echo de-dup, semantic index
  recording --> interrupted: app crash (recover on next launch)
  paused --> interrupted
  processing --> interrupted
  done --> recording: resume a stopped meeting (appends to same PCM files)
  interrupted --> done: transcribe_meeting
  done --> done: transcribe_meeting (replaces transcript) / enhance_notes (new version)
  done --> done: automatic enhance after a clean stop (once; see below)
```

**Automatic enhance.** `capture::finalize` is where live mode (live loop flushed) and after mode (post-meeting transcription finished) both end with the transcript final. After it emits `meeting-status done` it calls `notes::auto_enhance`, which runs only if: the stop was clean (not `interrupted`), transcription had no error and a speech model exists, `autoEnhance` is on, the active notes model is installed, the meeting has no enhanced notes yet (a resumed meeting keeps its notes and action-item ticks; Regenerate is manual), and transcript plus My notes have at least 100 non-space characters. Skips emit nothing, so the page shows the usual Enhance button. It runs in the backend task, so no window needs to be open. Every run (button or automatic) goes through `notes::run`, where `notes::Runs` allows one run per meeting (a click during the automatic run is refused) and one at a time overall (a second meeting shows `queued`): there is one llama-server per role with `--parallel 1`, so concurrent runs would only queue requests that could time out.

### Meeting detection

1. Every 3 s, off the main thread, `detect/macos.rs` lists CoreAudio process objects with an active input stream on any microphone (macOS 14.2+) and their bundle ids. On older macOS, when `kAudioDevicePropertyDeviceIsRunningSomewhere` says the default input is busy, it assumes the frontmost app, unless Grain itself holds the mic. With `meetingDetection` off (or onboarding not done) the state is cleared and any offer hidden at once.
2. `detect::meeting_app` keeps known meeting apps and their helpers (Zoom, Teams, Webex, Slack, FaceTime, Discord, and browsers for Meet / Teams / Zoom on the web). Grain's helper (`computer.grain.capture`) is not one, so meeting capture, dictation and audio tests never trigger it.
3. With `meetingCalendar` on and access granted, `grain-capture calendar` (EventKit) lists events on now or in the next 10 minutes, every 60 s. An event on now (or within 5 min) with a video link or other attendees names the call (a "Focus time" block does not). The fetch has a 5 s timeout so a slow EventKit never holds up mic detection. An event with a video link starting within 1 minute (until 5 minutes after its start) is offered on its own.
4. `Debounce`: a call app must hold the mic for 3 s before it is offered (a device test or voice-search click is shorter). Each mic session (per app, ending after the app has let go of the mic for 60 s) and each calendar event is offered once. Start notes, dismiss or recording marks everything going on as handled. The offer hides when the call and event are over or recording starts.
5. A change emits `meeting-detected`. The floating `prompt` window (`focusable: false`, all Spaces, top right) is shown only when the main window isn't focused, re-checked whenever the main window gains or loses focus; the in-app card shows either way. Start notes → `meeting-start` → `newMeeting(true, title)` in the store. Grain never records without that click.

### Dictation lifecycle

1. A shortcut press remembers the frontmost app, preloads the speech model and starts `grain-capture record` with the selected mic in a private temporary directory. A meeting recording blocks dictation. An active dictation also blocks starting a meeting or audio test.
2. The helper's `started` event changes the pill from `starting` to `listening`. Release after a hold to transcribe. A tap under 300 ms locks hands-free capture until the next press. Esc cancels capture or pending transcription.
3. On stop, Grain reads the PCM for local transcription and removes the temporary audio. The shared ASR engine uses the selected model and language settings. Grain removes fillers and skips insertion for silence.
4. Grain checks the frontmost PID and secure input again before posting a single paste. If the destination changed or insertion is unsafe, the result stays in memory for **Copy last dictation**. With history enabled, the final text is also saved to SQLite, whether it was pasted or held.
5. Rust shows and hides the always-on-top pill across Spaces without activating it. The window ignores pointer events. Its webview mounts without `AppProvider` and has only event listen/unlisten permissions. Rust owns the timers for error and recovery messages.

## 8. Audio processing flow

```mermaid
sequenceDiagram
  participant UI
  participant Core as Rust core
  participant Cap as grain-capture
  participant ASR as ASR thread
  UI->>Core: start_recording(meeting, mic, system)
  Core->>Cap: spawn `record --out dir --mic uid --system`
  Cap-->>Core: {"event":"started", mic, system}
  loop every 100 ms
    Cap-->>Core: {"event":"level", elapsed, mic, system}
    Core-->>UI: capture event (dock meters, timer, tray title)
  end
  loop every ~1 s (live mode)
    Core->>Core: read new PCM per track, find pause cut (≥1 s turn gap, else ≥300 ms, ≤28 s)
    Core->>Core: skip if silent, mic chunk: suppress_echo against system envelope
    Core->>ASR: transcribe(chunk)
    ASR-->>Core: sentences with timestamps
    Core-->>UI: transcript event (live panel)
  end
  UI->>Core: stop_recording
  Core->>Cap: "stop"
  Cap-->>Core: {"event":"stopped"} (files padded and fsync'd)
  Core->>Core: flush remaining audio, drop mic echo duplicates, apply retention, index for semantic search
  Core-->>UI: meeting-status done
```

- **Two tracks, one timeline.** Each source is converted to 16 kHz mono Int16 by `AVAudioConverter`. When a source delivers nothing (ScreenCaptureKit sends no buffers during silence, and a device switch leaves a gap), the writer pads with zeros against a shared wall clock minus paused time, so `mic.pcm[i]` and `system.pcm[i]` are the same instant. Drift is bounded by the 250 ms padding threshold.
- **Crash safety.** Raw headerless PCM is appended and fsync'd every second, so a crash loses at most about a second, and a truncated file is still valid. If Grain dies, the helper sees stdin close or its parent change, stops, and flushes. On next launch, meetings left `recording`/`paused`/`processing` are marked `interrupted` and their audio can be transcribed.
- **Speaker labels.** Mic = "Me", system = "Them" (or "Room" for mic-only in-person meetings). No names are assigned automatically.
- **Echo, two stages.** (1) Before ASR, `audio::suppress_echo` silences parts of a mic chunk whose loudness envelope tracks the system track (speaker echo sits ~15–20 dB below and correlates ~0.9; language-independent; no-op on headphones). (2) After ASR, `audio::echo_duplicates` drops mic segments that are near-copies (token overlap ≥ 0.6 of the larger text) of a system segment within ±2 s.
- **Mixed languages.** `asr::pick_language` passes a hint only when there is a single supported preferred language. When auto-detect returns no CJK but the user speaks a CJK language, the chunk is re-run with the CJK hint and kept only if it is genuinely mixed (`kept_as_spoken`), because Qwen3-ASR otherwise translates one language into the other.
- **Concurrency.** Capture runs in its own process and inference on separate threads/processes, so heavy transcription or notes generation can't stall capture. One ASR thread processes jobs in order and unloads the model after 5 min idle.
- **Retention.** With `keepAudio=false`, PCM is deleted once the transcript exists.

## 9. Local inference flow (enhanced notes)

```mermaid
flowchart TD
  A[Transcript segments + My notes + template] --> B{"Tokens fit in context?<br/>(llama-server /tokenize)"}
  B -- yes --> C["One pass: JSON-schema-constrained<br/>notes (title, summary, sections, decisions,<br/>action items, open questions, follow-ups)"]
  B -- no --> D["Map: windows of numbered lines,<br/>extract cited facts per window"]
  D --> E["Reduce: merge facts + My notes,<br/>resolve duplicates/contradictions"]
  E --> F
  C --> F["Verify (deterministic):<br/>map [#n] to segment ids, drop invalid citations,<br/>remove owners/deadlines not in cited lines or notes,<br/>drop placeholder owners, flag uncited claims,<br/>merge duplicate actions"]
  F --> G["Render Markdown with timestamp links,<br/>save as new version, replace action items,<br/>title untitled meetings, re-index"]
```

Prompts require explicit commitments versus suggestions, an empty owner or deadline when unknown, citations for every decision and action, the meeting's language, and coverage of every point in the user's notes. Thinking is disabled (`--reasoning off`, `enable_thinking:false`) and any stray `<think>` blocks are stripped.

**llama-server** runs one process per role (`llm`, `embed`), started on first use: `--host 127.0.0.1 --port <random> --api-key-file <0600> -c <ctx> -ngl 999 -fa auto --parallel 1 --no-webui --offline --cache-ram 0` (the default 8 GB prompt cache grew memory across notes calls); the LLM role adds `--jinja --reasoning off`, the embed role `--embedding --pooling last`. Context is the catalogue `ctx`, capped at 8192 on Macs with < 16 GB RAM. A server is reused when model and ctx match, and exits after 10 min idle (requests refresh the idle clock, so a long notes job is never stopped mid-request). Its stderr goes to `llama-<role>.log` in the data root (truncated per launch), and the last lines are added to load and connection errors.

**Bounded output.** Every array in the notes schemas has a `maxItems` cap (evidence ≤ 3, which is all that renders) and the final pass gets 3,600 output tokens. Without caps a model could cite 100+ lines per item and run out of tokens mid-JSON. A completion that still stops on `finish_reason: length` returns a clear error instead of a JSON parse failure. The schema is also written into the prompt, which small models follow better.

**Trigger.** Manual (Enhance notes, ⌘E, Regenerate) or automatic after a meeting (see §7). Both hold a `notes::Run`.

**Ask Grain:** keywords (FTS5) plus a semantic query (embedding model, if installed), fused with reciprocal rank fusion, plus date filters ("yesterday", "this week"), plus open action items for task questions. Transcript hits are expanded with neighbouring lines, and up to 12 numbered sources are fitted to the context. The answer is streamed (`chat-token`). Only the sources it cites are attached; with no sources the model isn't called at all. Threads can be global or scoped to a meeting.

## 10. Database schema (`PRAGMA user_version` migrations)

```mermaid
erDiagram
  meetings ||--o{ recordings : has
  meetings ||--o{ segments : has
  meetings ||--o{ notes : has
  meetings ||--o{ action_items : has
  meetings ||--o{ marks : has
  meetings ||--o{ embeddings : has
  meetings ||--o{ chat_threads : "scoped (optional)"
  chat_threads ||--o{ chat_messages : has
  meetings {
    text id PK
    text title
    int created_at
    int updated_at
    int started_at
    int ended_at
    int duration_ms
    text status
    text template_id
    text folder
    text language
    json metadata
  }
  recordings {
    text id PK
    text meeting_id FK
    text source "mic|system"
    text path
    int sample_rate
    int duration_ms
    text status
  }
  segments {
    int id PK
    text meeting_id FK
    text source
    text speaker
    int start_ms
    int end_ms
    text text
    text original_text
    text language
    text model_id
    text status
    bool edited
  }
  notes {
    int id PK
    text meeting_id FK
    text kind "manual|enhanced"
    int version
    text content "markdown"
    json structured
    text model_id
    text template_id
  }
  action_items {
    int id PK
    text meeting_id FK
    text description
    text owner
    text deadline
    text kind "commitment|suggestion"
    text status
    bool verified
    json evidence "segment ids"
  }
  marks {
    int id PK
    text meeting_id FK
    int at_ms
    text label
  }
  models {
    text id PK
    text role
    text name
    text family
    text version "HF revision"
    text path
    text quant
    int size
    text sha256
    text status
  }
  settings {
    text key PK
    json value
  }
  dictations {
    int id PK
    int created_at
    text text
  }
  templates {
    text id PK
    text name
    text instructions
    bool builtin
  }
  embeddings {
    int id PK
    text meeting_id FK
    text kind
    int ref_id
    int start_ms
    text text
    blob vector "f32 LE"
    text model_id
  }
```

There is also `search_index`, an FTS5 virtual table (trigram tokenizer) over titles, notes, segments and action items. It's maintained by the application on every write and removed with the meeting. All foreign keys use `ON DELETE CASCADE`, with `PRAGMA foreign_keys=ON` and WAL mode. Migrations are an ordered list in `db.rs`; each bumps `user_version` in a transaction. Add new migrations at the end, never edit old ones.

Migration 3 adds the standalone `dictations` table for opt-in history. Each insertion keeps the newest 200 rows. Meeting search and Ask Grain exclude this table. Bulk data deletion clears it and truncates the WAL.

## 11. Model management

```mermaid
flowchart TD
  S["Need model X (role asr/llm/embed)"] --> L{"Found on this Mac?<br/>(local.rs scan: HF cache, Ollama,<br/>LM Studio, llama.cpp, Jan, GPT4All,<br/>/Users/Shared, user folders)"}
  L -- "yes, SHA-256 verifies" --> CL["APFS clone into models/role/id/<br/>(or use in place on another volume)"]
  L -- no --> E{"File exists with right size?"}
  E -- yes --> V["Verify + register"]
  E -- no --> DK{"Free disk ≥ remaining + 256 MB?"}
  DK -- no --> X["Refuse with both sizes"]
  DK -- yes --> D["Stream to file.part (Range resume),<br/>incremental SHA-256, progress 250 ms, cancel per chunk"]
  D --> H{"Hash matches catalogue?"}
  H -- no --> Del["Delete .part, error"]
  H -- yes --> R["fsync, atomic rename, models row = ready,<br/>first model of a role becomes active"]
  CL --> R
  V --> R
```

0. **Already on this Mac?** At startup (and when Models opens), `local.rs` scans read-only without hashing. HF cache blobs and Ollama blobs are named by SHA-256, so they match exactly; others match by file name + exact size. Matches are SHA-256 verified before use. Non-catalogue GGUFs are classified from their GGUF header (`general.architecture`) and offered as "Other models found on this Mac". At startup, `adopt_found` silently adopts verified catalogue matches only. Other notes models found are listed for the user to choose; they are never adopted silently (a 12B picked this way made notes slow and fail). Models the user deleted (`notAdopted`) are never re-adopted.
1. The catalogue entry gives repo, pinned revision, filename, size and SHA-256. The URL is `https://huggingface.co/{repo}/resolve/{revision}/{filename}`.
2. `.part` resume: the existing part is hashed and `Range: bytes=n-` sent; a 200 instead of 206 restarts the download.
3. Catalogue: `catalog/asr.json` (Parakeet, Canary, Whisper, Qwen3-ASR, Voxtral, Granite, GigaAM, SenseVoice, Cohere, …) and `catalog/llm.json` (Qwen3 / Qwen3.5 instruct models + `qwen3-embedding-0.6b`; notes default Qwen3 4B Instruct on 12 GB+, Qwen3.5 2B below). `models::recommend(languages, ram)` picks defaults.

Storage layout under the data root: `models/{asr|llm|embed}/{id}/{file}.gguf`, `recordings/{meeting}/{mic,system}.pcm`, temporary `dictation/{id}/mic.pcm`, `grain.db`. Directories are `0700`. Meeting deletion paths go through `asr::checked_meeting_dir`, which rejects ids that would escape the meeting folder.

## 12. Settings keys

| Key | Owner | Meaning |
|---|---|---|
| `asrModel`, `llmModel`, `embedModel` | backend | Active model id per role |
| `languages` | both | Languages the user speaks (drives recommendations and ASR hints) |
| `asrLanguage` | both | `auto` or a forced language |
| `transcriptionMode` | both | `live` (chunked during meeting) or `after` |
| `dictationEnabled`, `dictationShortcut` | both | System-wide shortcut enabled (default false) and binding (default `fn`, alternatives `option+space` and `control+option+space`). Set together via `set_dictation` |
| `dictationHistory` | both | Save inserted text on this Mac (default false). Settings writes it via `set_setting` |
| `autoEnhance` | both | Write enhanced notes when a recording stops and its transcript is final (default true) |
| `meetingDetection` | both | Offer Start notes when a meeting app uses the mic (default true). Also keeps Grain in the menu bar when the window closes |
| `meetingCalendar` | both | Use macOS Calendar for titles and calendar-only offers (default false). Settings turns it on only after calendar access is granted |
| `captureSystem`, `micDevice` | UI | Record system audio; chosen mic uid |
| `keepAudio` | both | Keep PCM after transcription |
| `defaultTemplate` | both | Notes template id |
| `userName` | both | Tells the notes prompt who "Me" is |
| `scanOtherApps`, `modelFolders`, `notAdopted` | backend | Local model scan on/off, extra folders, ids/paths never to adopt |
| `recoveredMeetings` | backend → UI | Meetings recovered after a crash (UI toasts once, then clears it) |
| `onboardingDone`, `theme`, `sidebarCollapsed`, `sidebarWidth` | UI | UI state |

## 13. Security and privacy boundaries

- **Network:** the webview CSP allows only `ipc:` and `http://ipc.localhost`; fonts and assets are bundled. The only outbound traffic is Hugging Face downloads the user starts (`reqwest`, rustls). `scripts/offline.sh` runs Grain under a sandbox that denies non-loopback network to prove offline operation.
- **llama-server:** loopback only, random port, random per-launch API key in a 0600 file (not in `ps`), `--offline`, web UI not built (`build-llama-server.sh` deletes `tools/ui`, pins the llama.cpp commit, and fails on non-system dylibs).
- **Files:** data dirs `0700`; meeting deletion path-checked; unverified local models are adopted silently only when owned by the current user (`/Users/Shared` is writable by other accounts).
- **Permissions:** the helper requests mic (AVCapture) and Screen Recording (ScreenCaptureKit, for system audio). Enabling dictation requests Accessibility for the global shortcut and paste. Turning on "Use your calendar" requests Calendar full access from the helper (`NSCalendarsFullAccessUsageDescription` in both Info.plists, `com.apple.security.personal-information.calendars` entitlement); macOS attributes it to Grain.app as the helper's responsible process. Reading which apps use the microphone (CoreAudio) needs no permission and records nothing.
- See `docs/PRIVACY.md` for the user-facing statement.

## 14. Build, test and release

```mermaid
flowchart LR
  subgraph Sidecars["npm run sidecars"]
    BC["build-capture.sh<br/>swiftc → binaries/grain-capture-triple"]
    BL["build-llama-server.sh<br/>pinned llama.cpp, static Metal → binaries/llama-server-triple"]
  end
  Dev["npm start (tauri dev)<br/>vite on 127.0.0.1:1420"] --> App
  Sidecars --> Build["tauri build<br/>(npm run build: tsc + vite → dist/)"]
  Build --> App["Grain.app / DMG<br/>externalBin: both sidecars"]
  App --> RI["scripts/reinstall.sh → /Applications"]
  Tag["git tag v*"] --> GH["release.yml (macos-15)<br/>sidecars → app + DMG → .pkg → GitHub release"]
  PR["push / PR"] --> CI["ci.yml: typecheck, lint, vitest"]
```

- **Tests:** `npm test` (vitest: `format.test.ts`, `design.test.ts` design-system rules), `cargo test` in `src-tauri` (unit tests inside each module: chunking, echo, language policy, verification, retrieval, migrations), `examples/e2e.rs` (headless pipeline), `scripts/e2e-gui.sh` (real app driven by `src/e2e/runner.ts` in two phases: full flow ending in a deliberate crash mid-recording, then relaunch and verify recovery). See `docs/TEST_PLAN.md`.
- **Env vars:** `GRAIN_DATA_DIR` (alternate data root), `GRAIN_E2E`, `GRAIN_E2E_PHASE`, `GRAIN_E2E_EXPORT_DIR`, `GRAIN_E2E_IMPORT_FILE`, `GRAIN_E2E_REPORT`.
- **Version** lives in `package.json`, `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json`; bump all three.

## 15. Where to change things

| Task | Touch |
|---|---|
| New backend capability callable from UI | `lib.rs` command + `generate_handler!` → `api.ts` wrapper → page/component |
| New background progress signal | `(core.emit)("name", json!)` in Rust → `on("name", …)` in store or page |
| New table / column | Append a migration in `db.rs`, update queries and the ER diagram above |
| New setting | Default in `Core::new` if the backend needs one, read via `db.get_setting`/`setting_bool`; UI via `setSetting`; add to §12 |
| New ASR / LLM model | Entry in `catalog/asr.json` or `catalog/llm.json` (repo, revision, file, size, sha256, ctx, languages); no UI work |
| Capture behaviour | `main.swift` (rebuild with `scripts/build-capture.sh`) and `capture.rs` for event handling |
| Dictation gestures, transcription or history | `dictation.rs`, `asr.rs`, `db.rs` and the commands in `lib.rs` |
| Dictation shortcut, paste or overlay window behaviour | `dictation/macos.rs`, `tauri.conf.json`, `capabilities/dictation.json` |
| Dictation pill or settings | `DictationOverlay.tsx`, RecordingPill guidelines, `SettingsPage.tsx`, typed events and commands in `api.ts` |
| Meeting apps, calendar rules, debounce | `detect.rs` (`APPS`, `VIDEO_HOSTS`, `current_event`, `starting_event`, `Debounce`; unit-tested) |
| Mic reads or the floating prompt window | `detect/macos.rs`, `tauri.conf.json` (`prompt` window), `capabilities/prompt.json`, `MeetingPrompt.tsx` |
| Calendar fields read | `main.swift` (`calendarEvents`, rebuild with `scripts/build-capture.sh`), `docs/PRIVACY.md` |
| When notes enhance by themselves | `notes.rs` (`auto_enhance_wanted`, `auto_enhance`), call site at the end of `capture::finalize` |
| Chunking, silence, echo | `audio.rs` (has unit tests on synthetic tones) |
| Notes prompt / schema / verification | `notes.rs` (`final_schema`, `map_schema`, `system_prompt`, `verify`) |
| Ask Grain retrieval | `chat.rs` (`retrieve`, `fuse`, `date_range`) and `db.rs` search |
| UI look | `design/` first, then `src/styles.css` / `components.css` / `ui.tsx` (root `CLAUDE.md` rules) |

## 16. Key trade-offs

| Decision | Alternatives | Why |
|---|---|---|
| transcribe.cpp for every ASR model | whisper.cpp, ONNX Runtime | One engine and format for Parakeet, Qwen3-ASR, Whisper and Canary; Metal; MIT; Rust bindings; used by Handy |
| llama-server as a separate process | llama-cpp-2 crate in-process | Both libraries vendor ggml (duplicate symbols). A process also frees all model memory on exit and isolates crashes. Bound to loopback with a key, run offline |
| Swift helper process for capture | Rust `screencapturekit`/`cpal` crates | First-class Apple APIs; isolation means audio survives app crashes; clear seam for a Windows (WASAPI) helper later |
| Raw PCM tracks | WAV/Opus chunks | Crash-proof with no header to fix up, trivially seekable for live chunking; WAV on export. Cost: ~115 MB per hour per track |
| Energy-based pause chunking | Silero VAD | No extra model; good on clean meeting audio. VAD is the upgrade path for noisy rooms |
| Envelope-correlation echo suppression | AEC (WebRTC), diarisation | Language-independent, no model, measured on real recordings; text de-dup catches what's left |
| Chunked "live" transcription | Native streaming | Works for every family. Streaming-capable models (Parakeet Unified, Nemotron) could use `Session::stream` later |
| Trigram FTS5 + LIKE fallback | unicode61 | Substring search works for CJK; terms under 3 characters fall back to a scan |
| Brute-force cosine over SQLite blobs | sqlite-vec, HNSW | Zero dependencies; fine for thousands of chunks |
| In-process ASR thread | Handy's worker process | Simpler. A native abort would close the window, but capture continues in its own process and audio is recovered on relaunch |
| Context-only state + in-memory routes | Redux, React Router | Navigation lives in the main window. The separate pill renders only event state |
| CoreAudio polled in-process; EventKit in the helper | A long-running Swift watcher; `objc2-event-kit` | One property read every 3 s costs nothing and needs no permission. EventKit needs blocks and a permission prompt, which the helper already does for the mic; no new crates |

Related docs: `KNOWN_LIMITATIONS.md`, `MODEL_COMPATIBILITY.md`, `PRIVACY.md`, `TEST_PLAN.md`, `DESIGN_SYSTEM.md`, `SCREEN_INVENTORY.md`.
