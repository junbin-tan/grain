# Voice detection, echo and speaker split: research

November 2026. Compiled from three research passes (commercial products, current models, echo cancellation on macOS) plus a read of Grain's code. Claims about Grain's code were checked against the source. Web sources, benchmark numbers and product behaviour come from the research passes and were **not independently re-verified**; follow the links before relying on a number. "Inferred" marks a conclusion without a direct source.

## 1. Where Grain is today

| Step | Code | How it works | Weak spot |
|---|---|---|---|
| Speech gate | `audio.rs:57` `speech_seconds`, `asr.rs:245` | 30 ms frame RMS above an adaptive floor (10th percentile × 2.5, min 0.01). Chunks with < 0.3 s of speech are skipped. | Loudness is not speech: fans, typing and music pass; quiet speech and short replies ("yes", "mm-hm") can fail. |
| Chunk cuts | `audio.rs:143` `find_cut` | ≤ 28 s chunks, cut in the middle of a ≥ 1 s gap after 2 s, else the latest ≥ 300 ms gap. | Same loudness signal, so cuts drift in constant noise. |
| Acoustic echo | `audio.rs:86` `suppress_echo` | Matches 30 ms loudness envelopes of mic and system (±600 ms lag). If they correlate (median ≥ 0.6), mutes mic frames not > 10 dB above the expected echo. | **Talking over the other side loses your words.** Equal-loudness voice + echo is only ~3 dB above the echo, far below the 10 dB bar (inferred from the code). Sustained own speech can also drop the correlation below 0.6 and switch suppression off for the chunk. |
| Text echo | `audio.rs:256` `echo_duplicates`, `asr.rs:347` | Drops a mic line sharing ≥ 60% of unique words with a system line within 2 s. | Ignores word order, audio evidence and edited lines. Both sides saying "yes" deletes yours. |
| Speakers | `asr.rs` `speaker_for` | Mic = Me, system = Them. | Everyone remote is one "Them". |
| Capture | `native/macos/grain-capture/main.swift` | Mic via `AVCaptureSession`, system via ScreenCaptureKit (48 kHz stereo), both converted to 16 kHz mono and padded to a shared wall clock. | Buffer presentation timestamps are thrown away, so the tracks are only roughly aligned (fine for transcripts, not good enough for a real echo canceller). On reopening a track, `written` starts at the old file length while elapsed time restarts at zero. |

