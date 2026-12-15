import { useEffect, useState } from "react";
import { stepLine, type TurnActivity } from "@/lib/stepActivity";

type StepTurn = Pick<TurnActivity, "runningTool" | "startedAt" | "lastThought"> &
  Partial<Pick<TurnActivity, "failedTool" | "failedAt">>;

/**
 * The bar's one line for the current step, re-read once a second while a step
 * is running (its clock) or a failure is being held. Null when there is no
 * step data, so the look says what it said before.
 */
export function useStepLine(turn: StepTurn, width?: number): string | null {
  const [now, setNow] = useState(() => Date.now());
  const ticking = !!turn.runningTool || !!turn.failedTool;
  useEffect(() => {
    if (!ticking) return;
    setNow(Date.now());
    const id = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, [ticking]);
  return stepLine(turn, ticking ? now : Date.now(), width);
}
