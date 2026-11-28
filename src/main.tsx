import React from "react";
import ReactDOM from "react-dom/client";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { DictationOverlay } from "./components/DictationOverlay";
import "./styles.css";

const dictation = getCurrentWindow().label === "dictation";
if (dictation) document.documentElement.dataset.window = "dictation";
const App = React.lazy(() => import("./App"));

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    {dictation ? <DictationOverlay /> : <React.Suspense fallback={null}><App /></React.Suspense>}
  </React.StrictMode>,
);
