# RecordingPill

RecordingPill is the floating control shown while Grain is capturing a meeting.

- Contents: the `rec` dot, the word "Recording", a mono timer, a live waveform of 7 bars (the mark's count) whose active bar is `malt`, and a stop button.
- `paper-raised` with `line` edge and `shadow-raised`: it is the one element that floats.
- The dot pulses only when the user hasn't asked for reduced motion. `gr-rec--paused` greys the dot and changes the word to "Paused".
- It never says "Bot joined" or names the meeting app: Grain records without joining.

## Dictation variant

Centre the same `gr-rec` pill in a transparent 360 × 56 window near the bottom of the screen. The pill follows Grain's appearance, floats across Spaces and leaves focus and pointer input with the current app. Announce changes through a polite status region. The shortcut and Esc handle the controls.

| State | Copy | Treatment |
|---|---|---|
| `starting` | Starting microphone… | Quiet progress indicator |
| `listening` | Listening | Recording dot and live mic `LevelBars` |
| `locked` | Listening hands-free | Keep the same dot and live mic level after release |
| `transcribing` | Transcribing on this Mac… | Quiet progress indicator |
| `empty` | No speech detected | Neutral text |
| `micError` | Microphone unavailable | Clay alert icon and text |
| `asrError` | Speech model unavailable | Clay alert icon and text |
| `held` | Your text is ready. Choose where to paste it. | Neutral text |
| `blocked` | Grain is recording a meeting | Clay alert icon and text |
| `noAccess` | Allow Accessibility for Grain in System Settings | Clay alert icon and text |
| `inserted`, `cancelled`, `idle` | — | Hide the pill |

With reduced motion, keep the listening dot and progress indicator still and omit the moving waveform. Only the listening states use the recording colour.
