/// <reference types="node" />

import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import path from "path";
import { defineConfig, type UserConfig } from "vite";
import { PORTS } from "./src/lib/constants.generated";

const host: string | undefined = process.env.TAURI_DEV_HOST;

// https://vitejs.dev/config/
export default defineConfig(async (): Promise<UserConfig> => ({
	plugins: [react(), tailwindcss()],
	resolve: {
		alias: {
			"~": path.resolve(__dirname, "./"),
			"@": path.resolve(__dirname, "./src"),
		},
	},

	// Minify, and keep every `console.*` call in the shipped bundle.
	//
	// `drop_console: true` used to be here. It was added 2025-07-01, when
	// nothing read console output and stripping it was free, and it silently
	// defeated `src/lib/forwardLogs.ts` when that arrived 16 months later:
	// every window forwards its console output to Rust (`frontend_log`), so
	// ~/Library/Logs/Juno holds both halves of what happened. With the calls
	// compiled out, a shipped Juno logged nothing from the front end but
	// uncaught errors and unhandled rejections. 281 `console.error` and 34
	// `console.warn` sites left no trace, for 30 releases, and the only thing
	// that said otherwise was a comment (LAC-9328).
	//
	// Levels are filtered at runtime, in Rust, never here. A second filter at
	// build time cannot be changed on a Mac that already has the app, and a
	// release build is the only place the log is the sole witness.
	//
	// What that runtime filter actually costs, because the first version of
	// this comment overstated all three (LAC-9338):
	//
	//   - `console.debug` is not free. It is still stringified and sent over
	//     IPC on every call; Rust is where it is dropped.
	//   - Raising the level takes a target. `init_tracing` adds a global
	//     `info` directive *after* reading the environment, and
	//     `tracing-subscriber` keys directives by target rather than by
	//     level, so that `info` replaces a bare `RUST_LOG=debug` and it does
	//     nothing. `RUST_LOG=juno_lib=debug` is the form that works
	//     (LAC-9337).
	//   - A chatty page is batched; a looping one is not bounded.
	//     `forwardLogs` gathers ordinary lines for a second and caps them at
	//     `MAX_PER_FLUSH`, saying so in the log when it does, but an `error`
	//     flushes immediately, so that cap never limits an error loop: it is
	//     one IPC call per line until `file_log.rs` reaches its 64 MB daily
	//     cap, after which Rust's own lines are lost for the rest of the day.
	//
	// Keeping a line out of the log is therefore the call site's job, not this
	// file's: whatever is logged is on disk, unredacted, for a week.
	// `src/lib/logShape.ts` says what to log in place of a payload, and
	// `eslint.config.js` fails the build on the form that put MCP server
	// tokens one release away from it.
	build: {
		minify: "terser",
		terserOptions: {
			compress: {
				drop_debugger: true,
			},
		},
	},

	// Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
	//
	// 1. prevent vite from obscuring rust errors
	clearScreen: false,
	// 2. tauri expects a fixed port, fail if that port is not available
	server: {
		port: PORTS.VITE_DEV_PORT,
		strictPort: true,
		host: host || false,
		hmr: host
			? {
				protocol: "ws",
				host,
				port: PORTS.VITE_HMR_PORT,
			}
			: undefined,
		watch: {
			// 3. tell vite to ignore watching `src-tauri`, and the agent worktree /
			//    scratch dirs that live INSIDE the repo. Agents editing files in
			//    `.claude/worktrees/*`, `.paperclip/worktrees/*`, or `.cursor/*` were
			//    triggering full page reloads and tsconfig cache-clears during QA.
			//    (Vite always keeps its built-in ignores and merges these on top.)
			ignored: [
				"**/src-tauri/**",
				"**/.claude/**",
				"**/.paperclip/**",
				"**/.cursor/**",
			],
		},
	},
}));
