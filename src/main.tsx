import React from "react";
import ReactDOM from "react-dom/client";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { DictationOverlay } from "./components/DictationOverlay";
import { MeetingPrompt } from "./components/MeetingPrompt";
import "./styles.css";

const label = getCurrentWindow().label;
if (label !== "main") document.documentElement.dataset.window = label; // transparent overlay windows
const App = React.lazy(() => import("./App"));

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    {label === "dictation" ? <DictationOverlay /> : label === "prompt" ? <MeetingPrompt overlay /> : <React.Suspense fallback={null}><App /></React.Suspense>}
  </React.StrictMode>,
);
