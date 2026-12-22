import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { CliSetupButton } from "@/components/ui/agent-actions";
import { COMMANDS } from "@/lib/constants.generated";

interface CliSignedOutRowProps {
  /** "claude" or "codex" */
  tool: string;
  /** Name shown to the person: "Claude Code", "Codex". */
  name: string;
}

/**
 * A signed-out CLI, with the way back in (LAC-10682). Display only: the state
 * is `cli_setup_status` as Rust reads it from the tool, and the button is the
 * same `CliSetupButton` the chat recovery card uses. Renders nothing for any
 * other state, so a ready or missing tool keeps the pane's existing copy.
 */
export const CliSignedOutRow = ({ tool, name }: CliSignedOutRowProps) => {
  const [signedOut, setSignedOut] = useState(false);

  useEffect(() => {
    let live = true;
    invoke<unknown>(COMMANDS.AGENT_CLI_SETUP_STATUS, { tool, fresh: false })
      .then((read) => {
        if (live) setSignedOut(read === "signed_out");
      })
      .catch(() => {
        if (live) setSignedOut(false);
      });
    return () => {
      live = false;
    };
  }, [tool]);

  if (!signedOut) return null;

  return (
    <div className="mt-3 flex items-center justify-between gap-3 border-t border-border pt-3">
      <div className="min-w-0">
        <p className="text-[13px] font-medium text-foreground">Signed out</p>
        <p className="text-[12px] leading-snug text-muted-foreground">
          {name} needs you to sign in again.
        </p>
      </div>
      <CliSetupButton tool={tool} />
    </div>
  );
};
