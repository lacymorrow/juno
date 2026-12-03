import React, { useCallback, useMemo, useState } from "react";
import { Check, User, Users } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import { providerUnavailableReason } from "@/lib/provider-status";
import type { ChatStatus } from "ai";
import {
  PromptInput,
  PromptInputTextarea,
  PromptInputFooter,
  PromptInputTools,
  PromptInputButton,
  PromptInputSubmit,
  type PromptInputMessage,
} from "@/components/ai-elements/prompt-input";
import {
  ModelSelector,
  ModelSelectorTrigger,
  ModelSelectorContent,
  ModelSelectorInput,
  ModelSelectorList,
  ModelSelectorGroup,
  ModelSelectorItem,
  ModelSelectorEmpty,
  ModelSelectorLogo,
  ModelSelectorName,
} from "@/components/ai-elements/model-selector";
import { useSettingsContext } from "@/contexts/SettingsContext";
import { COMMANDS } from "@/lib/constants.generated";
import { useSkillAutocomplete } from "@/hooks/useSkillAutocomplete";
import {
  SkillGhostText,
  SkillSuggestionList,
} from "@/components/SkillAutocomplete";
import { ComposerDraft } from "@/components/chat/ComposerDraft";

interface ChatInputProps {
  query: string;
  isProcessing: boolean;
  canSubmit: boolean;
  onQueryChange: (value: string) => void;
  onSubmit: (text: string, images?: string[]) => void;
  onStop: () => void;
  placeholder?: string;
}

