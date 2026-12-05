/**
 * Guard: the macOS version Juno declares it needs must actually be able to run
 * the JavaScript Juno ships.
 *
 * Juno's frontend runs in WKWebView, which is the *system* WebKit framework.
 * So the browser floor is not a browserslist opinion that degrades gracefully,
 * it is an OS version, and getting it wrong is a white window rather than a
 * missing rounded corner. Two things set that floor and neither of them is
 * anywhere near `tauri.conf.json`:
 *
 *   - `build.target`. Vite 8 defaults to `baseline-widely-available`, which is
 *     `safari16.4` today, and Vite's own source says the value "would be
 *     bumped on each major release of Vite". So this drifts upward on a
 *     schedule, not by accident.
 *   - Dependency source. `mdast-util-gfm-autolink-literal` (via `remark-gfm`
 *     via `streamdown`, which renders every chat message) has a lookbehind in
 *     a regex *literal*. Below Safari 16.4 that is a parse error, so the whole
 *     chunk never executes: no throw, no error boundary, nothing to catch.
 *     `remend` builds another lookbehind with `new RegExp` at module scope.
 *     No bundler can downlevel either one — regex syntax has no ES5 spelling.
 *
 * LAC-9424: the declared floor was 12.3, whose WebKit is 15.4, while the
 * shipped code needed 16.4. Nothing noticed for the life of the project,
 * because nothing compared the two numbers. This test is that comparison.
 */
import fs from "fs";
import path from "path";
import { describe, expect, it } from "vitest";
import { resolveConfig } from "vite";

const ROOT = path.resolve(__dirname, "../..");
const read = (rel: string) => fs.readFileSync(path.join(ROOT, rel), "utf8");

/**
 * The first macOS release whose *bundled* Safari is at least the given
 * version. Only add a row you have verified against Apple's release notes:
 * an unverified row is worse than a missing one, because a missing row fails
 * this test loudly and a wrong row passes it silently.
 *
 * Verified 2026-12-01 (LAC-9424):
 *   - macOS 13.3 shipped Safari 16.4; macOS 13.2.1 shipped Safari 16.3.
 *
 * Safari 16.4 was separately installable on macOS 11 and 12, but that does not
 * lower this floor: on an older macOS a newer Safari can stage a WebKit only
 * Safari loads, leaving WKWebView on the system one. The OS version is the
 * only thing `LSMinimumSystemVersion` can gate on anyway.
 */
const FIRST_MACOS_WITH_SAFARI: Readonly<Record<string, string>> = {
	"16.4": "13.3",
};

/** [major, minor, patch] from a dotted version, missing parts read as 0. */
function parts(version: string): [number, number, number] {
	const [major = 0, minor = 0, patch = 0] = version
		.split(".")
		.map((piece) => Number.parseInt(piece, 10) || 0);
	return [major, minor, patch];
}

function compareVersions(a: string, b: string): number {
	const left = parts(a);
	const right = parts(b);
	for (let i = 0; i < 3; i += 1) {
		if (left[i] !== right[i]) return left[i] - right[i];
	}
	return 0;
}

/**
 * The verified row for a Safari version, matched numerically rather than by
 * string key. `build.target` spells the version however Vite spells it, so a
 * `safari17` target yields `"17"` and would miss a row keyed `"17.0"` on an
 * exact-key lookup. That miss is not silent (the `toBeDefined()` below fails)
 * but it fails for the wrong reason, asking for a row that is already there.
 */
function firstMacOSWithSafari(
	safari: string,
	table: Readonly<Record<string, string>> = FIRST_MACOS_WITH_SAFARI,
): string | undefined {
	return Object.entries(table).find(
		([bundledSafari]) => compareVersions(bundledSafari, safari) === 0,
	)?.[1];
}

/** `minimumSystemVersion` as declared to macOS. */
function declaredMinimumSystemVersion(): string {
	const conf = JSON.parse(read("src-tauri/tauri.conf.json"));
	const declared = conf?.bundle?.macOS?.minimumSystemVersion;
	expect(
		typeof declared,
		"bundle.macOS.minimumSystemVersion must be declared; without it macOS lets the app launch anywhere",
	).toBe("string");
	return declared;
}

