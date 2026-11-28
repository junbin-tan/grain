import { useEffect, useState } from "react";
import { AudioLines, CalendarClock, X } from "lucide-react";
import { api, on, type DetectedMeeting } from "../lib/api";
import { IconButton, RecordButton } from "./ui";

/** The "Meeting detected" offer, inside Grain and (`overlay`) in its own floating window over other apps.
 * Nothing is recorded until Start notes is clicked. */
export function MeetingPrompt({ overlay = false }: { overlay?: boolean }) {
  const [meeting, setMeeting] = useState<DetectedMeeting | null>(null);
  useEffect(() => {
    api.detectedMeeting().then(setMeeting).catch(() => {});
    return on<DetectedMeeting | null>("meeting-detected", setMeeting);
  }, []);
  useEffect(() => {
    if (!overlay) return; // the main window applies the theme itself
    if (meeting?.theme) document.documentElement.dataset.theme = meeting.theme;
    else delete document.documentElement.dataset.theme;
  }, [overlay, meeting?.theme]);
  if (!meeting) return null;
  const Icon = meeting.app ? AudioLines : CalendarClock;
  const card = (
    <div role="status" aria-live="polite" className="pointer-events-auto flex w-full animate-rise items-center gap-3 rounded-lg border border-line bg-paper-raised py-2.5 pr-2 pl-3.5 shadow-[var(--shadow-raised)]">
      <Icon className="size-4 shrink-0 text-ink-muted" strokeWidth={1.75} aria-hidden />
      <div className="min-w-0 flex-1">
        <div className="caption truncate text-ink-muted">{meeting.app ? `Meeting detected in ${meeting.app}` : "Meeting starting on your calendar"}</div>
        <div className="body-strong truncate text-ink">{meeting.title}</div>
      </div>
      <RecordButton size="sm" onClick={() => api.respondDetectedMeeting(true)}>Start notes</RecordButton>
      <IconButton label="Dismiss" className="size-7" onClick={() => api.respondDetectedMeeting(false)}><X className="size-4" strokeWidth={1.75} /></IconButton>
    </div>
  );
  // The transparent window leaves room around the card for its shadow.
  return overlay ? <div className="flex h-full items-center p-2">{card}</div> : card;
}