export const ChatInput = React.memo(function ChatInput({
  query,
  isProcessing,
  canSubmit,
  onQueryChange,
  onSubmit,
  onStop,
  placeholder,
}: ChatInputProps) {
  const settings = useSettingsContext();
  const [modelSelectorOpen, setModelSelectorOpen] = useState(false);

  const chatStatus: ChatStatus = isProcessing ? "streaming" : "ready";

  const currentModelId =
    settings.formData.model || settings.providerSettings?.model || "";

  // Build a sorted provider list: active provider first, then others with models.
  // Legacy models are not offered here (Settings still lists them), except the
  // selected one, so nobody is left on a model they cannot see.
  const sortedProviders = useMemo(() => {
    const withModels = settings.providers
      .map((p) => ({
        ...p,
        model_info: (p.model_info ?? []).filter(
          (m) => !m.is_legacy || m.id === currentModelId
        ),
      }))
      .filter((p) => p.model_info.length > 0);
    const active = withModels.filter((p) => p.id === settings.activeProvider);
    const rest = withModels.filter((p) => p.id !== settings.activeProvider);
    return [...active, ...rest];
  }, [settings.providers, settings.activeProvider, currentModelId]);

  // Find the currently selected model across all providers
  const selectedModel = useMemo(() => {
    for (const provider of settings.providers) {
      const found = provider.model_info?.find((m) => m.id === currentModelId);
      if (found) return { model: found, providerId: provider.id };
    }
    return null;
  }, [settings.providers, currentModelId]);

  const modelDisplayName = selectedModel
    ? selectedModel.model.name
    : settings.isLoading
      ? "Loading..."
      : "Select model";

  const handleModelSelect = useCallback(
    async (providerId: string, modelId: string) => {
      setModelSelectorOpen(false);
      try {
        // If switching providers, change the active provider first
        if (providerId !== settings.activeProvider) {
          await settings.handleActiveProviderChange(providerId);
        }

        // Validate and set the model
        const isValid = await invoke<boolean>(
          COMMANDS.PROVIDERS_VALIDATE_PROVIDER_MODEL,
          { providerId, modelId }
        );
        if (!isValid) return;

        settings.setFormData((prev) => ({ ...prev, model: modelId }));

        await invoke(COMMANDS.PROVIDERS_UPDATE_PROVIDER_MODEL, {
          providerId,
          model: modelId,
        });
      } catch (error) {
        console.error("ChatInput: Failed to change model:", error);
        if (settings.providerSettings?.model) {
          settings.setFormData((prev) => ({
            ...prev,
            model: settings.providerSettings?.model || "",
          }));
        }
      }
    },
    [settings]
  );

  // Agent mode toggle (single <-> multi)
  const handleAgentModeToggle = useCallback(async () => {
    const newMode = settings.agentMode === "single" ? "multi" : "single";
    try {
      await settings.handleAgentModeChange(newMode);
    } catch (error) {
      console.error("ChatInput: Failed to toggle agent mode:", error);
    }
  }, [settings]);

  const handleSubmit = useCallback(
    (message: PromptInputMessage) => {
      const text = message.text.trim();
      // Images used to be collected into chips here and then dropped on the
      // floor: `message.files` was right there and never read, so pasting a
      // screenshot looked like it worked and sent nothing.
      const images = message.files
        .map((file) => file.url)
        .filter((url): url is string => typeof url === "string" && url.startsWith("data:"));
      if (!text && images.length === 0) return;
      onSubmit(text, images);
    },
    [onSubmit]
  );

  // Slash-command autocomplete: typing "/pap" ghost-completes to
  // "/paperclip" with a fuzzy-matched dropdown (Tab/Enter accepts).
  const skillAutocomplete = useSkillAutocomplete({
    value: query,
    onAccept: onQueryChange,
    enabled: !isProcessing && canSubmit,
  });

  const hasModels = sortedProviders.length > 0;

  return (
    <div className="relative">
      {skillAutocomplete.open && (
        <div className="absolute bottom-full left-0 right-0 z-50 mb-2">
          <SkillSuggestionList
            variant="chat"
            suggestions={skillAutocomplete.suggestions}
            selectedIndex={skillAutocomplete.selectedIndex}
            onSelect={skillAutocomplete.accept}
            onHighlight={skillAutocomplete.setSelectedIndex}
          />
        </div>
      )}
    <PromptInput onSubmit={handleSubmit}>
      <ComposerDraft query={query} onQueryChange={onQueryChange} />
      <PromptInputTextarea
        value={query}
        onChange={(e) => onQueryChange(e.target.value)}
        onKeyDown={skillAutocomplete.handleKeyDown}
        placeholder={
          placeholder ?? (isProcessing ? "Processing..." : "Ask anything...")
        }
        disabled={isProcessing || !canSubmit}
      />
      {/* Inline ghost completion aligned to the textarea's first line —
          rendered inside InputGroup, so only the textarea's own px-3 py-3
          metrics apply (the group border is outside inset-0). */}
      <SkillGhostText
        value={query}
        ghostText={skillAutocomplete.ghostText}
        className="px-3 py-3 text-base md:text-sm"
        ghostClassName="text-muted-foreground/50"
      />
      <PromptInputFooter>
        <PromptInputTools>
          <PromptInputButton
            tooltip={`Agent Mode: ${settings.agentMode === "multi" ? "Multi" : "Single"} (click to toggle)`}
            onClick={handleAgentModeToggle}
            disabled={isProcessing || settings.isLoading}
          >
            {settings.agentMode === "multi" ? (
              <Users className="size-3.5" />
            ) : (
              <User className="size-3.5" />
            )}
            <span className="text-[11px] text-muted-foreground/70">
              {settings.agentMode === "multi" ? "Multi" : "Single"}
            </span>
          </PromptInputButton>

        {/* Model selector: all providers, current models plus the selected one */}
        {hasModels && (
          <ModelSelector open={modelSelectorOpen} onOpenChange={setModelSelectorOpen}>
            <ModelSelectorTrigger asChild>
              <PromptInputButton tooltip="Change model" disabled={isProcessing || settings.isLoading}>
                {selectedModel && (
                  <ModelSelectorLogo provider={selectedModel.providerId} />
                )}
                <span className="max-w-[140px] truncate text-[11px] text-muted-foreground/70">{modelDisplayName}</span>
              </PromptInputButton>
            </ModelSelectorTrigger>
            <ModelSelectorContent>
              <ModelSelectorInput placeholder="Search models..." />
              <ModelSelectorList>
                <ModelSelectorEmpty>No models found.</ModelSelectorEmpty>
                {sortedProviders.map((provider) => (
                  <ModelSelectorGroup
                    key={provider.id}
                    heading={
                      <span className="flex items-center gap-1.5">
                        <ModelSelectorLogo provider={provider.id} className="size-3" />
                        {provider.name}
                        {!provider.is_available && (
                          <span className="text-[10px] text-muted-foreground/60">
                            — {providerUnavailableReason(provider)}
                          </span>
                        )}
                      </span>
                    }
                    className={!provider.is_available ? "opacity-50" : undefined}
                  >
                    {provider.model_info.map((model) => {
                      const isActive =
                        model.id === currentModelId &&
                        provider.id === settings.activeProvider;
                      return (
                        <ModelSelectorItem
                          key={`${provider.id}:${model.id}`}
                          value={`${provider.id} ${model.id} ${model.name}`}
                          onSelect={() => {
                            if (!provider.is_available) return;
                            handleModelSelect(provider.id, model.id);
                          }}
                          disabled={!provider.is_available}
                          className={!provider.is_available ? "opacity-50 cursor-not-allowed" : undefined}
                        >
                          <ModelSelectorLogo provider={provider.id} />
                          <ModelSelectorName>{model.name}</ModelSelectorName>
                          {!provider.is_available && (
                            <span className="text-xs text-muted-foreground">
                              {providerUnavailableReason(provider)}
                            </span>
                          )}
                          {provider.is_available && model.is_recommended && (
                            <span className="text-xs text-green-600">Recommended</span>
                          )}
                          {provider.is_available && model.supports_computer_use && (
                            <span className="text-xs text-blue-600">Computer Use</span>
                          )}
                          {isActive && <Check className="size-4 text-primary" />}
                        </ModelSelectorItem>
                      );
                    })}
                  </ModelSelectorGroup>
                ))}
              </ModelSelectorList>
            </ModelSelectorContent>
          </ModelSelector>
        )}
        </PromptInputTools>

        <PromptInputSubmit
          disabled={!isProcessing && (!canSubmit || !query.trim())}
          status={chatStatus}
          onStop={onStop}
          className="rounded-full"
        />
      </PromptInputFooter>
    </PromptInput>
    </div>
  );
});
