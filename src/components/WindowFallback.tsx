import { Button } from "@/components/ui/button";
import { useDragWindow } from "@/hooks/useDragWindow";
import { useChatDocumentTheme } from "@/hooks/useSystemTheme";

/**
 * What a window with a title bar shows when nothing else in it can be drawn:
 * its own background, in the person's theme, and one way to start it again.
 */
export function WindowFallback() {
  useChatDocumentTheme();
  const onDragMouseDown = useDragWindow();

  return (
    <div
      className="flex h-screen w-screen items-center justify-center bg-background"
      onMouseDown={onDragMouseDown}
    >
      <Button variant="outline" size="sm" onClick={() => window.location.reload()}>
        Reload
      </Button>
    </div>
  );
}
