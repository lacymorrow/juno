import { useCallback, useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getVersion } from "@tauri-apps/api/app";
import { toast } from "sonner";
import { COMMANDS, EVENTS } from "@/lib/constants.generated";
import { stopTTS } from "@/lib/ttsService";
import {
  applyDictationForceReset,
  dictationStateLabel,
} from "@/lib/dictationState";
import type { ChatMessage, ResponseExportInput } from "@/types/chat";

import { AppHeader } from "@/components/AppHeader";
import DevToolsPanel from "@/components/DevToolsPanel";
import { ModalSystem } from "@/components/ModalSystem";
import { RecoverableBoundary } from "@/components/RecoverableBoundary";
import { PermissionsFlow } from "@/components/PermissionsFlow";
import { HistoryView } from "@/components/HistoryView";
import {
  ResizableHandle,
  ResizablePanel,
  ResizablePanelGroup,
} from "@/components/ui/resizable";

import { ChatContainer, ChatInput } from "@/components/chat";
import { AgentSessionSwitcher } from "@/components/AgentSessionSwitcher";
import ClickVisualizer from "@/components/ClickVisualizer";
import CommandOverlay from "@/components/CommandOverlay";
import KeyPressOverlay from "@/components/KeyPressOverlay";
// Inline tool approval handled in ChatMessageV2

// Custom hooks
import { useAppState } from "@/hooks/useAppState";
import { useConversation } from "@/hooks/useConversation";
import { useOnboardingState } from "@/hooks/useOnboardingState";
import { useBackendEvents } from "@/hooks/useBackendEvents";
import { useMenuEvents } from "@/hooks/useMenuEvents";
import { useSound } from "@/hooks/useSound";
import { useShortcutEvents } from "@/hooks/useShortcutEvents";
import { useDictationStateEvents } from "@/hooks/useDictationStateEvents";
import { useAgentSessions } from "@/hooks/useAgentSessions";
import { useEscapeStepsDown } from "@/hooks/useEscapeStepsDown";
import { useUpdater } from "@/hooks/useUpdater";
import { useChatDocumentTheme } from "@/hooks/useSystemTheme";

/**
 * One id per recurring notice. Sonner replaces a toast that reuses an id, so a
 * repeated backend event updates the card in place instead of piling up a
 * column of identical ones.
 */
const TOAST_IDS = {
  agentMode: "agent-mode",
} as const;

