import { Button } from "@/components/ui/button";
import { Progress } from "@/components/ui/progress";
import { cn } from "@/lib/utils";
import { Check, Download, Loader2, Trash2, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useAdvancedSettings } from "../AdvancedSettingsContext";
import type { SettingSuggestion } from "../types";
import { SettingsGroup, SettingsRow } from "../ui";
import {
  DOWNLOAD_WAITING_FOR_NETWORK,
  useSttModels,
  type SttDownloadProgress,
  type SttModelInfo,
  type SttModelsController,
} from "@/hooks/useSttModels";

/**
 * Settings > Models: one list of dictation models.
 *
 * Everyone sees three rows (Fast, Balanced, Most accurate), named for what
 * they do and not for what they are: the model's own name and the engine
 * behind it are implementation, and they appear only once Advanced is on,
 * alongside the rest of the catalog as more rows in the same list. Each row
 * has exactly one action for its state: Download, a progress bar with a
 * cancel, Use, or an Active check. A trash icon appears on every downloaded
 * row, the active one included; the bundled model is never deletable. The
 * backend decides all of it: which rows exist for this Mac, which one the
 * engine is really running, what is on disk, which model takes over when the
 * active one is removed, and whether dictation has been below the Recommended
 * row long enough to say so. This file only draws that.
 *
 * A `juno://settings/models?suggest=` link can offer one tier: its row is
 * outlined and its action becomes the one primary button. Pressing it, or
 * picking any other row, ends the offer.
 */

const MB = 1024 * 1024;

function formatMb(bytes: number): string {
  return `${Math.round(bytes / MB)}`;
}

/** Flat five-pip meter, system blue, no gradients. */
function PipMeter({ label, value }: { label: string; value: number }) {
  return (
    <div className="flex items-center gap-2" aria-label={`${label} ${value} of 5`}>
      <span className="w-14 text-[11px] text-muted-foreground">{label}</span>
      <div className="flex gap-1">
        {[1, 2, 3, 4, 5].map((n) => (
          <span
            key={n}
            className={
              n <= value
                ? "h-1.5 w-4 rounded-[2px] bg-[#007AFF]"
                : "h-1.5 w-4 rounded-[2px] bg-black/10 dark:bg-white/15"
            }
          />
        ))}
      </div>
    </div>
  );
}

function engineLabel(engine: SttModelInfo["engine"]): string {
  return engine === "parakeet" ? "Parakeet" : "Whisper";
}

interface RowProps {
  model: SttModelInfo;
  stt: SttModelsController;
  /** Advanced is on, so the model's own name and its engine may be shown. */
  advanced: boolean;
  /** A link is offering this row. */
  offered: boolean;
  /** A link is offering some row, so no other button competes with it. */
  offering: boolean;
  /** The person chose a model, this one or another. */
  onPick: () => void;
}

function DownloadingAction({
  progress,
  onCancel,
}: {
  progress: SttDownloadProgress | null;
  onCancel: () => void;
}) {
  const pct = progress ? Math.min(100, Math.max(0, progress.percent)) : 0;
  const total = progress?.total_bytes ?? 0;
  return (
    <div className="flex w-44 items-center gap-2">
      <div className="min-w-0 flex-1 space-y-1">
        {progress ? (
          <Progress value={pct} className="h-1.5" aria-label="Download progress" />
        ) : (
          <Progress className="h-1.5 animate-pulse" aria-label="Starting download" />
        )}
        <p className="text-[11px] tabular-nums text-muted-foreground">
          {progress?.waiting
            ? DOWNLOAD_WAITING_FOR_NETWORK
            : progress
              ? `${Math.round(pct)}% · ${formatMb(progress.bytes_downloaded)}${
                  total > 0 ? ` of ${formatMb(total)}` : ""
                } MB`
              : "Starting…"}
        </p>
      </div>
      <Button
        size="icon-xs"
        variant="ghost"
        onClick={onCancel}
        aria-label="Cancel download"
        title="Cancel download"
      >
        <X />
      </Button>
    </div>
  );
}

