import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { COMMANDS } from "@/lib/constants.generated";
import type { LocalModelStatus } from "@/types/settings";

interface LocalModelPanelProps {
  /** Called with the model Juno will run, so the rest of Settings agrees. */
  onModelChange: (model: string) => void;
}

/**
 * The Local model provider's settings: where the server is, and which of its
 * models to run.
 *
 * Everything true about the server comes from the backend
 * (`get_local_model_status`): this only shows it. Three states besides the
 * working one, each with the one thing to do about it.
 */
export default function LocalModelPanel({ onModelChange }: LocalModelPanelProps) {
  const [status, setStatus] = useState<LocalModelStatus | null>(null);
  const [checking, setChecking] = useState(true);
  const [draft, setDraft] = useState("");
  const [dirty, setDirty] = useState(false);

  // Focus, blur, focus fires two checks and the slower one can land last, so
  // only the newest request is allowed to write.
  const latest = useRef(0);
  // The parent passes a new function every render; a ref keeps `refresh`
  // stable so the focus listener and the first check are set up once.
  const onModelChangeRef = useRef(onModelChange);
  onModelChangeRef.current = onModelChange;
  const refresh = useCallback(async () => {
    const request = ++latest.current;
    setChecking(true);
    try {
      const next = await invoke<LocalModelStatus>(COMMANDS.PROVIDERS_GET_LOCAL_MODEL_STATUS);
      if (request !== latest.current) return;
      setStatus(next);
      if (next.model) onModelChangeRef.current(next.model);
    } catch (error) {
      console.debug("Local model status unavailable:", error);
      if (request === latest.current) setStatus(null);
    } finally {
      if (request === latest.current) setChecking(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
    window.addEventListener("focus", refresh);
    return () => window.removeEventListener("focus", refresh);
  }, [refresh]);

  useEffect(() => {
    if (status && !dirty) setDraft(status.endpoint);
  }, [status, dirty]);

  const saveEndpoint = async () => {
    if (!dirty) return;
    try {
      const kept = await invoke<string>(COMMANDS.PROVIDERS_UPDATE_PROVIDER_ENDPOINT, {
        providerId: "local",
        endpoint: draft,
      });
      setDraft(kept);
    } catch (error) {
      console.debug("Could not save the endpoint:", error);
    }
    setDirty(false);
    await refresh();
  };

  const pickModel = async (model: string) => {
    try {
      await invoke(COMMANDS.PROVIDERS_UPDATE_PROVIDER_MODEL, {
        providerId: "local",
        model,
      });
      setStatus((prev) => (prev ? { ...prev, model } : prev));
      onModelChangeRef.current(model);
    } catch (error) {
      console.debug("Could not save the model:", error);
    }
  };

  const state = checking && !status ? "loading" : (status?.state ?? "unreachable");

  return (
    <div className="space-y-4">
      <div className="space-y-2">
        <label
          htmlFor="local-endpoint"
          className="text-[13px] font-medium text-foreground"
        >
          Endpoint
        </label>
        <Input
          id="local-endpoint"
          type="text"
          inputMode="url"
          autoComplete="off"
          spellCheck={false}
          className="font-mono text-xs"
          placeholder="http://localhost:1234/v1"
          value={draft}
          onChange={(e) => {
            setDraft(e.target.value);
            setDirty(true);
          }}
          onBlur={saveEndpoint}
          onKeyDown={(e) => {
            if (e.key === "Enter") e.currentTarget.blur();
          }}
        />
      </div>

      {state === "loading" && (
        <p className="text-[12px] text-muted-foreground" role="status">
          Looking for your model...
        </p>
      )}

      {state === "unreachable" && (
        <div className="rounded-md border border-border bg-muted/40 p-4" role="status">
          <p className="text-[13px] font-medium text-foreground">
            Can't reach a model at this address
          </p>
          <p className="mt-1 text-[12px] leading-snug text-muted-foreground">
            Start LM Studio, Ollama or llama.cpp and check the address above.
          </p>
          <Button
            variant="outline"
            size="sm"
            className="mt-3"
            disabled={checking}
            onClick={() => void refresh()}
          >
            {checking ? "Checking..." : "Try again"}
          </Button>
        </div>
      )}

      {state === "empty" && (
        <div className="rounded-md border border-border bg-muted/40 p-4" role="status">
          <p className="text-[13px] font-medium text-foreground">No model to run</p>
          <p className="mt-1 text-[12px] leading-snug text-muted-foreground">
            The server answered, but it has no chat model. Load one, then check again.
          </p>
          <Button
            variant="outline"
            size="sm"
            className="mt-3"
            disabled={checking}
            onClick={() => void refresh()}
          >
            {checking ? "Checking..." : "Check again"}
          </Button>
        </div>
      )}

      {state === "ready" && status && (
        <div className="space-y-2">
          <label
            htmlFor="local-model"
            className="text-[13px] font-medium text-foreground"
          >
            Model
          </label>
          <Select value={status.model} onValueChange={pickModel}>
            <SelectTrigger id="local-model" className="w-full font-mono text-xs">
              <SelectValue placeholder="Choose a model" />
            </SelectTrigger>
            <SelectContent>
              {status.models.map((id) => (
                <SelectItem key={id} value={id} className="font-mono text-xs">
                  {id}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      )}
    </div>
  );
}
