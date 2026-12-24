import OnboardingFlow from "@/components/onboarding/Onboarding";
import { invoke } from "@tauri-apps/api/core";
import { Window } from "@tauri-apps/api/window";
import { useEffect, useRef, useState } from "react";
import { COMMANDS, WINDOW_LABELS, EVENTS } from "@/lib/constants.generated";
import { getPermissionsStatus } from "@/lib/permissions-service";

export default function OnboardingWindow() {
  console.log("OnboardingWindow: Component rendering/re-rendering");

  const [permissionsGranted, setPermissionsGranted] = useState(false);
  const [permissionsChecked, setPermissionsChecked] = useState(false);
  const [isDevelopmentMode, setIsDevelopmentMode] = useState(false);

  console.log(
    "OnboardingWindow: State - permissionsGranted:",
    permissionsGranted,
    "permissionsChecked:",
    permissionsChecked,
    "isDevelopmentMode:",
    isDevelopmentMode
  );

  // Detect system color scheme and apply dark class
  useEffect(() => {
    const mediaQuery = window.matchMedia("(prefers-color-scheme: dark)");
    const applyTheme = (dark: boolean) => {
      document.documentElement.classList.toggle("dark", dark);
    };
    applyTheme(mediaQuery.matches);
    const handler = (e: MediaQueryListEvent) => applyTheme(e.matches);
    mediaQuery.addEventListener("change", handler);
    return () => mediaQuery.removeEventListener("change", handler);
  }, []);

  // Deferred cleanup timer ref — shared across StrictMode mount/unmount cycles.
  const cleanupTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  // Clear onboarding active state when this window is destroyed.
  // The backend sets active=true before opening this window, so no mount-time call is needed.
  // The deferred setTimeout(0) lets React StrictMode's synchronous remount cancel the cleanup
  // before it fires, preventing a false→true flap on every startup in development.
  useEffect(() => {
    if (cleanupTimerRef.current !== null) {
      clearTimeout(cleanupTimerRef.current);
      cleanupTimerRef.current = null;
    }

    return () => {
      cleanupTimerRef.current = setTimeout(() => {
        cleanupTimerRef.current = null;
        invoke(COMMANDS.ONBOARDING_SET_ONBOARDING_ACTIVE, { active: false }).catch((e) =>
          console.warn("Failed to clear onboarding active:", e)
        );
      }, 0);
    };
  }, []);

  // Check permissions and onboarding info on mount
  useEffect(() => {
    const checkInitialData = async () => {
      try {
        console.log("OnboardingWindow: Starting permission check...");

        // Check permissions using centralized service - prevents duplicate calls
        const permissionsResult = await getPermissionsStatus();

        console.log("OnboardingWindow: Permissions result:", permissionsResult);
        setPermissionsGranted(permissionsResult.all_granted);

        // Get onboarding info including development mode status
        const onboardingInfo = await invoke<any>(COMMANDS.ONBOARDING_GET_ONBOARDING_INFO);
        console.log("OnboardingWindow: Onboarding info:", onboardingInfo);
        setIsDevelopmentMode(onboardingInfo?.is_development_mode || false);

        console.log("OnboardingWindow: Setting permissions checked to true");
        setPermissionsChecked(true);
      } catch (error) {
        console.error("OnboardingWindow: Error checking initial data:", error);
        console.error(
          "OnboardingWindow: Error details:",
          JSON.stringify(error, null, 2)
        );
        setPermissionsChecked(true);
      }
    };

    checkInitialData();
  }, []);

  // Stop the backend listening for the globe key before this window goes away.
  //
  // The last setup screen asks it to listen so a press can be read as "use
  // this key". Closing the window destroys the webview, so an unmount cleanup
  // is racing its own teardown: if the request is never withdrawn, the monitor
  // keeps swallowing Fn as a key being chosen and the key does nothing for the
  // rest of the run. Awaited here, where the window is still alive.
  const stopListeningForGlobeKey = async () => {
    try {
      await invoke(COMMANDS.TRIGGERS_SET_TRIGGER_CAPTURE, { active: false });
    } catch (error) {
      console.warn("Failed to stop listening for the globe key:", error);
    }
  };

  const handleOnboardingComplete = async (options?: { close?: boolean }) => {
    const close = options?.close ?? true;
    await stopListeningForGlobeKey();
    try {
      // Use backend command to mark onboarding as completed
      await invoke(COMMANDS.ONBOARDING_COMPLETE_ONBOARDING);
      console.log("Onboarding completed via backend");

      // Notify main window of completion
      const mainWindow = await Window.getByLabel(WINDOW_LABELS.MAIN);
      if (mainWindow) {
        await mainWindow.emit(EVENTS.ONBOARDING_COMPLETE, {});
      }

      // Close the onboarding window via backend
      if (close) await invoke(COMMANDS.ONBOARDING_CLOSE_ONBOARDING_WINDOW);
    } catch (error) {
      console.error("Error completing onboarding:", error);
      // Try to close anyway
      if (!close) return;
      try {
        await invoke(COMMANDS.ONBOARDING_CLOSE_ONBOARDING_WINDOW);
      } catch (closeError) {
        console.error("Error closing onboarding window:", closeError);
      }
    }
  };

  const handleOnboardingSkip = async () => {
    await stopListeningForGlobeKey();
    try {
      // Use backend command to skip onboarding (still marks as completed)
      await invoke(COMMANDS.ONBOARDING_SKIP_ONBOARDING);
      console.log("Onboarding skipped via backend");

      // Notify main window that onboarding was skipped
      const mainWindow = await Window.getByLabel(WINDOW_LABELS.MAIN);
      if (mainWindow) {
        await mainWindow.emit(EVENTS.ONBOARDING_SKIPPED, {});
      }

      // Close the onboarding window via backend
      await invoke(COMMANDS.ONBOARDING_CLOSE_ONBOARDING_WINDOW);
    } catch (error) {
      console.error("Error skipping onboarding:", error);
      // Try to close anyway
      try {
        await invoke(COMMANDS.ONBOARDING_CLOSE_ONBOARDING_WINDOW);
      } catch (closeError) {
        console.error("Error closing onboarding window:", closeError);
      }
    }
  };

  console.log(
    "OnboardingWindow: About to render, permissionsChecked:",
    permissionsChecked
  );

  if (!permissionsChecked) {
    console.log("OnboardingWindow: Rendering loading state");
    return (
      <div className="min-h-screen bg-background flex items-center justify-center">
        <div className="text-center">
          <div className="w-8 h-8 border-2 border-primary border-t-transparent rounded-full animate-spin mx-auto mb-4"></div>
          <p className="text-muted-foreground">Loading...</p>
        </div>
      </div>
    );
  }

  console.log("OnboardingWindow: Rendering OnboardingFlow component");
  return (
    <OnboardingFlow
      onComplete={handleOnboardingComplete}
      onSkip={handleOnboardingSkip}
      permissionsAlreadyGranted={permissionsGranted}
      isDevelopmentMode={isDevelopmentMode}
    />
  );
}
