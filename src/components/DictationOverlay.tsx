import { useEffect, useState } from "react";
import { CircleAlert } from "lucide-react";
import { on, type DictationEvent, type DictationState } from "../lib/api";
import { LevelBars, Spinner } from "./ui";

const copy: Record<DictationState, string | null> = {
  starting: "Starting microphone…",
  listening: "Listening",
  locked: "Listening hands-free",
  transcribing: "Transcribing on this Mac…",
  empty: "No speech detected",
  micError: "Microphone unavailable",
  asrError: "Speech model unavailable",
  held: "Your text is ready. Choose where to paste it.",
  blocked: "Grain is recording a meeting",
  noAccess: "Allow Accessibility for Grain in System Settings",
  inserted: null,
  cancelled: null,
  idle: null,
};

export function DictationOverlay() {
  const [state, setState] = useState<DictationState>("idle");
  const [level, setLevel] = useState(0);
  useEffect(() => {
    const offState = on<DictationEvent>("dictation", ({ state, theme }) => {
      if (theme) document.documentElement.dataset.theme = theme;
      else delete document.documentElement.dataset.theme;
      if (state === "starting") setLevel(0);
      setState(state);
    });
    const offLevel = on<{ level: number }>("dictation-level", ({ level }) => setLevel(level));
    return () => { offState(); offLevel(); };
  }, []);

  const listening = state === "listening" || state === "locked";
  const error = state === "micError" || state === "asrError" || state === "noAccess" || state === "blocked";
  return (
    <div role="status" aria-live="polite" className="grid h-full place-items-center px-2">
      {copy[state] && (
        <div className={`gr-rec max-w-full gap-2 px-4 ${error ? "text-clay" : ""}`}>
          {listening && <span className="gr-rec__dot shrink-0" aria-hidden />}
          {error && <CircleAlert className="size-4 shrink-0" strokeWidth={1.75} aria-hidden />}
          {(state === "starting" || state === "transcribing") && <Spinner className="shrink-0 stroke-[1.75] motion-reduce:animate-none" />}
          <span className="caption text-center">{copy[state]}</span>
          {listening && <LevelBars level={level} className="motion-reduce:hidden" />}
        </div>
      )}
    </div>
  );
}