**Already in our dependencies, unused:** `transcribe-cpp` 0.4.2 exposes `VadSession` (Silero, 32 ms probabilities, streaming feed, Silero's `get_speech_timestamps` options) and `DiarizeSession` (NVIDIA Sortformer, speaker segments with overlap, streaming presets). Note: only the offline `VadSession::run` returns segments; live feeds return probabilities. `DiarizeSession::run` takes a whole clip, so running it per ASR chunk would renumber speakers every chunk.

## 2. How the products do it

| Product | Speech detection | Me vs others | Several speakers | Echo | Where it runs |
|---|---|---|---|---|---|
| **Granola** | Unknown frame-level VAD; capture starts with a note or meeting prompt, stops on call end or 15 min of silence. | Mic = Me, system output = Them (same split as Grain). | Reads participant names and the **active-speaker indicator** from Zoom/Meet/Teams via macOS Accessibility or a Meet extension. Shared room devices share one name. | Says it filters playback echo from the mic; documents a Windows Teams case where it fails. Method unknown. | Capture local; audio streamed to **Deepgram / AssemblyAI**. |
| **Wispr Flow** | Push-to-talk or explicit hands-free start/stop; internal VAD unknown. Own ASR (Canto 1) tested on whispers and competing talk. | The user's gesture defines the window. | n/a (dictation). | Mutes playback while dictating on desktop; no documented AEC. | Cloud ASR. |
| **Google Meet / Gemini notes** | Unknown. | The platform knows which participant each transcript entry belongs to. | From meeting metadata. | Endpoint AEC; Adaptive Audio syncs laptops in one room. | Cloud. |
| **Pixel Recorder** | Speech/music/sound classifier (960 ms windows, 50 ms step). | Anonymous speaker IDs, renamable per recording. | **Turn-to-Diarize:** detect speaker changes, embed each turn, cluster; revises earlier labels as evidence accumulates. | Unknown. | **Fully on-device**; temporary voice models deleted after labelling. |
| **Otter** | Unknown. | Bot gets the meeting audio directly. | Groups turns, matches platform names, optional voice learning across meetings. | Avoided by taking audio from the meeting, not a mic. | In-house cloud ASR. |
| **Fireflies / Fathom / tl;dv** | Unknown. | Bot or desktop capture; Fathom matches the user's account to display names. | Bot mode: platform names. No-bot mode: "Speaker 1 / 2". Fathom iPhone: opt-in voiceprint of the account holder. | Unknown. | Cloud (AssemblyAI for Fireflies and tl;dv). |
| **Krisp** | Ships a VAD model in its SDK. | Virtual mic and speaker devices. | Voice embeddings plus manual naming that improves later meetings. | Real AEC, **requires routing playback through Krisp Speaker** so it has the reference. | **On-device English ASR**, cloud for others. |
| **Teams / Zoom** | Unknown. | Platform knows each endpoint; Zoom can record one file per participant. | Rooms: anonymous tags plus matching against **enrolled voice profiles**. | Teams describes learned AEC that keeps a local interruption during remote speech. | Cloud ASR; Zoom room matching runs on room hardware. |
| **Apple Notes / Voice Memos** | `SpeechDetector` VAD exists in the Speech framework. | No Me/Them split. | Unknown. | Voice Isolation mic mode; AEC in voice-processing APIs. | On-device (SpeechAnalyzer). |

Sources: [Granola transcription](https://docs.granola.ai/help-center/taking-notes/transcription) · [Granola speaker tags](https://docs.granola.ai/help-center/taking-notes/speaker-attribution) · [Granola echo issue](https://docs.granola.ai/help-center/troubleshooting/transcription-issues) · [Granola security](https://www.granola.ai/security) · [Wispr Canto](https://wisprflow.ai/canto-1-results) · [Wispr hands-free](https://docs.wisprflow.ai/articles/6391241694-use-flow-hands-free) · [Meet transcript API](https://developers.google.com/workspace/meet/api/reference/rest/v2/conferenceRecords.transcripts.entries) · [Meet adaptive audio](https://blog.google/products-and-platforms/products/workspace/adaptive-audio-google-meet/) · [Recorder on-device ML](https://research.google/blog/the-on-device-machine-learning-behind-recorder/) · [Recorder diarization](https://research.google/blog/who-said-what-recorders-on-device-solution-for-labeling-speakers/) · [Otter speaker ID](https://help.otter.ai/hc/en-us/articles/21665587209367-Speaker-Identification-Overview) · [Fireflies capture modes](https://guide.fireflies.ai/articles/7066927951-bot-vs-no-bot-which-capture-am-i-using) · [Fathom bot-free](https://www.fathom.ai/features/bot-free-capture) · [tl;dv subprocessors](https://trust.tldv.io/subprocessors) · [Krisp AEC](https://help.krisp.ai/hc/en-us/articles/4424862471324-Echo-Cancellation-with-Krisp) · [Krisp processing](https://krisp.ai/security-for-ai-meeting-assistant/) · [Teams Rooms voice recognition](https://learn.microsoft.com/en-us/microsoftteams/rooms/voice-recognition) · [Teams echo](https://www.microsoft.com/en-us/copilot/blog/2022/06/13/how-microsoft-teams-uses-ai-and-machine-learning-to-improve-calls-and-meetings/) · [Zoom room matching](https://support.zoom.com/hc/en/article?id=zm_kb&sysparm_article=KB0077409) · [Apple SpeechAnalyzer](https://developer.apple.com/videos/play/wwdc2025/277/)

### What the good ones have in common

1. **Names come from somewhere other than the audio.** Granola, Otter, Fireflies and Meet get remote names from the meeting app (active-speaker indicator or participant metadata). Audio-only products (Pixel, no-bot Fireflies) give "Speaker 1 / 2" and let you rename.
2. **Two channels first, diarization second.** Everyone with a desktop app splits mic vs system before anything else. Grain already does this.
3. **Real echo cancellation needs the playback signal as a reference.** Krisp requires its virtual speaker for this; Teams designs for keeping a local interruption. Granola's own docs show its filter failing on one playback path.
4. **Labels are provisional and editable within a meeting.** Cross-meeting voice enrolment is opt-in and comes later.
5. **A better speech detector does not solve "someone else near my mic".** That person may be a real participant in a shared room; target-speaker filtering would delete them.

None of the meeting products publishes its VAD. The only fully on-device reference with published engineering is Pixel Recorder.

## 3. Current models

### Speech detection (VAD)

| Model | Accuracy (published) | Cost and fit | Licence |
|---|---|---|---|
| **Silero v6.2** | AUC 0.97 multi-domain, 0.94 VoxConverse, 0.79 MSDWild (Silero's tests). | ~1 MB GGUF, **0.059 ms per 32 ms frame on one M4 core** in transcribe.cpp. **Already in our dependency.** | MIT |
| TEN VAD | 0.93 multi-domain AUC; 0.917 AUC on noisy LibriVAD (independent); near chance at −5 dB babble. | 10/16 ms hops, very fast. | Apache 2.0 **with extra restrictions** |
| FireRedVAD | 99.6% AUC on its own FLEURS set; 0.94 on Silero's set. | ~2.2 MB; also a speech/singing/music model. | Apache 2.0 |
| NeMo MarbleNet v2.0 | AUC 0.967 VoxConverse, 0.963 AMI. Trained to treat laughter and coughs as non-speech. | 91.5k params, ONNX. | NVIDIA Open Model |
| pyannote segmentation 3.0 | No comparable VAD score; also detects 2-voice overlap. | 5.9 MB, 10 s windows. | MIT (gated) |
| WebRTC VAD | 0.73 AUC; 64% misses at FireRed's setting. | No weights. | BSD |
| **Energy RMS (Grain today)** | ~0.75–0.77 AUC on noisy speech in the closest independent benchmark. | Free. | n/a |

Sources: [Silero in transcribe.cpp](https://github.com/handy-computer/transcribe.cpp/blob/main/docs/models/silero-vad-v6.2.md) · [Silero quality metrics](https://github.com/snakers4/silero-vad/wiki/Quality-Metrics) · [Noisy-speech VAD benchmark](https://arxiv.org/abs/2610.14607) · [TEN VAD](https://github.com/TEN-framework/ten-vad) · [FireRedVAD](https://github.com/FireRedTeam/FireRedVAD) · [MarbleNet](https://huggingface.co/nvidia/Frame_VAD_Multilingual_MarbleNet_v2.0) · [pyannote segmentation](https://huggingface.co/pyannote/segmentation-3.0)

**Choice: Silero.** Best accuracy-per-effort, already linked, MIT. Its default `min_speech_ms` of 250 and our 0.3 s gate would both drop "yes"/"mm-hm"; tune both down and test short replies.

### Splitting speakers (diarization)

Diarization error rate (DER, lower is better). Compare rows from the same source only.

| System | AMI SDM | DIHARD III | Max speakers | Fit | Licence |
|---|---:|---:|---|---|---|
| pyannote Community-1 | 19.9 | 20.2 | any (clustering) | PyTorch; ~33 MB | CC BY 4.0 |
| pyannote Precision-2 | 15.6 | 14.7 | any | Commercial only | Proprietary |
| **Sortformer 4spk v2.1** | 21.73 | 19.60 | **4** | **Already in our dependency.** Q8: 139 MB, 35 s clip in 318 ms on M4 Metal. | NVIDIA Open Model |
| **Nemotron 3 Diarization** (Sep 2026) | **12.80** | **13.18** | **8** | Core ML (190 MB, 31× realtime on M5 Pro) and ONNX ports; not in transcribe.cpp. | OpenMDW 1.1 |
| DiariZen Large v2 | 13.9 | 14.5 | 4 local | Strong, but weights are **non-commercial**. | CC BY-NC 4.0 |

Sortformer and Nemotron numbers are NVIDIA's matched run at 1.04 s latency. With 5–9 speakers, DER rises to 41.4 (Sortformer) and 28.7 (Nemotron 3).

Sources: [Sortformer in transcribe.cpp](https://github.com/handy-computer/transcribe.cpp/blob/main/docs/models/diar_streaming_sortformer_4spk-v2.1.md) · [Nemotron 3 Diarization](https://huggingface.co/nvidia/Nemotron-3-Diarization) · [Nemotron Core ML](https://huggingface.co/FluidInference/nemotron-3-diarization-coreml) · [pyannote benchmarks](https://github.com/pyannote/pyannote-audio#benchmark) · [DiariZen](https://huggingface.co/BUT-FIT/diarizen-wavlm-large-s80-md-v2)

**Word-level assignment** (WhisperX approach): give each word to the speaker whose segments overlap it most, and split lines where the speaker changes. Grain currently merges words into sentence `Piece`s before any speaker exists (`asr.rs:126`), so words must be kept until diarization runs. Models without word timestamps (the Qwen path can return one span per chunk) keep "Them" unless the chunk is cut at speaker changes before ASR. [WhisperX diarize.py](https://github.com/m-bain/whisperX/blob/main/whisperx/diarize.py)

**Naming across meetings:** local speaker embeddings (ECAPA-TDNN, CAM++ via sherpa-onnx), stored per person with the encoder version, matched only above a calibrated threshold *and* with a margin over the runner-up, otherwise "Speaker 2". Opt-in and deletable. [SpeechBrain ECAPA](https://huggingface.co/speechbrain/spkrec-ecapa-voxceleb) · [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx)

**LLM correction** (DiarizationLM: 45–55% fewer word-speaker errors on phone calls) is a later experiment; restrict it to relabelling ambiguous words with existing speaker IDs, never changing text or timestamps. [DiarizationLM](https://github.com/google/speaker-id/tree/master/DiarizationLM)

## 4. Echo cancellation and the Me/Them split

| Option | What it does | Fit for Grain |
|---|---|---|
| **WebRTC AEC3 via [Sonora](https://github.com/dignifiedquire/sonora)** (pure Rust, BSD-3) | Uses the system track as the playback reference, **subtracts** the predicted echo waveform, then suppresses the residue. Your voice survives double-talk in the linear case. | **First choice.** ~4 µs per 10 ms frame at 16 kHz on M4 Max. 160-sample frames at our existing rate. [`webrtc-audio-processing`](https://github.com/tonarino/webrtc-audio-processing) (C++ bindings) as a reference if quality differs. |
| Apple VoiceProcessingIO | Cancels device playback, including other apps on some Macs. | Experiment only. No way to hand it the ScreenCaptureKit reference or process recorded files; one open-source recorder measured the **call playing 8 dB quieter** from ducking. Would replace our `AVCaptureSession` mic path. [Anarlog notes](https://github.com/fastrepl/anarlog/blob/47f25faaa0bbfa6dd082431b84839a4fd467944d/tools/meeting-capture/README.md) |
| SpeexDSP | Small classic AEC. | Low-compute fallback; sensitive to clock drift and late references. |
| DTLN-aec (neural) | Paired-input model, 1.8–10.4 M params. | Second round, only if AEC3 leaves audible leakage. Check the weights' licence. [DTLN-aec](https://github.com/breizhn/DTLN-aec) |
| Target-speaker extraction (VoiceFilter-Lite, personal VAD) | Keeps only the enrolled user's voice. | Not as a front end: it would delete a colleague sitting next to you. Possible later, opt-in, as a confidence signal for "Me". |

How to apply it (inferred):
- Run AEC **over the whole meeting in order**, with one canceller instance, reset only at real breaks (route change, resume, gap). Per-chunk processing loses the learnt room response.
- Order: **AEC on mic → Silero on both tracks → Sortformer on system (and on cleaned mic for in-room meetings)**.
- Do not run `suppress_echo`'s hard mute after AEC; it brings the double-talk loss back. Keep it only as a fallback when alignment is uncertain.
- For live AEC, the capture helper must keep each buffer's presentation timestamp and map both clocks to host time; then estimate residual delay and drift in `audio.rs`.

## 5. Recommended plan for Grain

Ranked by impact against effort. Each step has its own test so we know it helped.

| # | Change | Where | Effort | Test |
|---|---|---|---|---|
| 0 | **Build a replay test set.** Paired recordings with checked words: mic-only, remote-only, equal-level overlap, a quiet "no" during a loud remote sentence, both saying "yes", keyboard and fan noise, short replies. Routes: built-in speakers, headphones, USB mic, Bluetooth. | `docs/test-results/`, test fixtures | Low | Baseline numbers for every step below. |
| 1 | **Make text de-duplication safe.** Skip edited lines; require word order or audio evidence before deleting; keep very short lines ("yes", "ok"). | `audio.rs:256`, `asr.rs:345` | Low | Both-say-"yes" case keeps both lines. |
| 2 | **Silero speech detection on both tracks** for the skip gate and pause cuts. Lower the minimum speech length so short replies survive. Model ships as a ~1 MB download in Models. | `audio.rs` (`speech_seconds`, `find_cut`), `asr.rs` | Low | Short-reply recall up; transcribed minutes of noise per quiet hour down; no change in local word error rate. |
| 3 | **Offline AEC3 (Sonora) replaces `suppress_echo`** on the post-meeting pass. | `audio.rs`, new dependency | Medium | ≥ 30% fewer of your words lost during overlap, no more remote words labelled "Me", local-only word error rate within 1 point. Echo reduction measured on remote-only stretches. |
| 4 | **Split "Them" after the meeting** with Sortformer over the whole system track; word-level speaker assignment; "Speaker 1–4" renamable per meeting. Keep "Them" for overlap and chunk-only text. | `asr.rs` (keep word timings), db speaker field, transcript UI | Medium | DER and per-word speaker errors on 2-, 4- and 5-person calls. |
| 5 | **Capture timestamps, then live AEC.** Keep buffer timestamps in the Swift helper; fix `written` on reopened tracks; run the same AEC live behind a short buffer. | `main.swift`, `audio.rs`, `capture.rs` | Medium | 45–60 min stress run with pause, device switch and Bluetooth reconnect: lag stays bounded, live and offline transcripts match, < 1 ms DSP per 10 ms on the slowest supported Mac. |
| 6 | **Names from the meeting app** (Accessibility active-speaker for one app first, e.g. Zoom). Attach a name only after repeated agreement on clear turns. | Swift helper, `asr.rs` | Medium per app | Precision and coverage reported separately. |
| 7 | **Later:** Nemotron 3 (8 speakers, much lower DER) via Core ML or ONNX; opt-in cross-meeting voiceprints; neural AEC if AEC3 falls short. | New runtime path | High | Same test set. |

### Risks and open questions

- All CPU and accuracy figures are from upstream projects, not measured on our Macs. Step 0 fixes that.
- Sortformer's 4-speaker cap: larger calls need Nemotron 3 or embedding clustering.
- Model licences: Sortformer (NVIDIA Open Model) and Nemotron 3 (OpenMDW) need a licence review before shipping; avoid DiariZen (non-commercial) and check TEN VAD's extra terms.
- Offline at runtime: VAD and diarization models must be downloaded through Models like the speech models, never fetched while recording.
- No product we found publishes its VAD. Granola's echo filter method is undocumented; the "how Granola does echo" answer is unknown, not inferred.