/** Every `safariN.N` in the resolved `build.target`, lowest first. */
function resolvedSafariTargets(target: string | string[] | false | undefined): string[] {
	const list = Array.isArray(target) ? target : typeof target === "string" ? [target] : [];
	return list
		.flatMap((entry) => {
			const match = /^safari(\d+(?:\.\d+)?)$/.exec(entry.trim());
			return match ? [match[1]] : [];
		})
		.sort(compareVersions);
}

describe("macOS floor guard", () => {
	it("declares a macOS version whose system WebKit can run the Safari target we build for", async () => {
		// Load the real Vite config, plugins and mode included, rather than
		// regexing `vite.config.ts`: a target set by a plugin or a mode is the
		// case most likely to drift, and a regex would never see it.
		const config = await resolveConfig({ root: ROOT }, "build");
		const safariTargets = resolvedSafariTargets(config.build.target);

		// A build target with no Safari entry at all is the dangerous case, not
		// the safe one: it means nothing constrains the WebKit we emit for.
		expect(
			safariTargets.length,
			"the resolved build.target names no Safari version, so nothing bounds the WebKit this build assumes",
		).toBeGreaterThan(0);

		const requiredSafari = safariTargets[0];
		const requiredMacOS = firstMacOSWithSafari(requiredSafari);

		// The unknown case must fail, never pass. Vite bumps its baseline on
		// every major release, so this branch is scheduled to fire; when it
		// does, somebody has to go and verify the new mapping by hand.
		expect(
			requiredMacOS,
			`build.target requires safari${requiredSafari} and FIRST_MACOS_WITH_SAFARI has no verified row for it. ` +
				"Find the first macOS release that bundled that Safari, add the row, then raise " +
				"bundle.macOS.minimumSystemVersion to match.",
		).toBeDefined();

		const declared = declaredMinimumSystemVersion();
		expect(
			compareVersions(declared, requiredMacOS!),
			`minimumSystemVersion is ${declared}, but safari${requiredSafari} first shipped in macOS ${requiredMacOS}. ` +
				"Juno would launch on a host whose WKWebView cannot parse its own bundle.",
		).toBeGreaterThanOrEqual(0);
	});

	it("keeps the Swift deployment target at or below the version macOS will launch us on", () => {
		const declared = declaredMinimumSystemVersion();
		const buildRs = read("src-tauri/build.rs");

		// build.rs compiles swift/DictationCleanup.swift with an explicit
		// `-target <arch>-apple-macos<version>`. That number and the one above
		// are set in different files and were never compared, which is how they
		// came to disagree with reality in the first place.
		const match = /\{arch\}-apple-macos([0-9]+(?:\.[0-9]+)*)/.exec(buildRs);
		expect(
			match,
			"build.rs no longer spells its Swift deployment target as {arch}-apple-macos<version>; update this guard with it",
		).not.toBeNull();

		const deploymentTarget = match![1];
		expect(
			compareVersions(deploymentTarget, declared),
			`the Swift deployment target is ${deploymentTarget} but macOS will not launch Juno below ${declared}. ` +
				"A deployment target above the launch floor hard-links symbols the host may not have.",
		).toBeLessThanOrEqual(0);
	});

	// Regression for the exact-key miss: `safari17` resolves to "17", so a
	// table row spelled "17.0" must still match it, in either direction.
	it("matches a Safari row numerically, not by its spelling", () => {
		const table = { "17.0": "14.0", "16.4": "13.3" };
		expect(firstMacOSWithSafari("17", table)).toBe("14.0");
		expect(firstMacOSWithSafari("16.4", table)).toBe("13.3");
		expect(firstMacOSWithSafari("17.0", { "17": "14.0" })).toBe("14.0");
		expect(firstMacOSWithSafari("18", table)).toBeUndefined();
	});
});
