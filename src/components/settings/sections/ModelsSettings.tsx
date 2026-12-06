import { Button } from "@/components/ui/button";
import { Progress } from "@/components/ui/progress";
import { Check, Download, Loader2, Trash2, X } from "lucide-react";
import { useEffect, useState } from "react";
import { useAdvancedSettings } from "../AdvancedSettingsContext";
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
  /**
   * Called before this row's own Use or Download runs. Picking a model by hand
   * answers whatever a link was offering, so the offer goes away rather than
   * sitting there proposing something the person just declined by acting.
   */
  onPicked?: () => void;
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

function ModelRow({ model, stt, advanced, onPicked }: RowProps) {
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

  const runUse = async () => {
    onPicked?.();
    setBusy("use");
    try {
      await stt.use(model.id);
    } finally {
      setBusy(null);
    }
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
        variant="outline"
        onClick={runUse}
        disabled={busy !== null}
        aria-label={`Use ${title}`}
      >
        {busy === "use" ? <Loader2 className="animate-spin" aria-hidden /> : null}
        Use
      </Button>
    );
  } else {
    // A network that blocks Hugging Face is not a reason to take the button
    // away: pressing it is how the person says "try this network again", and
    // the backend re-probes before it fetches. One control, not a disabled
    // button plus a separate Retry somewhere else. No internet at all is
    // different: there is nothing to try until it comes back. A mirrored model
    // downloads either way.
    const blocked = stt.network === "blocked" && !model.mirrored;
    const label = failed || blocked ? "Try again" : "Download";
    action = (
      <Button
        size="sm"
        onClick={() => {
          // Asking a blocked network again downloads nothing and does not move
          // the active model, so it is not the hand-pick that answers a link's
          // offer. Retiring the offer here would take the button away after a
          // press that changed nothing, leaving no route back to the
          // suggestion but the original link.
          if (blocked) {
            void stt.retryNetwork();
            return;
          }
          onPicked?.();
          void stt.download(model.id);
        }}
        disabled={!stt.online || anotherDownloading}
        aria-label={`${label}: ${title}`}
        title={
          !stt.online
            ? "No internet connection"
            : blocked
              ? (stt.networkNote ?? undefined)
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
      className="flex items-start justify-between gap-4 px-4 py-3"
      data-testid={`model-row-${model.id}`}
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

export interface ModelsSettingsProps {
  /**
   * A tier a `juno://settings/models?suggest=<tier>` link offered, or null.
   * Rust has already checked it against the registry's allowlist, so this is
   * one of "fast" | "balanced" | "accurate" or nothing.
   */
  suggestedTier?: string | null;
  /** The offer has been answered, one way or another: stop showing it. */
  onOfferSettled?: () => void;
}

/**
 * The one row that is the `models.dictation_model` setting: which model
 * dictation is using, and the only place a link's offer appears.
 *
 * With no offer it is a summary line, which is what makes it an honest anchor
 * for `highlight` on that setting. With an offer it grows one button, and that
 * button is the only thing in this feature that writes: the link that proposed
 * it never touched a write path.
 */
function DictationModelRow({
  stt,
  offered,
  onSettled,
}: {
  stt: SttModelsController;
  /** The model a link offered, when there is something to offer. */
  offered: SttModelInfo | null;
  onSettled: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const active = stt.status?.models.find((m) => m.active);
  // The hook's own error channel, the one the model rows above already read.
  // Neither `use` nor `download` ever rejects — both turn the refusal into
  // this state — so a `catch` here would be unreachable and the only honest
  // signal is what they return.
  const refusal =
    (offered &&
      (stt.actionError?.modelId === offered.id
        ? stt.actionError.error
        : stt.downloadError?.modelId === offered.id
          ? stt.downloadError.error
          : null)) ||
    null;
  const title = offered ? (offered.tier_name ?? offered.name) : null;
  // While it is downloading, the group's notice above already says so and says
  // dictation switches over when it lands. A second button for the same thing
  // would be two ways to say one thing.
  const downloading = !!offered && stt.progress?.model_id === offered.id;

  const take = async () => {
    if (!offered) return;
    setBusy(true);
    try {
      // The window's own write path, the same one the row's Use and Download
      // buttons call. `activate: true` is what makes this one press: the
      // backend switches to the model the moment it lands (LAC-9296).
      const done = offered.downloaded
        ? await stt.use(offered.id)
        : await stt.download(offered.id, true);
      // Only a press that worked retires the offer, which is why this is not
      // in `finally`. Both calls resolve either way, so settling regardless
      // took the button away on a refusal and said nothing, leaving no route
      // back to the suggestion but the original link.
      if (done) onSettled();
    } finally {
      setBusy(false);
    }
  };

  return (
    <SettingsRow
      id="dictation-model"
      label="Dictation model"
      description={
        active ? `Using ${active.tier_name ?? active.name}.` : "Checking which model is in use…"
      }
      below={
        refusal ? (
          <p role="alert" data-testid="take-suggestion-error" className="text-xs text-destructive">
            {refusal}
          </p>
        ) : undefined
      }
    >
      {offered && !downloading ? (
        <Button
          size="sm"
          onClick={take}
          disabled={busy || (!offered.downloaded && !stt.online)}
          data-testid="take-suggestion"
          title={!offered.downloaded && !stt.online ? "No internet connection" : undefined}
        >
          {busy ? <Loader2 className="animate-spin" aria-hidden /> : null}
          {offered.downloaded ? `Use ${title}` : "Download and use"}
        </Button>
      ) : null}
    </SettingsRow>
  );
}

export default function ModelsSettings({
  suggestedTier = null,
  onOfferSettled,
}: ModelsSettingsProps = {}) {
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
  // Said once, above the list, not repeated on every row it applies to. The
  // affected rows already say it in their own way: their button reads Try
  // again. `offline` is left to the line below, which already covers it.
  const blockedNote = stt.network === "blocked" ? stt.networkNote : null;

  // What the link offered, if there is anything left to offer. A tier with no
  // row on this Mac, or one that is already what dictation uses, offers
  // nothing: the person needs no button for a thing that is already true.
  const offered =
    (suggestedTier && models.find((m) => m.tier === suggestedTier && !m.active)) || null;
  const settleOffer = onOfferSettled ?? (() => {});

  return (
    <div className="space-y-6">
      <SettingsGroup
        title="Dictation model"
        footer="All models run on your Mac. Your voice never leaves it."
      >
        {(downloadingModel || changed || notice || blockedNote || !stt.online) && (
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
                {blockedNote && <p data-testid="model-network-note">{blockedNote}</p>}
                {!stt.online && <p>No internet connection. Downloaded models still work.</p>}
              </div>
            }
          />
        )}

        <DictationModelRow stt={stt} offered={offered} onSettled={settleOffer} />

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
              onPicked={settleOffer}
            />
          ))
        )}
      </SettingsGroup>
    </div>
  );
}
