import { useState, useCallback } from "react";
import type { AppView } from "@/components/AppHeader";

export interface AppState {
    // View management
    currentView: AppView;
    isDevPanelOpen: boolean;

    // Processing state
    isProcessing: boolean;
    serverStatus: "connected" | "error" | "connecting";

    // Which assistant message just got copied (its button shows a check)
    copiedMessageId: string | null;

    // Voice/Agent state
    isAgentModeActive: boolean;
    isDictationActive: boolean;
    dictationState: string;

    // App metadata
    appVersion: string | null;
}

export function useAppState() {
    const [currentView, setCurrentView] = useState<AppView>("chat");
    const [isDevPanelOpen, setIsDevPanelOpen] = useState(false);
    const [isProcessing, setIsProcessing] = useState(false);
    const [serverStatus, setServerStatus] = useState<"connected" | "error" | "connecting">("connecting");

    // Copy feedback state (the reset timer lives in useConversation)
    const [copiedMessageId, setCopiedMessageId] = useState<string | null>(null);

    // Voice/Agent state
    const [isAgentModeActive, setIsAgentModeActive] = useState(false);
    const [isDictationActive, setIsDictationActive] = useState(false);
    const [dictationState, setDictationState] = useState("idle");

    // App metadata
    const [appVersion, setAppVersion] = useState<string | null>(null);

    // Derived state
    // A message sent while Juno works is queued by Rust, so a turn in
    // progress does not block the box.
    const canSubmit = serverStatus === "connected";

    // Action creators
    const toggleDevPanel = useCallback(() => {
        setIsDevPanelOpen(prev => !prev);
    }, []);

    return {
        // State
        currentView,
        isDevPanelOpen,
        isProcessing,
        serverStatus,
        copiedMessageId,
        isAgentModeActive,
        isDictationActive,
        dictationState,
        appVersion,
        canSubmit,

        // Actions
        setCurrentView,
        setIsDevPanelOpen,
        toggleDevPanel,
        setIsProcessing,
        setServerStatus,
        setCopiedMessageId,
        setIsAgentModeActive,
        setIsDictationActive,
        setDictationState,
        setAppVersion,
    };
}
