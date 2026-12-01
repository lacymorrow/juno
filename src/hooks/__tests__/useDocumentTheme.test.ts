import { renderHook, waitFor, act } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  useChatDocumentTheme,
  useDocumentTheme,
  useSystemTheme,
} from "../useSystemTheme";

let emit: ((e: { payload: string }) => void) | undefined;
const unlisten = vi.fn();
// Per-test overrides, to hold a Tauri call pending across an unmount.
let themeResult: (() => Promise<string>) | undefined;
let listenResult: (() => Promise<() => void>) | undefined;

vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({
    theme: () => themeResult?.() ?? Promise.resolve("dark"),
    onThemeChanged: (handler: (e: { payload: string }) => void) => {
      emit = handler;
      return listenResult?.() ?? Promise.resolve(unlisten);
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

describe("useSystemTheme, unmounted before Tauri answers", () => {
  beforeEach(() => {
    unlisten.mockClear();
  });

  afterEach(() => {
    themeResult = undefined;
    listenResult = undefined;
    vi.unstubAllGlobals();
  });

  it("removes a theme listener that registers after the unmount", async () => {
    let register!: (fn: () => void) => void;
    const listen = vi.fn(
      () => new Promise<() => void>((resolve) => (register = resolve)),
    );
    listenResult = listen;

    const { unmount } = renderHook(() => useSystemTheme());
    await waitFor(() => expect(listen).toHaveBeenCalled());
    unmount();
    expect(unlisten).not.toHaveBeenCalled();

    await act(async () => register(unlisten));
    expect(unlisten).toHaveBeenCalledTimes(1);
  });

  it("adds no media query listener when Tauri fails after the unmount", async () => {
    let fail!: (reason: Error) => void;
    themeResult = () => new Promise<string>((_, reject) => (fail = reject));
    const add = vi.fn();
    vi.stubGlobal("matchMedia", () => ({
      matches: false,
      addEventListener: add,
      removeEventListener: vi.fn(),
    }));

    const { unmount } = renderHook(() => useSystemTheme());
    unmount();

    await act(async () => fail(new Error("not under Tauri")));
    expect(add).not.toHaveBeenCalled();
  });
});