function App() {
  useChatDocumentTheme();

  // Initialize custom hooks
  const appState = useAppState();
  const conversation = useConversation();
  const { isOnboardingActive } = useOnboardingState();
  const { playError } = useSound();
  const agentSessions = useAgentSessions();

  const { status: updateStatus, checkNow, restart } = useUpdater();

  // Escape here is one rung down the ladder: the big chat gives the
  // conversation to the floating chat. Rust declines while anything is
  // running, because the stop key takes that press first.
  useEscapeStepsDown(() => {
    void invoke(COMMANDS.WINDOWS_ESCAPE_MAIN_WINDOW).catch((error) =>
      console.error("App: could not step down to the floating chat:", error),
    );
  });

  // Timer tracking for cleanup
  const pendingTimers = useRef<ReturnType<typeof setTimeout>[]>([]);
  useEffect(() => {
    return () => {
      for (const timer of pendingTimers.current) {
        clearTimeout(timer);
      }
    };
  }, []);

  // A past conversation was reloaded (from the History view, or after deleting
  // the active one): the backend owns the snapshot and hands it over here, so
  // the chat repopulates. Reopening a dismissed chat this way surfaces the
  // retained history the pane no longer showed.
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let mounted = true;
    void (async () => {
      const { listen } = await import("@tauri-apps/api/event");
      const fn = await listen<{ messages: ChatMessage[] }>(
        EVENTS.MESSAGES_CONVERSATION_LOADED,
        (event) => {
          if (!mounted) return;
          // Repopulate the chat with the backend's snapshot. Navigation is the
          // caller's job (the History row switches to chat itself), so this stays
          // put when the active conversation is merely cleared (e.g. deleted).
          conversation.updateConversation(event.payload?.messages ?? []);
        },
      );
      if (mounted) unlisten = fn;
      else fn();
    })();
    return () => {
      mounted = false;
      unlisten?.();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // The single submission path for every query this window originates
  // (typed input and example prompts). The backend owns everything after
  // the invoke: it emits `user-message-submitted` (which appends the message
  // and switches this window to processing), drives the floating bar, and
  // runs the agent. Voice, the bar, and agent-rendered components enter the
  // same pipeline, so every source behaves identically.
  const handleSubmit = useCallback(
    async (text: string, images?: string[]) => {
      const query = text.trim();
      // An image on its own is a message: "what is this?".
      const hasImages = Boolean(images && images.length > 0);
      if (!appState.canSubmit || (!query && !hasImages)) return;

      console.log("🚀 Submitting query:", query);
      conversation.setQuery("");

      try {
        await invoke(COMMANDS.AGENT_DISPATCH_QUERY, {
          query,
          images: hasImages ? images : null,
        });
      } catch (error) {
        console.error("❌ Failed to submit query:", error);
        // The reason goes to the console; the person gets one plain line.
        conversation.addSystemMessage("That didn't go through. Try again.");
        playError();
      }
    },
    [
      appState.canSubmit,
      conversation.setQuery,
      conversation.addSystemMessage,
      playError,
    ],
  );

  // Enhanced stop handler — called directly by PromptInputSubmit onStop
  const handleStop = useCallback(async () => {
    console.log("🛑 Stop requested by user");

    try {
      // Speech is an `afplay` child process owned by Rust, so silencing it is a
      // separate command from tearing down the run.
      await stopTTS((msg, level) =>
        console.log(`[Stop-${level || "info"}] ${msg}`),
      );
      await invoke(COMMANDS.AGENT_STOP_ALL_OPERATIONS);
      console.log("✅ All operations stopped successfully");
      conversation.addSystemMessage("🛑 All operations stopped by user");
    } catch (error) {
      console.error("❌ Error stopping operations:", error);
      // Nothing to tell the person: the stop is retried by pressing it again.
    }
  }, [conversation.addSystemMessage]);

  // "Check for Updates" from the menu. The backend owns the whole flow, so
  // this only starts it; what happens next arrives on the status event and is
  // announced below. Settings -> Updates is the durable surface.
  const handleUpdateCheck = useCallback(async () => {
    if (updateStatus?.stage === "checking" || updateStatus?.stage === "downloading") {
      return;
    }
    try {
      await checkNow();
    } catch (error) {
      console.error("❌ Error checking for updates:", error);
      toast.error("Couldn't check for updates right now. Juno will try again later.");
    }
  }, [checkNow, updateStatus?.stage]);

  // Announce the end of an update once per version. The check itself is
  // silent: it runs on a timer, and a toast every six hours saying nothing
  // happened is noise. Only a finished install and a failure are worth a word.
  const announcedUpdateRef = useRef<string | null>(null);
  useEffect(() => {
    if (!updateStatus) return;
    if (updateStatus.stage === "readyToRestart") {
      const version = updateStatus.availableVersion ?? "A new version";
      if (announcedUpdateRef.current === version) return;
      announcedUpdateRef.current = version;
      toast.success(`Juno ${version} is ready`, {
        description: "It runs the next time Juno starts.",
        action: {
          label: "Restart",
          onClick: () => {
            void restart().catch((error) => {
              console.error("❌ Restart after update failed:", error);
              toast.error("Couldn't restart. Quit Juno and open it again.");
            });
          },
        },
      });
    }
  }, [updateStatus, restart]);

  // Backend events integration
  useBackendEvents({
    addSystemMessage: conversation.addSystemMessage,
    addAssistantMessage: conversation.addAssistantMessage,
    setConversationWithPruning: conversation.setConversationWithPruning,
    setIsProcessing: appState.setIsProcessing,
    setServerStatus: appState.setServerStatus,
  });

  // Menu events integration
  // "New Chat" rotates the backend conversation id (finalizing the previous one
  // in history) and clears this window's view. Routing through the backend fixes
  // the old behavior where a new chat left the backend conversation intact.
  const handleNewChat = useCallback(() => {
    invoke(COMMANDS.CONVERSATIONS_NEW_CONVERSATION).catch((err) =>
      console.error("Failed to start new conversation:", err),
    );
    conversation.startNewChat();
  }, [conversation.startNewChat]);

  useMenuEvents({
    setCurrentView: appState.setCurrentView,
    setIsDevPanelOpen: appState.setIsDevPanelOpen,
    setActiveModal: appState.setActiveModal,
    setFeedbackData: appState.setFeedbackData,
    startNewChat: handleNewChat,
    addSystemMessage: conversation.addSystemMessage,
    handleUpdateCheck,
  });

  // Shortcut events integration.
  //
  // The handlers below take no dependency on `appState` itself: `useAppState`
  // hands back a fresh object every render, and `useShortcutEvents` keys its
  // Tauri subscription on the handler identity, so depending on it tears the
  // listener down and re-registers it on every render. Setters are stable, and
  // the current agent-mode flag is read from a ref.
  const { setIsAgentModeActive, setDictationState, setIsDictationActive } =
    appState;
  const isAgentModeActiveRef = useRef(false);

  useShortcutEvents({
    onAgentModeShortcut: useCallback(
      (payload: any) => {
        console.log(
          `Agent mode shortcut event received: state=${payload.state}, test_mode=${payload.test_mode}`,
        );
        if (payload.state === "pressed" && !payload.test_mode) {
          // The press edge can arrive more than once for a single key gesture:
          // the backend emits one event per enabled trigger bound to the combo,
          // and macOS repeats the key while it is held. Treat activation as
          // idempotent so a held key does not narrate itself, and give the toast
          // a fixed id so any repeat that slips through replaces the card rather
          // than stacking another one.
          if (isAgentModeActiveRef.current) return;
          isAgentModeActiveRef.current = true;
          setIsAgentModeActive(true);
          toast.info("Agent mode activated", { id: TOAST_IDS.agentMode });
        } else if (payload.state === "released") {
          isAgentModeActiveRef.current = false;
          setIsAgentModeActive(false);
        }
      },
      [setIsAgentModeActive],
    ),
    onDictationInputShortcut: useCallback((payload: any) => {
      console.log(
        `Dictation input shortcut event received: state=${payload.state}, test_mode=${payload.test_mode}`,
      );
      if (payload.state === "pressed" && !payload.test_mode) {
        // Don't toggle local state - the backend will handle it and emit events
        // The frontend will update based on those events
      } else if (payload.state === "released") {
        // For hold mode - handled by backend
      }
    }, []),
  });

  // Dictation state events integration
  useDictationStateEvents({
    onStateChanged: useCallback(
      (event: any) => {
        console.log("Dictation state changed:", event);
        // Whether dictation is on is `dictation-active`'s to say (below);
        // this only records the state for display.
        setDictationState(dictationStateLabel(event.new_state));
      },
      [setDictationState],
    ),
    // Every coordinated stop (Escape, the Stop button) resets dictation,
    // dictating or not. Routine, so it is logged and never shown.
    onForceReset: useCallback(
      (reason: any) => {
        applyDictationForceReset(reason, {
          setDictationState,
          setIsDictationActive,
        });
      },
      [setDictationState, setIsDictationActive],
    ),
    onInputChanged: useCallback((state: any) => {
      console.log("Dictation input state changed:", state);
      // Update input state tracking - could be used for visual feedback
    }, []),
  });

  // Load app metadata on startup
  useEffect(() => {
    const initializeApp = async () => {
      try {
        // Load app version
        const version = await getVersion();
        appState.setAppVersion(version);

        // Load keyboard shortcuts
        const shortcuts = (await invoke(COMMANDS.SHORTCUTS_GET_KEYBOARD_SHORTCUTS)) as {
          agent_mode: string;
          dictation_input: string;
          stop_current_task: string;
          open_settings: string;
        };
        appState.setKeyboardShortcuts(shortcuts);

        // Initialize cloud connector event listeners (but don't start connection yet)
        // The connection will be started when user clicks "Start Connector" in settings
        console.log("🌐 Cloud connector event listeners initialized");

        console.log(`🚀 Juno AI v${version} initialized`);
      } catch (error) {
        console.error("❌ Failed to initialize app:", error);
      }
    };

    initializeApp();
  }, [appState.setAppVersion, appState.setKeyboardShortcuts]);

  // Listen for dictation-active events from backend
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let mounted = true;
    let currentDictationState = false;
    let lastToastTime = 0;
    const MIN_TOAST_INTERVAL = 1000;

    const setupListener = async () => {
      try {
        const { listen } = await import("@tauri-apps/api/event");
        const fn = await listen(EVENTS.DICTATION_ACTIVE, (event) => {
          if (!mounted) return;
          const isActive = event.payload as boolean;
          console.log("Dictation active event from backend:", isActive);

          appState.setIsDictationActive(isActive);

          const now = Date.now();
          if (
            currentDictationState !== isActive &&
            now - lastToastTime > MIN_TOAST_INTERVAL
          ) {
            currentDictationState = isActive;
            lastToastTime = now;

            const toastId = `dictation-${isActive ? "on" : "off"}`;
            toast.dismiss("dictation-on");
            toast.dismiss("dictation-off");
            toast.info(
              isActive
                ? "Dictation mode activated"
                : "Dictation mode deactivated",
              { id: toastId, duration: 2000 },
            );
          }

          if (!isActive) {
            appState.setDictationState("idle");
          }
        });
        if (mounted) {
          unlisten = fn;
        } else {
          fn();
        }
      } catch (error) {
        console.error("Failed to setup dictation listener:", error);
      }
    };

    setupListener();

    return () => {
      mounted = false;
      unlisten?.();
      toast.dismiss("dictation-on");
      toast.dismiss("dictation-off");
    };
  }, [appState.setIsDictationActive, appState.setDictationState]);

  // Note: Keyboard shortcuts are handled entirely by the Rust backend.
  // Frontend never handles keyboard events for business logic - keeps UI truly "dumb"
  //
  // Escape (the stop key) is observed by a passive NSEvent monitor in Rust
  // (src-tauri/src/platform/stop_key_monitor.rs) that is installed only while
  // there is something to stop. It never consumes the key, so this webview and
  // every other app still receive Escape as usual.
  // 1. Escape pressed → Backend stop coordinator stops all operations
  // 2. Backend emits events → Frontend receives and stops audio/UI
  // 3. No frontend state checks needed - escape universally stops everything

  // Example prompt selection. A click must always land: the prompt is dropped
  // into the input first (the user sees their words land), then submitted
  // through the same path as typed input when we can. The buttons are disabled
  // while the backend is connecting, but if it is in error the text waits in
  // the input instead of being silently dropped.
  const handleExamplePromptSelect = useCallback(
    (prompt: string) => {
      const trimmedPrompt = prompt.trim();
      if (!trimmedPrompt) return;

      conversation.setQuery(trimmedPrompt);

      if (!appState.canSubmit) return;

      console.log("🚀 Auto-submitting example prompt:", trimmedPrompt);
      pendingTimers.current.push(
        setTimeout(() => {
          void handleSubmit(trimmedPrompt);
        }, 100),
      );
    },
    [appState.canSubmit, conversation.setQuery, handleSubmit],
  );

  // Copy response handler
  const handleCopyResponse = useCallback(
    (response: ResponseExportInput, messageIndex: number) => {
      conversation.handleCopyResponse(
        response,
        messageIndex,
        appState.setCopiedMessageId,
      );
    },
    [conversation.handleCopyResponse, appState.setCopiedMessageId],
  );

  // Inline tool approval handler — updates message approval_state in conversation
  const handleApprovalUpdate = useCallback(
    (toolId: string, state: "approved" | "denied") => {
      conversation.setConversationWithPruning((prev) =>
        prev.map((msg) =>
          msg.tool_id === toolId ? { ...msg, approval_state: state } : msg,
        ),
      );
    },
    [conversation.setConversationWithPruning],
  );

  const handleContinuationUpdate = useCallback(
    (requestId: string, state: "stopped" | "continued") => {
      conversation.setConversationWithPruning((prev) =>
        prev.map((msg) =>
          msg.continuation_request_id === requestId
            ? { ...msg, continuation_state: state }
            : msg,
        ),
      );
    },
    [conversation.setConversationWithPruning],
  );

  // Render main UI
  return (
    <div className="flex flex-col h-screen bg-background overflow-hidden antialiased">
      {/* Header - Fixed to include required props for model/agent selection */}
      <RecoverableBoundary surface="header" resetKeys={[appState.currentView, appState.serverStatus]}>
        <AppHeader
          currentView={appState.currentView}
          onViewChange={appState.setCurrentView}
          onToggleDevPanel={appState.toggleDevPanel}
          serverStatus={appState.serverStatus}
          isProcessing={appState.isProcessing}
          isDevPanelOpen={appState.isDevPanelOpen}
          onNewChat={handleNewChat}
        />
      </RecoverableBoundary>

      {/* Main Content */}
      <div className="flex-1 min-h-0">
        <ResizablePanelGroup direction="horizontal">
          {/* Primary Content Panel */}
          <ResizablePanel defaultSize={appState.isDevPanelOpen ? 70 : 100}>
            <div className="flex flex-col h-full">
              {/* Content Area */}
              <div className="flex-1 min-h-0 px-0 pt-0 pb-4">
                <RecoverableBoundary
                  key={appState.currentView}
                  surface={`view ${appState.currentView}`}
                  resetKeys={[conversation.conversation]}
                >
                  {appState.currentView === "chat" && (
                    <div className="flex flex-col h-full">
                      <ChatContainer
                        conversation={conversation.conversation}
                        copiedMessageId={appState.copiedMessageId}
                        onCopyResponse={handleCopyResponse}
                        onShareResponse={conversation.handleShareResponse}
                        onExamplePromptSelect={handleExamplePromptSelect}
                        backendStatus={appState.serverStatus}
                        onApprovalUpdate={handleApprovalUpdate}
                        onContinuationUpdate={handleContinuationUpdate}
                      />

                      <AgentSessionSwitcher
                        sessions={agentSessions.sessions}
                        onFocus={agentSessions.focusSession}
                        onCancel={agentSessions.cancelSession}
                      />

                      <div className="px-3">
                        <ChatInput
                          query={conversation.query}
                          isProcessing={appState.isProcessing}
                          canSubmit={appState.canSubmit && !isOnboardingActive}
                          onQueryChange={conversation.setQuery}
                          onSubmit={handleSubmit}
                          onStop={handleStop}
                          placeholder={isOnboardingActive ? "Use the buttons above to proceed through setup…" : undefined}
                        />
                      </div>
                    </div>
                  )}

                  {appState.currentView === "permissions" && (
                    <div className="h-full overflow-y-auto px-4 pt-4">
                      <PermissionsFlow />
                    </div>
                  )}

                  {appState.currentView === "history" && (
                    <HistoryView
                      onLoad={(id) => {
                        invoke(COMMANDS.CONVERSATIONS_LOAD_CONVERSATION, { id }).catch((err) =>
                          console.error("Failed to load conversation:", err),
                        );
                        appState.setCurrentView("chat");
                      }}
                    />
                  )}
                </RecoverableBoundary>
              </div>
            </div>
          </ResizablePanel>

          {/* Dev Tools Panel */}
          {appState.isDevPanelOpen && (
            <>
              <ResizableHandle />
              <ResizablePanel defaultSize={42} minSize={25} maxSize={70}>
                <RecoverableBoundary surface="developer panel" resetOnFocus>
                  <DevToolsPanel />
                </RecoverableBoundary>
              </ResizablePanel>
            </>
          )}
        </ResizablePanelGroup>
      </div>

      {/* Overlays */}
      <RecoverableBoundary surface="overlays" resetKeys={[conversation.conversation]}>
        <ClickVisualizer />
        <CommandOverlay />
        <KeyPressOverlay />
      </RecoverableBoundary>
      {/* Inline tool approval is now handled in ChatMessageV2 */}

      {/* Modal System - Fixed to match expected props */}
      {/* A dialog that cannot draw is closed, so asking for it again is a
          change that retries it. */}
      <RecoverableBoundary
        surface="dialogs"
        resetKeys={[appState.activeModal]}
        onGiveUp={() => appState.setActiveModal(null)}
      >
        <ModalSystem
          activeModal={appState.activeModal}
          onClose={() => appState.setActiveModal(null)}
          feedbackData={appState.feedbackData}
          onFeedbackDataChange={appState.handleFeedbackDataChange}
          conversation={conversation.conversation}
          isExporting={false}
          isImporting={false}
          keyboardShortcuts={appState.keyboardShortcuts}
          onUpdateConversation={conversation.updateConversation}
          onAddSystemMessage={conversation.addSystemMessage}
        />
      </RecoverableBoundary>
    </div>
  );
}

export default App;
