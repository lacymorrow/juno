import { existsSync } from "node:fs";
import path from "node:path";

import { minify, type MinifyOptions } from "terser";
import { loadConfigFromFile } from "vite";
import { describe, expect, it } from "vitest";

/**
 * `forwardLogs` has nothing to forward unless the shipped bundle still
 * contains the `console.*` calls.
 *
 * `drop_console: true` sat in the Vite config and compiled every one of them
 * out, so a released Juno wrote nothing from the front end into
 * ~/Library/Logs/Juno but uncaught errors and unhandled rejections. 281
 * `console.error` sites left no trace and nothing failed: the config said
 * plainly what it stripped, `forwardLogs` said plainly what it forwarded, and
 * no one place said the two were in conflict (LAC-9328).
 *
  * These run the real `terserOptions` from `vite.config.ts` over a snippet, so
  * the assertions cannot drift from what the build actually does.
  *
  * They cover `build.minify` and `build.terserOptions`, and nothing else.
  * Terser is not the only way to delete a `console.*` call, and the others
  * are invisible here: with
  * `build.rolldownOptions.treeshake.manualPureFunctions: ["console.log"]`
  * added, `vite build` drops the calls from `dist` and every test below
  * still passes (measured, LAC-9338). The same goes for an esbuild switch,
  * which ignores `terserOptions` and has its own `drop`. So this is a gate on
  * the setting that caused LAC-9328, not on the property that a shipped
  * bundle still contains its `console.*` calls; grepping `dist/assets` for a
  * known log string is what would gate that.
 */

const LEVELS = ["error", "warn", "info", "log", "debug"] as const;

const callSite = (level: string) =>
	`function f(e) { console.${level}("KEPT_MESSAGE_${level}", e); }\nwindow.f = f;`;

// Vitest's root is the project root, so this is where the config lives.
const CONFIG_FILE = path.resolve(process.cwd(), "vite.config.ts");

let cached: Promise<{ minify?: unknown; terserOptions?: MinifyOptions }> | null = null;

/**
 * The production build's own settings, loaded from `vite.config.ts` the way
 * Vite loads it. Read off the file rather than imported, because `src/` and
 * the config live in different TypeScript projects (`tsconfig.node.json`), and
 * because this way nothing can diverge from what the build reads.
 */
function productionBuild() {
	if (!existsSync(CONFIG_FILE)) {
		throw new Error(`no vite.config.ts at ${CONFIG_FILE}; run vitest from the project root`);
	}
	cached ??= loadConfigFromFile({ command: "build", mode: "production" }, CONFIG_FILE).then(
		(loaded) => {
			if (!loaded) throw new Error(`vite.config.ts did not load from ${CONFIG_FILE}`);
			return loaded.config.build ?? {};
		},
	);
	return cached;
}

async function run(code: string, options: MinifyOptions) {
	const out = await minify(code, options);
	if (typeof out.code !== "string") throw new Error("terser returned no code");
	return out.code;
}

describe("the production build keeps what forwardLogs forwards", () => {
	it("is still minified by terser, so terserOptions is the setting that governs", async () => {
		// This is also what proves the config was read at all: every assertion
		// below is vacuous if `productionBuild()` hands back an empty object.
		// An esbuild switch is a real way to reintroduce LAC-9328, because
		// esbuild ignores terserOptions and has its own `drop` option.
		// Re-point these tests if the minifier ever changes.
		expect((await productionBuild()).minify).toBe("terser");
	});

	it.each(LEVELS)("keeps console.%s calls and their messages", async (level) => {
		const { terserOptions } = await productionBuild();
		const code = await run(callSite(level), terserOptions ?? {});
		expect(code).toContain(`console.${level}`);
		expect(code).toContain(`KEPT_MESSAGE_${level}`);
	});

	it("could still catch console dropping if it came back", async () => {
		// The negative control, and the reason the assertions above mean
		// something. Dropping is terser's behaviour, not ours: if a future
		// terser stopped honouring `drop_console`, every test above would keep
		// passing while having lost the ability to detect LAC-9328 at all.
		// This fails the moment that detection goes away.
		const { terserOptions } = await productionBuild();
		const compress = terserOptions?.compress;
		// Narrowed rather than cast, so the control cannot quietly turn into a
		// test of bare `{ drop_console: true }`: spreading a `true` or an
		// `undefined` yields `{}`, which still passes while no longer being a
		// control over the options the build actually sets.
		if (typeof compress !== "object") {
			throw new Error(`expected terserOptions.compress to be an object, got ${typeof compress}`);
		}
		const dropping: MinifyOptions = {
			...terserOptions,
			compress: { ...compress, drop_console: true },
		};
		const code = await run(callSite("error"), dropping);
		expect(code).not.toContain("KEPT_MESSAGE_error");
	});

	it("still drops debugger statements", async () => {
		// A property of the build worth holding, not a tripwire: terser drops
		// `debugger` by default, so this passes even with an empty `compress`.
		const { terserOptions } = await productionBuild();
		const code = await run(`function f() { debugger; return 1; }\nwindow.f = f;`, terserOptions ?? {});
		expect(code).not.toContain("debugger");
	});
});
