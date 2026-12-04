import React from "react";
import ReactDOM from "react-dom/client";

import { AppRoot } from "./AppRoot";
import { installForwardLogs } from "./lib/forwardLogs";

// Before anything renders, so a page's first lines reach Juno's log too.
installForwardLogs();

import "./styles/globals.css";
import { trackError } from "./lib/telemetry";

// Error class only: the constructor name, never the message or stack.
window.addEventListener("error", (e) => void trackError(e.error?.name ?? "Error"));
window.addEventListener("unhandledrejection", (e) => {
  void trackError(e.reason instanceof Error ? e.reason.name : "UnhandledRejection");
});

// Prevent scrollbar flash during dynamic island transitions in production.
// In dev, leave overflow visible so browser dev tools and layout inspection work normally.
if (import.meta.env.PROD) {
  document.documentElement.style.overflow = "hidden";
  document.body.style.overflow = "hidden";
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <AppRoot />
  </React.StrictMode>,
);
