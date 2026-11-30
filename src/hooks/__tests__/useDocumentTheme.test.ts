import { renderHook, waitFor, act } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  useChatDocumentTheme,
  useDocumentTheme,
} from "../useSystemTheme";

let emit: ((e: { payload: string }) => void) | undefined;
const unlisten = vi.fn();

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    theme: () => Promise.resolve("dark"),
    onThemeChanged: (handler: (e: { payload: string }) => void) => {
      emit = handler;
      return Promise.resolve(unlisten);
    },
  }),
}));

const isDark = () => document.documentElement.classList.contains("dark");

describe("useDocumentTheme", () => {
  beforeEach(() => {
    emit = undefined;
    unlisten.mockClear();
  });

  it("follows the OS appearance on <html>, live, and cleans up", async () => {
    const { unmount } = renderHook(() => useDocumentTheme());

    await waitFor(() => expect(isDark()).toBe(true));
    await waitFor(() => expect(emit).toBeDefined());

    act(() => emit!({ payload: "light" }));
    expect(isDark()).toBe(false);

    act(() => emit!({ payload: "dark" }));
    expect(isDark()).toBe(true);

    unmount();
    expect(isDark()).toBe(false);
    expect(unlisten).toHaveBeenCalled();
  });
});

describe("useChatDocumentTheme", () => {
  it("marks <html> as the chat window, which colours the title bar", async () => {
    const root = document.documentElement;
    const { unmount } = renderHook(() => useChatDocumentTheme());

    await waitFor(() => expect(isDark()).toBe(true));
    expect(root.classList.contains("chat-window")).toBe(true);

    unmount();
    expect(root.classList.contains("chat-window")).toBe(false);
  });
});