function ModelRow({ model, stt, advanced, offered, offering, onPick }: RowProps) {
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [busy, setBusy] = useState<"use" | "delete" | null>(null);

  // One name per row, and the same one everywhere: the tier's outcome name
  // when it has one, the model's own name in the Advanced rows that do not.
  // Every accessible name on the row is built from it, so what a screen
  // reader says is what the screen says.
  const title = model.tier_name ?? model.name;

  const downloading = stt.progress?.model_id === model.id;
  const anotherDownloading = !!stt.progress && !downloading;
  const failed =
    stt.downloadError?.modelId === model.id && !stt.downloadError.cancelled && !model.downloaded;
  const actionError = stt.actionError?.modelId === model.id ? stt.actionError.error : null;

  // Leave the inline confirmation if the row stops being deletable underneath it.
  useEffect(() => {
    if (!model.downloaded || model.bundled || downloading) setConfirmDelete(false);
  }, [model.downloaded, model.bundled, downloading]);

  const rowRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (offered) rowRef.current?.scrollIntoView?.({ block: "nearest" });
  }, [offered]);

  const runUse = async () => {
    onPick();
    setBusy("use");
    try {
      await stt.use(model.id);
    } finally {
      setBusy(null);
    }
  };

  const runDownload = (activate: boolean) => {
    onPick();
    void stt.download(model.id, activate);
  };

  const runDelete = async () => {
    setBusy("delete");
    try {
      await stt.remove(model.id);
    } finally {
      setBusy(null);
      setConfirmDelete(false);
    }
  };

  let action: React.ReactNode;
  if (downloading) {
    action = <DownloadingAction progress={stt.progress} onCancel={stt.cancelDownload} />;
  } else if (model.active) {
    action = (
      <span
        className="flex items-center gap-1.5 text-[13px] font-medium text-[#007AFF]"
        data-testid={`active-${model.id}`}
      >
        <Check className="h-4 w-4" aria-hidden /> Active
      </span>
    );
  } else if (model.downloaded) {
    action = (
      <Button
        size="sm"
        variant={offered ? "default" : "outline"}
        onClick={runUse}
        disabled={busy !== null}
        aria-label={`Use ${title}`}
      >
        {busy === "use" ? <Loader2 className="animate-spin" aria-hidden /> : null}
        {offered ? `Use ${title}` : "Use"}
      </Button>
    );
  } else {
    const label = offered ? "Download and use" : failed ? "Try again" : "Download";
    action = (
      <Button
        size="sm"
        variant={offering && !offered ? "outline" : "default"}
        onClick={() =>
          runDownload(offered || (failed && stt.downloadError?.activate === true))
        }
        disabled={!stt.online || anotherDownloading}
        aria-label={`${label}: ${title}`}
        title={
          !stt.online
            ? "No internet connection"
            : anotherDownloading
              ? "Another download is in progress"
              : undefined
        }
      >
        <Download aria-hidden />
        {label}
      </Button>
    );
  }

  // The active row is deletable: the backend moves dictation to the best model
  // still on disk first, and `removal_activates` names it in the confirmation.
  // Refusing it is what made someone downgrade by hand to free up space, and
  // the hand-picked downgrade is what stuck (LAC-6448).
  const canDelete = model.downloaded && !model.bundled && !downloading;

  return (
    <div
      ref={rowRef}
      className={cn(
        "flex items-start justify-between gap-4 px-4 py-3",
        // The same flat blue mark Juno uses to point at a row, held for as
        // long as the offer stands.
        offered &&
          "bg-[#007AFF]/10 outline-2 -outline-offset-2 outline-solid outline-[#007AFF] dark:bg-[#0A84FF]/20 dark:outline-[#0A84FF]",
      )}
      data-testid={`model-row-${model.id}`}
      data-offered={offered || undefined}
    >
      <div className="min-w-0 space-y-1.5">
        <div className="flex flex-wrap items-center gap-x-2 gap-y-0.5">
          <span className="text-[14px] font-semibold">{title}</span>
          {model.recommended && (
            <span className="rounded-full bg-[#007AFF]/10 px-1.5 py-px text-[10px] font-medium text-[#007AFF]">
              Recommended
            </span>
          )}
        </div>
        {/* The size is the only number that changes what a person decides
            here; the model's name and the engine behind it are the kind of
            thing you look up, not the kind of thing you choose by, so they
            wait for Advanced. */}
        <p className="text-[12px] text-muted-foreground">
          {advanced ? `${model.name} · ${engineLabel(model.engine)} · ` : ""}
          {model.size_mb} MB
          {model.bundled ? " · Included" : ""}
        </p>
        <div className="space-y-1 pt-0.5">
          <PipMeter label="Speed" value={model.speed} />
          <PipMeter label="Accuracy" value={model.accuracy} />
        </div>
        {failed && (
          <p className="text-[11px] text-[#e8866a]" role="alert">
            {stt.downloadError?.error}
          </p>
        )}
        {actionError && (
          <p className="text-[11px] text-[#e8866a]" role="alert">
            {actionError}
          </p>
        )}
      </div>

      <div className="flex shrink-0 items-center gap-1.5 pt-0.5">
        {confirmDelete ? (
          <div className="flex items-center gap-1.5" role="group" aria-label={`Remove ${title}?`}>
            <span className="text-[12px] text-muted-foreground">
              {model.removal_activates
                ? `Remove? Dictation switches to ${model.removal_activates}.`
                : "Remove?"}
            </span>
            <Button
              size="sm"
              variant="destructive"
              onClick={runDelete}
              disabled={busy !== null}
              aria-label={`Confirm remove ${title}`}
            >
              Remove
            </Button>
            <Button
              size="sm"
              variant="ghost"
              onClick={() => setConfirmDelete(false)}
              disabled={busy !== null}
            >
              Keep
            </Button>
          </div>
        ) : (
          <>
            {action}
            {canDelete && (
              <Button
                size="icon-xs"
                variant="ghost"
                className="text-muted-foreground"
                onClick={() => setConfirmDelete(true)}
                aria-label={`Remove ${title}`}
                title="Remove from this Mac"
              >
                <Trash2 />
              </Button>
            )}
          </>
        )}
      </div>
    </div>
  );
}

