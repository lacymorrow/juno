import { lazy, Suspense, type ReactNode } from "react";
import { BrowserRouter, Route, Routes } from "react-router-dom";

import { Toaster } from "./components/ui/sonner";
import { TooltipProvider } from "./components/ui/tooltip";
import { VoiceProvider } from "./contexts/VoiceContext";
import { RecoverableBoundary } from "./components/RecoverableBoundary";
import { WindowFallback } from "./components/WindowFallback";
import { EVENTS } from "./lib/constants.generated";
// The two windows on screen at launch load with the entry: the bar, and the
// smoke it appears out of. Nothing else is parsed until a window asks for it.
// Every window used to parse the chat, settings, onboarding and every overlay
// (about 3 MB of script) before drawing anything, the bar included.
import { IntroReveal } from "./components/intro/IntroReveal";
import { BarHost } from "./components/bar/BarHost";
import { BAR_EVENTS } from "./components/bar/barEvents";

const App = lazy(() => import("./App"));
const ModularSettingsWindow = lazy(() => import("./components/settings/ModularSettingsWindow"));
const SettingsProvider = lazy(() =>
  import("./contexts/SettingsContext").then((m) => ({ default: m.SettingsProvider })),
);
const FloatingPanel = lazy(() => import("./FloatingPanel"));
const OnboardingWindow = lazy(() => import("./OnboardingWindow"));
const DesktopCursorOverlay = lazy(() => import("./components/DesktopCursorOverlay"));
const SnapWellsOverlay = lazy(() => import("./components/SnapWellsOverlay"));
const ListeningGlow = lazy(() => import("./components/ListeningGlow"));

// Diagnostic bench for the floating bar. Lazily loaded so its Tauri stand-in is
// installed only when the (unlinked) /__bar-harness route is opened directly,
// never on a normal launch.
const BarStateHarness = lazy(() => import("./bar-harness/BarStateHarness"));
// Live preview of one bar appearance, framed by the settings window's picker.
// Same stand-in layer as the harness, so it never touches a real window.
const AppearancePreview = lazy(() => import("./bar-harness/AppearancePreview"));
// Every agent-rendered component in every state, on each chat surface. Dev
// only, unlinked; the bench behind docs/plans/component-redesign-audit.md.
const ComponentGallery = lazy(() => import("./bar-harness/ComponentGallery"));
// The transcript on a scripted conversation: which controls stay live as the
// conversation moves on (LAC-9617). Dev only, unlinked.
const TranscriptPreview = lazy(() => import("./bar-harness/TranscriptPreview"));
// Every agent cursor and name tag state on one board, for QA (LAC-9902).
// Unlinked; drawn by the overlay's own component with fixed data.
const CursorPreview = lazy(() => import("./bar-harness/CursorPreview"));

/** Windows with a title bar. The rest are transparent and rest at nothing. */
const TITLED_PATHS = ["/", "/settings", "/onboarding"];

const BAR_PATHS = [
  "/app-bar",
  "/floating-bar",
  "/voice-bar",
  "/dynamic-bar",
  "/orb-bar",
  "/persona-bar",
];

/** A titled window: its own background and a way back, retried on return. */
function titled(path: string, element: ReactNode) {
  return (
    <Route
      path={path}
      element={
        // Keyed so navigating to another route never inherits a failure.
        <RecoverableBoundary key={path} surface={`window ${path}`} fallback={<WindowFallback />} resetOnFocus>
          {element}
        </RecoverableBoundary>
      }
    />
  );
}

/** A transparent window: draws nothing until the backend has something new. */
function transparent(path: string, element: ReactNode, resetOnEvents: readonly string[] = []) {
  return (
    <Route
      key={path}
      path={path}
      element={
        <RecoverableBoundary key={path} surface={`window ${path}`} resetOnEvents={resetOnEvents}>
          {element}
        </RecoverableBoundary>
      }
    />
  );
}

/** Everything a Juno window renders; which window is decided by the path. */
export function AppRoot() {
  // For a failure above the routes (a provider), where only the path says
  // whether this window may paint a background.
  const outerFallback = TITLED_PATHS.includes(window.location.pathname) ? (
    <WindowFallback />
  ) : null;

  return (
    <RecoverableBoundary surface="app root" fallback={outerFallback} resetOnFocus>
      <VoiceProvider>
        <TooltipProvider>
          <BrowserRouter>
            {/* Fallback null: every lazy window is built hidden or opens over
                nothing, and its chunk is a local file read away. */}
            <Suspense fallback={null}>
              <Routes>
                {/* Only the windows that read settings mount the provider. Its
                    loader fans out a dozen backend calls on mount; on a bar route
                    or a preview frame that was wasted work, and its failure toast
                    stacked up in whichever window happened to host it. */}
                {titled(
                  "/",
                  <SettingsProvider>
                    <App />
                  </SettingsProvider>,
                )}
                {titled(
                  "/settings",
                  <SettingsProvider>
                    <ModularSettingsWindow />
                  </SettingsProvider>,
                )}
                {titled("/onboarding", <OnboardingWindow />)}
                {BAR_PATHS.map((path) => transparent(path, <BarHost />, BAR_EVENTS))}
                {transparent("/floating-panel", <FloatingPanel />, [
                  EVENTS.SYSTEM_MOUSE_ENTERED_WINDOW,
                ])}
                {transparent("/desktop-cursor-overlay", <DesktopCursorOverlay />, [
                  EVENTS.UI_AGENT_CURSOR_UPDATE,
                ])}
                {transparent("/snap-wells-overlay", <SnapWellsOverlay />, [EVENTS.SNAP_WELLS_SHOW])}
                {transparent("/listening-overlay", <ListeningGlow />, [
                  EVENTS.ALWAYS_LISTENING_WAKE_WORD_DETECTED,
                ])}
                {transparent("/intro", <IntroReveal />)}
                {/* Has its own boundary, which tells the framing window. */}
                <Route
                  path="/__bar-preview"
                  element={
                    <Suspense fallback={null}>
                      <AppearancePreview />
                    </Suspense>
                  }
                />
                {transparent("/__component-gallery", <ComponentGallery />)}
                {transparent("/__transcript-preview", <TranscriptPreview />)}
                {transparent("/__cursor-preview", <CursorPreview />)}
                {/* Unlinked diagnostic bench; not reachable through normal UI. */}
                {transparent("/__bar-harness", <BarStateHarness />)}
              </Routes>
            </Suspense>
          </BrowserRouter>
        </TooltipProvider>
        {/* Toast notifications. Every knob lives in the Toaster wrapper so all
            windows show the same flat, collapsed stack. */}
        {/* Retried on return, and by bar events: the bar window lives as long
            as the app and may never be focused. */}
        <RecoverableBoundary surface="toasts" resetOnEvents={BAR_EVENTS} resetOnFocus>
          <Toaster />
        </RecoverableBoundary>
      </VoiceProvider>
    </RecoverableBoundary>
  );
}
