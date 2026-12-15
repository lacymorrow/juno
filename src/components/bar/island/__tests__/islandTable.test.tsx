import { render } from "@testing-library/react";
import { Streamdown } from "streamdown";
import { describe, expect, it } from "vitest";
import { DOT_KEYFRAMES } from "../IslandShell";

/**
 * The Island's table rules in IslandShell.tsx are selectors written against
 * Streamdown's markup (locked at 2.5.0). jsdom does no layout, so these cannot
 * see a scrollbar; they fail when an upgrade moves the markup out from under the
 * CSS, which would otherwise show only as a table that vanishes or double-scrolls.
 */
const TABLE = "| A | B |\n|---|---|\n| 1 | 2 |";

describe("island table CSS against Streamdown's markup", () => {
  it("keeps the scroller as the wrapper's last child, with the table inside it", () => {
    const { container } = render(
      <div data-surface="island">
        <Streamdown>{TABLE}</Streamdown>
      </div>,
    );
    const wrapper = container.querySelector('[data-streamdown="table-wrapper"]');
    expect(wrapper).not.toBeNull();
    const scroller = wrapper?.lastElementChild;
    expect(scroller?.tagName).toBe("DIV");
    expect(scroller?.querySelector(':scope > [data-streamdown="table"]')).not.toBeNull();
    // Every earlier child is the controls bar, which the CSS hides.
    for (const child of Array.from(wrapper?.children ?? []).slice(0, -1)) {
      expect(child.querySelector('[data-streamdown="table"]')).toBeNull();
    }
    expect(container.querySelector('[data-streamdown="table-header-cell"]')).not.toBeNull();
    expect(container.querySelector('[data-streamdown="table-cell"]')).not.toBeNull();
  });

  it("clips the scroller to one axis, so only the pane draws a vertical scrollbar", () => {
    const rule = DOT_KEYFRAMES.match(
      /\[data-streamdown="table-wrapper"\] > div:last-child \{([^}]*)\}/,
    );
    expect(rule?.[1]).toMatch(/overflow-y:\s*hidden/);
  });
});