interface ModelsSettingsProps {
  suggestion?: SettingSuggestion | null;
  /** The offer is over: taken, passed over, or already true. */
  onSuggestionDone?: () => void;
}

export default function ModelsSettings({ suggestion, onSuggestionDone }: ModelsSettingsProps) {
  const stt = useSttModels();
  const { advanced } = useAdvancedSettings();

  const models = stt.status?.models ?? [];
  const visible = advanced ? models : models.filter((m) => m.tier !== null);
  const downloadingModel = stt.progress
    ? models.find((m) => m.id === stt.progress?.model_id)
    : undefined;
  const changed = stt.lastChange?.automatic
    ? models.find((m) => m.id === stt.lastChange?.model_id)
    : undefined;
  // Rust decided both the wording and whether a day has passed; this prints
  // it. No popup and no badge: the row it points at is already in the list
  // below with its own Download button.
  const notice = stt.status?.quality_notice ?? null;
  const suggested =
    suggestion?.setting === "dictation-model"
      ? models.find((m) => m.tier === suggestion.option)
      : undefined;
  const offeredId = suggested && !suggested.active ? suggested.id : null;
  // Already in use: there is nothing to offer, now or after a later switch.
  const alreadyCurrent = suggested?.active === true;
  useEffect(() => {
    if (alreadyCurrent) onSuggestionDone?.();
  }, [alreadyCurrent, suggestion, onSuggestionDone]);

  return (
    <div className="space-y-6">
      <SettingsGroup
        title="Dictation model"
        footer="All models run on your Mac. Your voice never leaves it."
      >
        {(downloadingModel || changed || notice || !stt.online) && (
          <SettingsRow
            below={
              <div className="space-y-1 text-[12px] text-muted-foreground" role="status">
                {downloadingModel && (
                  <p className="flex items-center gap-1.5">
                    <Loader2 className="h-3 w-3 animate-spin" aria-hidden />
                    Downloading {downloadingModel.tier_name ?? downloadingModel.name}
                    {stt.progress?.activate_when_done
                      ? ". Dictation keeps working; it switches over when this lands."
                      : "."}
                  </p>
                )}
                {changed && (
                  <p className="flex items-center justify-between gap-2">
                    <span>{changed.tier_name ?? changed.name} is now active.</span>
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={stt.dismissChange}
                      className="h-6 px-2 text-[11px]"
                    >
                      OK
                    </Button>
                  </p>
                )}
                {notice && <p data-testid="model-quality-notice">{notice}</p>}
                {!stt.online && <p>No internet connection. Downloaded models still work.</p>}
              </div>
            }
          />
        )}

        {stt.loading && models.length === 0 ? (
          <SettingsRow
            below={
              <p className="flex items-center gap-1.5 text-[12px] text-muted-foreground">
                <Loader2 className="h-3 w-3 animate-spin" aria-hidden /> Checking models…
              </p>
            }
          />
        ) : (
          visible.map((model) => (
            <ModelRow
              key={model.id}
              model={model}
              stt={stt}
              advanced={advanced}
              offered={model.id === offeredId}
              offering={offeredId !== null}
              onPick={() => onSuggestionDone?.()}
            />
          ))
        )}
      </SettingsGroup>
    </div>
  );
}
