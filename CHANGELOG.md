# Changelog

All notable changes to Juno are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.358] - 2026-12-23

### Fixed

- **onboarding:** restart Juno before the setup window closes (LAC-10718) (#1304) (672083f6)

## [0.8.357] - 2026-12-23

### Added

- **bar:** hide 'Follow me across displays' from Settings, add hidden gravity wells switch (#1257) (90f8f27f)

## [0.8.356] - 2026-12-22

### Added

- **models:** Opus 5.6 and Sonnet 5.6 (LAC-10591) (#1294) (77e0c16d)

### Fixed

- **juno-build:** say when GitHub never gave the build a runner, and ask again (LAC-10636) (#1296) (e5b343d3)

## [0.8.355] - 2026-12-20

### Fixed

- **agent:** recover from a conversation the model can no longer read (LAC-10493) (97ed2b88)

## [0.8.354] - 2026-12-18

### Fixed

- **dictation:** a tap in the lead-in is not speech (LAC-10169) (#1254) (31d5d55e)
- **dictation:** keep a quiet word after a long lead-in on tiny-en and parakeet-ctc (LAC-10128) (#1243) (8c65e5cd)

## [0.8.353] - 2026-12-18

### Added

- **screenshot:** QA switch to force the CoreGraphics fallback (LAC-10181) (#1281) (e92cda3f)

## [0.8.352] - 2026-12-18

### Added

- **computer-use:** scroll an off-screen element into view once, never click under a sheet (LAC-9304) (#1157) (a49188be)

### Fixed

- **agent:** show the reply from a provider that does not stream (LAC-10463) (#1279) (7fca3691)

## [0.8.351] - 2026-12-18

### Fixed

- **settings:** warn on an unbacked settings claim; tidy the rule wording (LAC-10138) (#1244) (14474cfd)

## [0.8.350] - 2026-12-17

### Added

- **agent:** say when the plan resets instead of showing an error (LAC-9323) (#1131) (2996028d)

### Fixed

- **drafts:** save a draft without waiting for the disk on every key (LAC-9651) (#1149) (2b7906ec)

## [0.8.349] - 2026-12-17

### Fixed

- **remember:** escape markdown in the reply echo, pin 'remember :' (LAC-9726) (#1165) (e911993e)
- **setup:** share a stalled CLI status read for 4s so mounting cards cost one probe (LAC-10417) (#1270) (fb7e32a3)
- **setup:** one branch order, single-flight status probe, busy state (LAC-10071) (#1231) (b6565e1c)

## [0.8.348] - 2026-12-17

### Fixed

- **agents:** Codex computer steps read as phrases, not tool paths (LAC-10399) (#1269) (9a2e89b1)
- **capture:** ScreenCaptureKit display capture requests native pixel size (LAC-10185) (#1268) (47d570df)

## [0.8.347] - 2026-12-17

### Fixed

- **composer:** a restored draft no longer opens four lines tall (LAC-10376) (#1266) (309c7343)

## [0.8.346] - 2026-12-15

### Fixed

- **agents:** scope the CLI cursor sweep's exit check and pin its contract (LAC-10040) (#1248) (d57c37d3)

## [0.8.345] - 2026-12-15

### Changed

- **continuation:** drop the unread responses map, comment the emit-failure path (LAC-10197) (#1259) (228105a4)

### Fixed

- **image:** ImageCard explains an unresolvable path and never shows the old picture; test the decode limit and EXIF orientation (LAC-8891) (#1247) (77fdbd6f)

## [0.8.344] - 2026-12-11

### Fixed

- **agents:** count in-flight steps so a batch cannot blank the roster (LAC-10028) (#1224) (e4339a75)
- **chat:** controls in the transcript go inert once they stop meaning anything (LAC-9617) (#1147) (22eb5b61)
- **history:** search ignores accents, so resume finds Résumé (LAC-10164) (#1253) (0fb5c79c)
- **dictation:** tune the caption-boilerplate burst check on real recordings (LAC-10034) (#1226) (b1880978)
- **capture:** CoreGraphics screenshot fallback leaves out Juno's own windows (LAC-10124) (#1241) (0b4a74f0)
- **queue:** New Chat carries queued messages into the new chat's box (LAC-10151) (#1246) (22b0a1f0)
- **memory:** the model is told plainly it cannot save, and never to say Remembered (LAC-10111) (#1237) (f2e998c5)
- **screenshot:** bound ScreenCaptureKit captures so they cannot hang (#1255) (18f56539)

## [0.8.343] - 2026-12-08

### Added

- **agents:** say so when a CLI computer call names no session (LAC-10027) (#1223) (b9d6c60f)

### Changed

- **agents:** current_session_id is private, so the attribution boundary is compile-enforced (LAC-10043) (#1225) (78ad3732)

### Fixed

- **agents:** a local intent beside a live run leaves the run's state alone (LAC-10163) (#1249) (8d0ff7e3)
- **dictation:** never commit the quiet before the first word as a segment (LAC-10091) (#1233) (6c2e0619)
- **cli:** gate watch nits from #1208 (LAC-9951) (#1216) (2aba8d38)
- **providers:** CliSetup follow-ups, headless message and notification text (LAC-9866) (#1194) (57c1845e)
- **agents:** show only the person-facing sentence when no AI is set up (LAC-10112) (#1238) (069268df)
- **settings:** call the settings tool before confirming a behaviour change (LAC-9928) (#1209) (fb150569)
- **audio:** a stale device read restores the retry; bound the give-up test (LAC-10038) (#1228) (872a1cfd)
- **setup:** CliSetupButton label from Rust-probed CLI state, not the model-settable problem prop (LAC-10048) (#1229) (1e1e0c7e)
- **agents:** identify Juno's computer tool by its full name (LAC-10031) (#1221) (b657064f)
- **agents:** follow-ups from PR #1200 review (LAC-9967) (#1214) (73348f3f)
- **agents:** a step claim releases only its own entry (LAC-10026) (#1219) (a18afbac)

## [0.8.342] - 2026-12-07

### Added

- **agents:** CLI computer steps carry their session (LAC-9971) (#1217) (cd07ef69)

### Fixed

- **audio:** retry a refused output watch and a failed device re-read (LAC-9939) (#1213) (7a792c9b)
- **dictation:** one 100 ms transient no longer defeats the caption-boilerplate drop (LAC-9942) (#1211) (17e93f37)
- **setup:** CliSetupButton ignores the label prop, installer uses absolute curl/bash (LAC-9836) (#1212) (7b9fd712)
- **tts:** zip 9 entry-name errors fail the weight load (LAC-9911) (#1203) (04c6a9bd)

## [0.8.341] - 2026-12-06

### Added

- **agents:** every agent event carries its session (LAC-9898) (#1200) (98f23ba2)
- **cli:** tripwire for a permission pin that stops holding (LAC-8393) (#1208) (fb6126ce)

### Fixed

- **providers:** CLI setup card follow-ups from the #1186 review (LAC-9854) (#1188) (d5971061)
- **cli-approval:** Critical floor asks in every permission mode (LAC-8390) (#1210) (cff6bc99)

## [0.8.339] - 2026-12-06

### Added

- **history:** search past conversations (LAC-9322) (#1129) (ec73f8a6)

### Fixed

- **chat:** show what Juno is doing, and stop calling a stopped step failed (LAC-9841) (#1190) (1fba56de)
- **dictation:** never type Whisper's caption boilerplate for a silent hold (LAC-3738) (#873) (03578094)
- **audio:** the device list follows the hardware, live (LAC-5068) (#869) (d30d4478)
- **cli:** honour Ask me first on the Claude CLI provider (LAC-8366) (#1019) (75d3a0dc)

## [0.8.338] - 2026-12-05

### Added

- **providers:** Sign in / Install button when the AI tool is signed out or missing (LAC-9324) (#1130) (fc3243e0)
- **settings:** offer a settings change from a link, applied only on one press (LAC-9740) (#1166) (188e0b3b)
- **models:** port a saved retired model to the latest of its line (LAC-6399) (#1155) (567ea8a2)
- **settings:** Juno can turn off the launch greeting (#1183) (ee3c11ed)
- **logs:** log each sound cue decision, played or skipped (LAC-9894) (#1199) (52fd1417)
- **memory:** "Remember that ..." saves a line to Memory (LAC-9410) (#1164) (bbca2c69)

### Fixed

- **security:** ambient mic cannot approve a send inside Juno's own speech window (LAC-9596) (#1136) (2e65bfc9)
- **dictation:** the start sound waits for the microphone to be on (LAC-5281) (#1135) (8bee37d7)
- **deps:** backend-server picomatch 2.3.2 (LAC-9910) (#1202) (f49ff219)
- **dictation:** the heal offers the download instead of starting it (LAC-9296) (#1154) (c136177b)
- **automations:** pin the skipped: prefix, drop the dead branch, label the reason line (LAC-9431) (#1172) (c3114dc8)
- **settings:** make the Run skipped badge separate from its card (LAC-9780) (#1174) (eca48307)
- **settings:** offer the settings tool to API-key providers (LAC-9893) (#1198) (48cebcf4)
- **codex:** offer the settings tool to Codex CLI (LAC-9891) (#1197) (03d5a434)

## [0.8.337] - 2026-12-05

### Fixed

- **deps:** clear the critical zip advisory from the lock (LAC-9858) (#1189) (05fe5735)

## [0.8.336] - 2026-12-05

### Fixed

- **logs:** stop logging the signed-in account email on CLI sign-in (LAC-9865) (#1193) (cccc77e6)
- **single-instance:** chmod failure keeps the lock, 0700 at create, pin socket limit (LAC-9828) (#1195) (8bf0f8ff)

## [0.8.335] - 2026-12-05

### Fixed

- **windows:** a juno:// argument starts the app instead of failing to parse (LAC-9370) (#1102) (b928333f)
- **ci:** gui-smoke review follow-ups from #995 (LAC-9851) (#1187) (a6c23b19)

## [0.8.334] - 2026-12-05

### Fixed

- **copilot:** status copy without backticks, footer only when signed in (LAC-9759) (#1171) (f66fd074)
- **chat:** a stale window cannot lower the New-line watermark (LAC-9583) (#1134) (7fe98602)
- **lifecycle:** single-instance follow-ups from #1083 (LAC-9817) (#1179) (d1a44c56)

## [0.8.333] - 2026-12-05

### Added

- **lifecycle:** a second launch brings the running Juno forward (LAC-9318) (#1083) (6b683e29)
- **history:** persist success and stopped on tool-step results (LAC-9667) (#1153) (5da1c39d)

### Fixed

- **ci:** main red, Message fixtures in openai.rs miss success/stopped (LAC-9823) (#1181) (ce6a6808)
- **macos:** declare the macOS floor the app actually runs on (LAC-9424) (#1100) (f4a46c43)
- **permissions:** tell a locked screen apart from a missing permission (LAC-9311) (#1158) (74feaea9)
- **providers:** relay computer-tool screenshots to OpenAI-compatible models (LAC-9782) (#1175) (a3e9f467)
- **chat:** juno:// links in a reply are pressable again (LAC-9802) (#1177) (68c3754b)
- **copilot:** don't offer a plan with no model Juno can call (LAC-9241) (#1076) (6c56c1bd)
- **island:** one vertical scrollbar on a wide table, and a test pinning the CSS to Streamdown's markup (LAC-9075) (#1170) (06e1f725)

## [0.8.331] - 2026-12-04

### Added

- **dictation:** drop thinking sounds, and stop the dictionary eating real words (LAC-9301) (#1109) (f2abf106)

## [0.8.330] - 2026-12-04

### Fixed

- **computer:** one-prefix element ids, full:true hint on changes (LAC-9708) (#1160) (e431e8f5)

## [0.8.329] - 2026-12-04

### Added

- **computer:** keep element ids stable and send only what changed (LAC-9306) (#1114) (43d645b5)
- **chat:** type your next message while Juno is working (LAC-9319) (#1080) (6ae25bed)

## [0.8.328] - 2026-12-03

### Fixed

- **scheduler:** record a failed automation run as failed (LAC-9465) (#1116) (ae81101c)

## [0.8.326] - 2026-12-03

### Added

- **settings:** see and delete what Juno remembers (LAC-9327) (#1094) (f40e6852)
- **onboarding:** finish screen names the CLI plan in one line (LAC-7686) (#972) (49c63a7c)
- **chat:** hide legacy models from the chat input's model picker (LAC-9116) (#1067) (f986b0ef)

### Fixed

- **settings:** hide Providers pane until Advanced is on (#1016) (31c230c4)
- **image:** ImageCard shows the picture, and edits upload at 1K (LAC-4204) (#1048) (82e6673b)
- **island:** show a table or list answer with buttons in full (LAC-9069) (#1052) (514767b9)
- **settings:** say when a missed automation run was skipped (LAC-9384) (#1093) (23c702e7)
- **dictation:** move a Mac Juno left on Fast back up to Balanced (LAC-9296) (#1107) (0f3b9370)
- **agent:** follow-ups from LAC-9644 review (LAC-9658) (#1151) (dface69d)

## [0.8.324] - 2026-12-03

### Fixed

- **menu:** open menu views without the chat window (LAC-9188) (ef59aa45)

## [0.8.323] - 2026-12-02

### Added

- **agent:** every tool call is a durable step with a title, id and duration (LAC-9644) (#1145) (6ee98ada)

## [0.8.322] - 2026-12-02

### Fixed

- **bar:** the bar survives display changes, wells land right on the first drag, and a click away no longer cancels dictation (#1143) (29b12eb8)

## [0.8.320] - 2026-12-02

### Fixed

- **tts:** name the speaker opened and fail over when one disappears (LAC-9186) (#1070) (970039a1)
- **scheduler:** walk the first pass of the DST fall-back hour (LAC-9449) (#1138) (d26620ad)

## [0.8.319] - 2026-12-02

### Fixed

- **cli:** print a headless result once, logs to stderr, exit 1 on failure (LAC-9443) (#1132) (7b5f5813)
- **chat:** give the model the imported chat (LAC-9187) (#1071) (c6c54ed5)
- **restart:** always reach RunEvent::Exit, pin release strip, document panic text (LAC-9417) (#1140) (ceb8908e)

## [0.8.318] - 2026-12-02

### Fixed

- **voice:** speak faster than real time on Intel Macs and stop waiting between sentences (LAC-9077) (#1064) (4827a6cd)
- **cost:** move gpt-5.6-sol to its standard rate after the promo ended (LAC-8441) (#1115) (489b07fe)

## [0.8.317] - 2026-12-02

### Added

- **computer-use:** tell the model why a browser's tab list is short (LAC-9308) (#1126) (3207b7bf)
- **computer-use:** list only the active tab of a long browser tab strip (LAC-9308) (#1113) (87a21c5d)
- **logging:** record panics and runs that ended without quitting (LAC-9316) (#1091) (99c326f2)

### Fixed

- **settings:** undo the provider switch when the model fails to save, surface errors (LAC-8469) (#1037) (b37607d0)
- **gemini:** swap retired image and computer-use ids (LAC-9556) (#1127) (87c4d6f4)
- **onboarding:** setup key check reads billing refusals and keeps Anthropic keys from OpenAI (LAC-9512) (#1121) (80de227a)
- **cli:** exit quietly when the headless CLI's reader goes away (LAC-9441) (#1106) (2c633b7f)
- **updater:** hold builds this Mac's macOS is too old to open (LAC-9436) (#1120) (7ea2f460)
- **voice:** stop dictation ending a sentence at every pause (LAC-6492) (#1047) (a41e3833)
- **probe:** say why the microphone did not answer instead of blaming permission (LAC-9434) (#1111) (33252766)
- **anthropic:** explain the data-retention 400 on Covered Models (LAC-8398) (#1023) (264f1bd1)
- **dictation:** keep capturing for 250 ms after the key comes up (LAC-9298) (#1108) (9a197f2d)
- **scheduler:** stop the DST fall-back preview stepping backwards (LAC-9440) (#1105) (60c869c1)
- **providers:** make Gemini tool calls and plain answers work (LAC-9426) (#1101) (ceea8e71)
- **scheduler:** keep the skip note when a finite schedule ends (LAC-9385) (#1092) (47f75058)
- **providers:** send attached pictures to Gemini and Codex (LAC-9343) (#1099) (4751bc25)
- **cost:** bill OpenAI cache writes at the write rate (LAC-9275) (#1096) (4368b6ea)
- **logs:** let a bare RUST_LOG level override the info default (LAC-9337) (#1097) (90ccb522)
- **onboarding:** drop the lookbehind from the pasted-key patterns (LAC-9399) (#1098) (a062c325)
- **logs:** keep content and token shapes out of the forwarded log (LAC-9348) (#1086) (e9583feb)

## [0.8.316] - 2026-12-01

### Fixed

- **scheduler:** skip a missed automation run that is past its grace window (LAC-9326) (#1088) (59099e23)

## [0.8.313] - 2026-12-01

### Fixed

- **panel:** set floating panel window flags in config, not from the page (LAC-9349) (#1085) (e7d194e7)

## [0.8.312] - 2026-12-01

### Fixed

- **logs:** keep console.* in release builds so forwardLogs has something to forward (LAC-9328) (#1081) (a7ff4f4c)
- **ui:** keep the error in the log line, let dialogs and toasts retry (LAC-9330) (#1082) (94e653e5)
- **ui:** a rendering error no longer leaves a window blank (LAC-9315) (#1079) (e6c8ee70)

## [0.8.311] - 2026-11-30

### Fixed

- **bar:** render inline markdown in the Bar and Studio answer line (LAC-5168) (#1045) (6c491ff3)

## [0.8.310] - 2026-11-30

### Fixed

- **theme:** don't leak the system theme listener on a fast unmount (LAC-9217) (#1075) (7e257669)

## [0.8.309] - 2026-11-30

### Added

- **models:** Fable 5.2 and Haiku 5.5 join the current lineup (LAC-8375) (#1021) (6e9888dd)

### Fixed

- **menu:** make the six dead app menu items work (LAC-9169) (#1069) (50862dc8)
- **dictation:** run live partials through the final-text filter (LAC-8264) (#1015) (e3204dfb)
- **chat:** main chat window follows the macOS appearance (LAC-9155) (#1068) (4028d21c)

## [0.8.308] - 2026-11-30

### Fixed

- **chat:** saved component replies render as cards again (LAC-9208) (#1073) (1b1b8680)

## [0.8.307] - 2026-11-30

### Fixed

- **tts:** play rendered voices on the chosen speaker (LAC-9111) (#1066) (b823af17)

## [0.8.305] - 2026-11-26

### Fixed

- **voice:** replace a broken Kokoro engine and speak on the CPU when the GPU cannot (LAC-9074) (#1061) (b6f3575f)

## [0.8.304] - 2026-11-25

### Fixed

- **voice:** spell Juno's name right in spoken requests on both engines (LAC-9068) (#1051) (5823d999)

## [0.8.303] - 2026-11-22

### Fixed

- **capture:** gate ScreenCaptureKit on macOS 14 and add a CoreGraphics window fallback (LAC-7986) (#1009) (62ae6e3e)

## [0.8.302] - 2026-11-22

### Changed

- **models:** delete ModelInfo.requires_computer_toolset (LAC-7431) (#1049) (143fc9ca)

## [0.8.301] - 2026-11-21

### Fixed

- **cli:** recurring tasks on the Claude CLI create a Juno automation (LAC-8365) (#1020) (e4599ea1)

## [0.8.298] - 2026-11-19

### Added

- **notifications:** a click on a Juno banner goes where the banner says (LAC-8588) (#1042) (8e06adb8)

## [0.8.297] - 2026-11-18

### Fixed

- **voice:** say why nothing was spoken, once per run (LAC-8231) (#1041) (61060a59)

## [0.8.296] - 2026-11-18

### Fixed

- **voice:** default to the Mac's own voice on macOS, Kokoro elsewhere (LAC-7987) (#1010) (4cc6a5dc)

## [0.8.294] - 2026-11-18

### Changed

- **providers:** delete uncalled get_provider_models command (LAC-8399) (#1025) (7e643362)

## [0.8.293] - 2026-11-17

### Fixed

- **settings:** show the picked model only after it saved (LAC-8423) (#1031) (9a1e8638)

## [0.8.291] - 2026-11-17

### Changed

- **settings:** drop the model picker's unreachable legacy filter (LAC-8407) (#1029) (15738e15)

### Fixed

- **cost:** price gpt-5.6-sol's >272K long-context tier in both tables (LAC-8411) (#1028) (47fcad3f)

## [0.8.289] - 2026-11-14

### Changed

- **bar:** drop dead useDockSlot, fix the dock store's reader map (LAC-4837) (#872) (799441c4)

### Fixed

- **settings:** read the real wire shape of an MCP server's status (LAC-8221) (#1013) (ca070959)

## [0.8.288] - 2026-11-14

### Fixed

- **settings:** the shortcut tool names the Shortcuts pane, not Triggers (LAC-7989) (#1012) (9592951d)
- **settings:** put Smart routing behind the Beta features switch (LAC-7988) (#1011) (ccf1da0f)
- **quit:** bound the exit path so a stdio MCP server cannot hang quitting (LAC-8220) (#1008) (63f61c94)

## [0.8.287] - 2026-11-14

### Fixed

- **permissions:** gate every Safari AppleScript send on Automation consent (LAC-7405) (#1007) (72f940b0)

## [0.8.286] - 2026-11-13

### Fixed

- **providers:** a key for any provider outranks a plan (#1001) (624fe295)

## [0.8.285] - 2026-11-13

### Added

- **secrets:** keep API keys in the OS credential store, not settings (#999) (73a96151)

## [0.8.282] - 2026-11-13

### Added

- **providers:** GitHub Copilot as an inference provider (#984) (ba8d47f5)
- **dmg:** sew the install arrow from Juno's own thread (LAC-7607) (#967) (616db617)
- **logs:** every window's console and uncaught errors land in Juno's log (#864) (7995916e)
- **settings:** the Shortcuts rows are editable sentences (LAC-4071) (#870) (be7a83bf)

### Fixed

- **ci:** secret-scope-guard rung 4 comment names the APPLE_API_* trio it actually covers (LAC-7996) (#992) (bccb0b4d)
- **island:** the small chat preview reads its marks instead of printing them (#866) (d0fdcc95)
- **bar:** the display hop projects the chosen well instead of replacing it (LAC-4831) (#835) (f5ea8625)
- **settings:** provider configuration only with Advanced on (LAC-7684) (#971) (5d9acf40)
- **ci:** assert the scope guard's two halves agree instead of asserting it in prose (LAC-7476) (#978) (aeb1d61e)
- onboarding hint names the Shortcuts section (#990) (#991) (16555425)

## [0.8.281] - 2026-11-12

### Added

- **onboarding:** paste the whole message, Juno finds the key and tests it (#986) (dd30d118)

## [0.8.279] - 2026-11-11

### Added

- **appearance:** the Island look is named Dynamic (#981) (13f47201)

## [0.8.278] - 2026-11-11

### Added

- **appearance:** retire the Pill, and the Island is the Dynamic Island (#977) (a7924718)
- **probe:** time AudioOutputUnitStart through Juno's own cpal (LAC-7538) (#966) (9d3425c0)

## [0.8.277] - 2026-11-11

### Fixed

- **release:** re-poll the notary verdict instead of throwing the build away (LAC-6333) (#975) (db757443)

## [0.8.276] - 2026-11-11

### Fixed

- **onboarding:** take the Codex card off the Connect step (LAC-7682) (#973) (6b396d10)

## [0.8.274] - 2026-11-11

### Fixed

- **onboarding:** resume after the quit and reopen, Island by default, Codex on Connect (#968) (3bb536d5)

## [0.8.272] - 2026-11-10

### Fixed

- **agent:** refuse the turn when background mode's shell screen cannot be armed (LAC-7421) (#964) (41f2d942)

## [0.8.266] - 2026-11-06

### Fixed

- **permissions:** keep the ask, so a surface that opens later asks it (LAC-7015) (#954) (1387f1d1)
- **ci:** close three silent-pass holes in the secret scope guard (LAC-7210) (#955) (adbdcb77)

## [0.8.261] - 2026-11-05

### Fixed

- **release:** notarize with an App Store Connect API key, and make the 401 verdict say which cause it is (#942) (66854766)

## [0.8.260] - 2026-11-05

### Fixed

- **island:** room above the bar so the flame is not cut in mid-air (#945) (c1d9192d)

## [0.8.259] - 2026-11-04

### Fixed

- **island:** the window is only what the moment needs, so a share picker can see past it (LAC-4832) (#944) (439db840)

## [0.8.257] - 2026-11-04

### Fixed

- **island:** the resting capsule is 56x16, the Pill's size (#939) (79c786ea)
- **tts:** prepare the engine that will speak, not the one that is configured (LAC-6340) (#936) (626997e5)

## [0.8.256] - 2026-11-03

### Fixed

- **security:** the shell screen's token leaves curl's argv, and its files are born 0600 (LAC-6475) (#931) (b7300f4b)
- **release:** survive a transient Apple notary fault, and diagnose the credential (#927) (211f909c)

## [0.8.255] - 2026-11-02

### Fixed

- **dictation:** tiny.en is a last resort, never a fallback choice (LAC-6448) (#930) (6789eb48)

## [0.8.253] - 2026-10-31

### Fixed

- **release:** move off the shipx that dropped Cargo bumps from the release commit (#925) (47726ce1)

## [0.8.252] - 2026-10-31

### Fixed

- **env:** give the login shell probe 10 s, not 3 (#920) (d0151cb0)

## [0.8.251] - 2026-10-30

### Added

- **dictation:** Parakeet TDT with capitals and punctuation, plus a personal dictionary (#913) (64ace514)

## [0.8.250] - 2026-10-30

### Fixed

- **mcp:** spawn tools with the person's login-shell PATH; empty working directory means none (#917) (7f0b33c5)

## [0.8.249] - 2026-10-30

### Added

- **demo:** a demo build can carry an ElevenLabs key and speaks with it (#914) (3db7778c)
- **island:** listening and transcribing are a level mark, not words (#912) (708bf23b)
- **island:** the composer is always the bottom row; typing anywhere starts a message (#891) (e4c14203)

### Fixed

- **tts:** ElevenLabs speaks with a voice every account can use, on its fastest model (#916) (130dd329)
- **mcp:** enable switch sticks, approving an enabled server starts it, tool toggle persists (#915) (bc26b790)
- **browser:** audit fixes, quit cleans up, a closed browser is replaced, MCP edits apply (#900) (3ae2c6a3)
- **security:** audit fixes, typed text out of logs, MCP approval cannot self-certify, auto-grant never flips another app's switch (#895) (b09bd576)
- **dictation:** final pass hears the whole utterance with live partials on (#890) (f6fbf9c3)
- **voice:** one Escape while transcribing visibly ends dictation or a voice turn (#892) (aef0f3ea)
- **bar:** a click outside never hides the bar; a hidden bar shows for voice work, then leaves (#910) (34e80c47)
- **island:** Open chat and Show Chat open the full chat themselves (#863) (8bbceb72)
- **tts:** ElevenLabs and Replicate keys live in Settings; no network probe before each sentence (#911) (6ec078ac)
- **triggers:** audit fixes, say flag injection, stale sentence after stop, wake engine start/stop race (#898) (ebbbae53)
- **settings:** audit fixes, reset reaches the running app, notifications switch persists, setup finishes once (#897) (068ccc00)
- **computer-use:** audit fixes, release a held mouse button, one display per screenshot, native zoom (#894) (006e5ed4)
- **background:** the CLI's shell keeps the screen under --dangerously-skip-permissions (LAC-5010) (#886) (8b5a4b9e)
- **chat:** a cancelled computer-use turn no longer mislabels the next action (#875) (24424678)

## [0.8.248] - 2026-10-30

### Fixed

- **lifecycle:** audit fixes, quit now cleans up Chrome and timers, a stuck update check recovers, windows reload after a crash (#899) (b796e6c7)
- **agent:** audit fixes, Escape stops a streaming answer, a new query is never dropped, history stays append-only (#896) (9455963d)

## [0.8.247] - 2026-10-29

### Fixed

- **dictation:** audit pilot fixes, stuck tap session, 30s hold cap, stop toast + 8 more (#877) (16a8b1f8)

## [0.8.246] - 2026-10-29

### Fixed

- **voice:** no stop cue under a second, no transcription under half a second (#908) (7d76e6df)
- **errors:** plain words for failures, no red for a cancel, mic and transcription failures say so (#907) (7e4e690f)

## [0.8.245] - 2026-10-29

### Fixed

- **voice:** a hold lasts as long as its key is down, no 30s cutoff (#906) (d12dc76b)

## [0.8.244] - 2026-10-29

### Added

- **bar:** a click outside walks the bar down a rung, never stopping work (#848) (cfccdf85)

### Changed

- **voice:** show listening on the press, keep the mic running under a wake phrase (#905) (9191cf7d)

### Fixed

- **bar:** a chat in the bar can be picked by screen share (#836) (9faa7721)
- **bar:** transcribing glows in the colour it was heard in (#903) (3cf5a606)
- **sound:** cues play on the gesture, in-process, and dictation sounds its own (#904) (26a78455)

## [0.8.243] - 2026-10-29

### Fixed

- **sound:** three cues, silence everywhere else (#902) (2038c5a2)

## [0.8.242] - 2026-10-28

### Added

- **dictation:** time the press to first sample window (LAC-5281) (#901) (3da9657a)

## [0.8.241] - 2026-10-27

### Added

- **cost:** per-turn token and cost telemetry (LAC-4127) (#826) (7081e855)

## [0.8.239] - 2026-10-27

### Fixed

- **tts:** the greeting plays the render already in flight instead of making a second one (#878) (5c4e85d0)

## [0.8.238] - 2026-10-22

### Fixed

- **anthropic:** drop stale thinking blocks instead of 400ing the turn (LAC-5078) (#865) (5dfa0cc6)

## [0.8.237] - 2026-10-22

### Fixed

- **deps:** bump webpki-roots and webpki-root-certs to 1.0.10 (#876) (d2de6cbe)

## [0.8.236] - 2026-10-21

### Added

- **issues:** filing a bug takes one box, and Juno fills in the rest (#867) (ecd65d41)

## [0.8.235] - 2026-10-21

### Added

- **timing:** log Kokoro's device and real-time factor per synthesis (#871) (8b980df6)

## [0.8.233] - 2026-10-20

### Fixed

- **island:** the Island's large chat is the big chat; no route opens the chat window (#860) (fa2a3fae)

## [0.8.232] - 2026-10-20

### Fixed

- **background:** the shell stops taking the screen, and a draft stops taking the front (#859) (705c3f80)

## [0.8.231] - 2026-10-20

### Fixed

- **computer:** a background click the app ignores is not a success; press via AX, then foreground (#854) (6ce0fa39)

## [0.8.230] - 2026-10-20

### Fixed

- **bar:** Escape puts Juno away just after she appears at launch (#852) (9106dbd1)

## [0.8.229] - 2026-10-20

### Fixed

- **settings:** showing Juno's voice turns advanced settings on (#855) (27db4ccd)

## [0.8.228] - 2026-10-20

### Fixed

- **bar:** switching to a hidden Juno brings the bar back (#853) (610a3d14)

## [0.8.227] - 2026-10-20

### Fixed

- **tray:** left click opens the menu, right click climbs the ladder (#851) (f7c9a108)

## [0.8.226] - 2026-10-20

### Fixed

- **mac-apps:** attach files, close contact names, drive Spotify, press play yourself (#850) (b31fd9c3)

## [0.8.225] - 2026-10-20

### Added

- **island:** Talk names its shortcut; Settings in the full chat (#849) (8854f016)

## [0.8.224] - 2026-10-20

### Fixed

- **island,tray:** working New Chat, one Show/Hide Juno row, Talk/Cancel by state, out of the way on focus loss, no stale answer, text items on right-click (#841) (1c41fda5)

## [0.8.223] - 2026-10-19

### Added

- **timing:** add tts_open stage so the gap before speech has an owner (#845) (f3797270)

## [0.8.222] - 2026-10-19

### Fixed

- **island:** the hover expand opens the small chat; the small chat's expand opens the full chat (#847) (d61530cd)

## [0.8.221] - 2026-10-19

### Fixed

- **mac-apps:** first real-Mac bug round (Notes, Maps, Music catalog, FDA restart, me/Mom, calendar default) (#837) (06b3e6ca)

## [0.8.220] - 2026-10-19

### Fixed

- **cli:** say the exit status once, as a number (LAC-4637) (#844) (4d5a3977)

## [0.8.218] - 2026-10-19

### Fixed

- **updater:** install on quit, never swap the bundle under a running Juno (#840) (5d5f7855)

## [0.8.217] - 2026-10-19

### Fixed

- **island:** two hover controls, Talk and Open chat; a click on the capsule types (#839) (9a6dd282)

## [0.8.216] - 2026-10-18

### Fixed

- **island:** one Open chat control on the hover capsule, always offered; the last answer lives in the chat (#838) (694ef080)

## [0.8.214] - 2026-10-18

### Fixed

- **permissions:** the 1s permission poll dies with setup (LAC-2070) (#833) (d5912d48)

## [0.8.213] - 2026-10-17

### Fixed

- **island:** Escape walks down to the capsule and keeps the draft; Open chat on hover; drag fixes (#831) (620908d4)

## [0.8.212] - 2026-10-17

### Fixed

- **mac-apps:** Music searches an area it has, so "play <song>" plays (LAC-4244) (#814) (fd883774)

## [0.8.210] - 2026-10-17

### Fixed

- **claude-cli:** pass --verbose, and bound silence instead of turn length (#827) (3b1dcb69)

## [0.8.209] - 2026-10-17

### Fixed

- **prompts:** the voice-off guard matches words, not substrings (#828) (09d822dc)

## [0.8.208] - 2026-10-16

### Added

- **cards:** rebuild the remaining cards on the primitives, add Form (audit steps 6-10) (#825) (cb8542b5)

## [0.8.207] - 2026-10-16

### Added

- **island:** one surface that flips between bar, composer, answer and component (#818) (4bdb6efb)

## [0.8.206] - 2026-10-16

### Added

- **bar:** the Notch moves behind Beta features (#821) (8fb7a60e)

## [0.8.204] - 2026-10-16

### Added

- **cards:** shadcn primitives, Mac tokens, task card redo (audit steps 1-5) (#824) (6329bafe)

## [0.8.203] - 2026-10-15

### Added

- **timers:** Clock owns timers; "set a timer" opens Clock on Timers (#816) (903d56f9)

## [0.8.201] - 2026-10-15

### Added

- **starters:** starters grow with you, three fresh ones per conversation (#817) (a700c6fd)

## [0.8.198] - 2026-10-14

### Added

- **bar:** Notch appearance; a corner peels back like a page (#802) (769e2175)

## [0.8.197] - 2026-10-14

### Added

- **bar:** Avatar and Orb out of beta; Presence and Halo stay behind it (#813) (5b047d8a)

## [0.8.196] - 2026-10-13

### Changed

- **whisper:** decode tiny on the CPU, where it is 2-4x faster than Metal (#812) (1a38027a)

## [0.8.195] - 2026-10-13

### Added

- **bar:** every look but the Pill and the Island is a beta feature (#804) (b2e321ef)

## [0.8.194] - 2026-10-13

### Fixed

- **stt:** replace a saved model that is not on disk with the running one (#811) (92d39656)

## [0.8.193] - 2026-10-13

### Changed

- **dictation:** the microphone is running before the pill, the tray or the cue move (#810) (cfb2b62d)

## [0.8.192] - 2026-10-13

### Added

- **settings:** shadcn components, search clear button, tinted Beta badge (#809) (d58a4f69)

## [0.8.191] - 2026-10-13

### Added

- **settings:** fold rarely used groups behind a disclosure (#808) (ba88718d)

## [0.8.190] - 2026-10-13

### Fixed

- identify microphones and speakers by CoreAudio UID, not display name (#806) (a402a299)
- **settings:** Escape always closes Settings (tooltips, fading dropdowns) (#807) (41f5ac7a)

## [0.8.189] - 2026-10-13

### Fixed

- **triggers:** drive hold keys by press, release and deadlines, not polling loops (#805) (2ada53d2)

## [0.8.188] - 2026-10-13

### Changed

- **dictation:** the microphone is ready before the first press (#803) (e7ac9cff)

## [0.8.187] - 2026-10-13

### Changed

- **dictation:** listening within milliseconds of the press (#800) (77f5852f)

## [0.8.185] - 2026-10-13

### Added

- **settings:** Beta badge on every beta row; Beta features switch moves to Advanced (#799) (f82a75c4)

## [0.8.184] - 2026-10-13

### Fixed

- **dictation:** cleanup defaults to off (#798) (e1f22389)

## [0.8.183] - 2026-10-13

### Added

- **escape:** one rung per press, newest work first, and the icons climb back up (#797) (4c40c043)

## [0.8.182] - 2026-10-13

### Added

- **dictation:** pause-ellipsis strip and on-device grammar cleanup (#791) (12641e94)

## [0.8.180] - 2026-10-13

### Added

- **models:** add Claude Sonnet 5.5, move Sonnet 5 to legacy (#711) (50fc1148)

## [0.8.179] - 2026-10-13

### Changed

- **cli:** warm spare at launch, so the first conversation starts warm (#795) (daaa97fa)

## [0.8.175] - 2026-10-12

### Fixed

- **macos:** restore hardened-runtime Contacts, Calendars and Location entitlements (#792) (cca36bf6)

## [0.8.174] - 2026-10-12

### Fixed

- **providers:** carry pasted images to the model on every provider (LAC-4183) (#734) (72b578a4)

## [0.8.173] - 2026-10-11

### Fixed

- **voice:** only Siri or provider voices; Your Mac's voice links to Read & Speak (#790) (97b32bec)

## [0.8.172] - 2026-10-11

### Added

- **mac-apps:** permission preflight, Continue before any system dialog (LAC-4234) (#789) (5897b06a)

## [0.8.171] - 2026-10-10

### Fixed

- **tts:** prefer Siri; Your Mac's voice speaks your Siri voice (#788) (0f4a8986)

## [0.8.170] - 2026-10-10

### Added

- **mac-apps:** Music, Maps, Shortcuts and Focus (LAC-4243) (#786) (be5245d2)

## [0.8.169] - 2026-10-10

### Added

- **mac-apps:** Messages, FaceTime, Mail, Notes with the Send gate (LAC-4236) (#784) (e2952948)

## [0.8.167] - 2026-10-10

### Added

- **pill:** past idle, the pill is always the text box (#787) (2a234cc8)

## [0.8.165] - 2026-10-10

### Added

- **cli:** serve the Mac apps tools over Juno's MCP server, gated (LAC-4233) (#765) (fe0825d9)

## [0.8.164] - 2026-10-10

### Fixed

- **voice:** always offer "Your Mac's voice" (#781) (713572c6)

## [0.8.163] - 2026-10-10

### Fixed

- **pill:** the text box stays a text box through every state (#782) (1f87fd2e)

## [0.8.162] - 2026-10-10

### Added

- stop the JSX prompt from demanding decoration (LAC-4177) (#733) (2cc3538a)

## [0.8.161] - 2026-10-10

### Fixed

- **pill:** hold the composer through a dictation's real tail, so the words land in it (#780) (e540d625)

## [0.8.160] - 2026-10-09

### Added

- **tray:** Center Floating Bar row, and act on the icon's press (#771) (f47651e3)

## [0.8.159] - 2026-10-09

### Fixed

- **pill:** a dictation into the composer keeps the composer, so the words land in it (#779) (20f72f78)

## [0.8.158] - 2026-10-09

### Fixed

- settings highlight outline shows, Your Mac's voice follows macOS 26 Read & Speak (#774) (68ef1d2d)

## [0.8.157] - 2026-10-09

### Fixed

- **bar:** overlays can never take the keyboard, so a drop leaves the bar on top (#776) (23252b84)

## [0.8.155] - 2026-10-09

### Fixed

- **test:** give the present-tense acknowledgement test the display field (main red since #772) (#777) (8cd87d7b)

## [0.8.154] - 2026-10-09

### Changed

- **voice:** speak local commands sooner (#775) (07fab33a)

## [0.8.153] - 2026-10-09

### Fixed

- **juno-cua:** walk the accessibility tree deep enough to reach web views (#770) (032fe990)

## [0.8.152] - 2026-10-09

### Fixed

- **settings:** owner QA on v0.8.146 (chips, highlight, Mac voice, speed) (#772) (efd5b2f5)

## [0.8.151] - 2026-10-09

### Added

- **computer:** app_controls, accessibility first on the direct API path (#750) (7b3b5381)

## [0.8.150] - 2026-10-09

### Changed

- **voice:** faster first audio on voice turns (#773) (4d232615)

## [0.8.149] - 2026-10-09

### Added

- **computer:** accessibility first, pixels last (#749) (e4142127)

## [0.8.148] - 2026-10-09

### Fixed

- **agent-actions:** expand ~ in OpenButton paths so Open Downloads opens Finder (#769) (ccd7680b)

## [0.8.147] - 2026-10-09

### Fixed

- **bar:** carry the bar with the cursor on every drag event, not the OS drag (#768) (f4f0d438)

## [0.8.146] - 2026-10-09

### Added

- juno:// links for Settings (navigation only) (#767) (b21b9b15)

## [0.8.145] - 2026-10-09

### Added

- **settings:** "open settings" follows the app you were in (#761) (f382070b)

## [0.8.144] - 2026-10-09

### Added

- **settings:** Juno can open, point at and change its own settings (#759) (93bd5af8)

## [0.8.143] - 2026-10-09

### Fixed

- **pill:** start the OS drag where the window is placed, reachable offline dot tooltip, no tooltips mid-drag (#766) (fe495d44)

## [0.8.142] - 2026-10-08

### Added

- **mac-apps:** Reminders, Calendar, Contacts via EventKit (LAC-4233) (#764) (eec921f1)

## [0.8.140] - 2026-10-08

### Fixed

- **intro:** smoke runs under the bar with no hole, both tones always (#763) (1f7ee44d)

## [0.8.138] - 2026-10-08

### Changed

- **startup:** build only the bar at launch, and show it sooner (#756) (84756844)

## [0.8.137] - 2026-10-08

### Added

- **greeting:** speak on the reveal's beat, from a render made at launch (#754) (860ca336)

## [0.8.136] - 2026-10-08

### Added

- **tts:** speak the Mac's voice in-process (AVSpeechSynthesizer) (#752) (e3943f0d)

## [0.8.135] - 2026-10-08

### Fixed

- **history:** save Juno's reply in every conversation (#758) (a070b731)

## [0.8.134] - 2026-10-08

### Fixed

- **cli:** separate text blocks so sentences around tool calls don't run together (#748) (8f8e341b)

## [0.8.132] - 2026-10-08

### Fixed

- **bar:** a fast drag keeps the spot pressed under the cursor (#755) (1b29dd72)

## [0.8.131] - 2026-10-08

### Added

- **pill:** status dot shows connection, offline reply, pill tooltips (#746) (318d99c8)

## [0.8.130] - 2026-10-08

### Fixed

- **bar:** startup fallback stands down while the reveal is bringing the bar on (#753) (3dae441e)

## [0.8.129] - 2026-10-08

### Fixed

- **intro:** drop the rim, make the smoke two-tone (#751) (e7df5495)

## [0.8.128] - 2026-10-08

### Added

- **voice:** speaking speed, and no speech instructions when Juno is silent (#747) (cfec7405)

### Fixed

- graceful failure when the network drops (model downloads resume, no raw errors) (#745) (cf624be6)

## [0.8.127] - 2026-10-08

### Fixed

- **settings:** sane min window sizes, wrapping rows, (?) info tips (#744) (06e2a790)

## [0.8.126] - 2026-10-08

### Added

- **bar:** outline the bar window in debug mode (#743) (1490534d)

## [0.8.125] - 2026-10-08

### Added

- **intro:** reveal the bar out of smoke on every launch, not only after setup (#742) (f7c228ce)

## [0.8.123] - 2026-10-08

### Fixed

- **bar:** align the glow border with the pill in the appearance picker (#739) (64fbe5b5)

## [0.8.122] - 2026-10-08

### Added

- **providers:** warm codex app-server session for ChatGPT-plan voice (#731) (41935d78)

## [0.8.121] - 2026-10-08

### Added

- **intro:** reveal the bar out of smoke the first time it appears (#737) (ee2b263c)

## [0.8.120] - 2026-10-08

### Changed

- **diag:** time Whisper setup apart from decode; log why a CLI process is replaced (#735) (10e6e4f2)

## [0.8.119] - 2026-10-08

### Fixed

- **bar:** drag the shape, not the stage; every bar drag audit defect (#732) (fbe353cd)

## [0.8.118] - 2026-10-08

### Added

- **providers:** Codex CLI provider + ChatGPT login detection (#698) (8f339041)

## [0.8.117] - 2026-10-08

### Changed

- the bar window class swap from #728 crashes Juno on drag (#729) (4a29f993)

## [0.8.116] - 2026-10-07

### Fixed

- **bar:** the Pill can be carried above the menu bar line while dragging (#728) (e5bd91f1)

## [0.8.115] - 2026-10-07

### Fixed

- **bar:** drag the Pill anywhere; wells right on a second display (#727) (ff06555b)

## [0.8.114] - 2026-10-07

### Changed

- **timing:** time typed turns too; drop the per-second permission log to debug (#725) (c520d827)

## [0.8.113] - 2026-10-07

### Fixed

- **bar:** drops land in the well the cursor points at, top row included (#726) (caa73bf9)

## [0.8.112] - 2026-10-06

### Changed

- **cli:** warm spare claude process so a new conversation's first turn starts warm (#723) (7937aa41)

## [0.8.111] - 2026-10-06

### Added

- **cursor:** agent cursor glow, ghost cursor in background mode, color setting (#722) (43bae66e)

## [0.8.110] - 2026-10-06

### Fixed

- **computer:** verified typing into the target window; background-only input pass (#721) (a70fcd84)

## [0.8.109] - 2026-10-06

### Fixed

- **voice:** dictation while the agent works keeps the run, and Juno's voice out of the mic (#720) (4bc3ebc0)

## [0.8.108] - 2026-10-06

### Fixed

- **bar:** Pill draws in one steady window per well, so nothing jumps (#719) (f49c49d0)

## [0.8.107] - 2026-10-06

### Fixed

- **onboarding:** teach the trigger, stop live work on restart, keep setup in front (#718) (57e5d16e)

## [0.8.106] - 2026-10-06

### Added

- **logging:** write Juno's log to ~/Library/Logs/Juno, one file per day (#717) (b8bf5b5f)

## [0.8.104] - 2026-10-05

### Changed

- **voice:** speak the first sentence as soon as it is written (#713) (c32eb6f8)

## [0.8.103] - 2026-10-05

### Changed

- **dictation:** streaming commit, decode only the tail on release (#714) (7600cb74)
- **voice:** per-turn stage timing, persistent Claude session on by default (#715) (f5b4ce12)

## [0.8.100] - 2026-10-04

### Fixed

- **context:** never press Cmd+C to read the selection (#709) (e5df6af1)

## [0.8.99] - 2026-10-04

### Fixed

- **voice:** stop the microphone itself when a recording ends (#708) (6a49b3f2)

## [0.8.98] - 2026-10-04

### Fixed

- **onboarding:** the demo follows the person's own trigger and never rewrites it (#707) (f89ee83f)

## [0.8.97] - 2026-10-04

### Fixed

- **triggers:** record any modifier chord, and find the globe key instead of asking (#706) (0bbfdc59)

## [0.8.96] - 2026-10-04

### Fixed

- **voice:** one voice everywhere; an unchosen stored Mac voice gives way to the Mac's own (#704) (840ea519)

## [0.8.95] - 2026-10-04

### Fixed

- **notifications:** post through UNUserNotificationCenter, show banners while frontmost (#705) (52ed1772)

## [0.8.94] - 2026-10-04

### Added

- **appearance:** hide Bar and Studio, make Pill the default (#703) (e272fc7f)

## [0.8.93] - 2026-10-04

### Fixed

- **triggers:** a quick hold can no longer leave Juno stuck listening (#702) (168c2172)

## [0.8.92] - 2026-10-04

### Fixed

- **providers:** read provider settings field by field (#701) (006062e0)

## [0.8.91] - 2026-10-04

### Fixed

- **settings:** a settings file can no longer be damaged (#700) (b9020a85)

## [0.8.90] - 2026-10-04

### Fixed

- **providers:** subscription choice never needs an API key, no-provider error in plain words (#697) (a5a7fbf6)

## [0.8.89] - 2026-10-04

### Fixed

- **menu:** Developer Tools only in a local development build (#696) (e6ca2c58)

## [0.8.88] - 2026-10-04

### Fixed

- **tray:** working New Chat, honest voice rows, bar right-click menu (#695) (b5f06581)

## [0.8.87] - 2026-10-04

### Fixed

- **voice:** Send in every recording state, and every end of a voice turn closes the mic (#694) (41acc746)

## [0.8.86] - 2026-10-04

### Fixed

- **settings:** order, labels, and defaults (#692) (6ed54e45)

## [0.8.84] - 2026-10-04

### Fixed

- **voice:** default to the Mac's own voice (Siri); remove Add Voices (#693) (92af6b40)

## [0.8.83] - 2026-10-04

### Fixed

- **onboarding:** light the globe key on the first press (#690) (57718205)

## [0.8.82] - 2026-10-04

### Added

- **triggers:** Fn hold window, Right Option and Control holds, no-Fn fallback (#689) (4210b1aa)

## [0.8.81] - 2026-10-03

### Fixed

- **triggers:** remove both double-tap gestures, add the Fn+Control chord (LAC-4070) (#688) (837dcfc3)

## [0.8.80] - 2026-10-03

### Fixed

- **voice:** release the mic when voice activation is off, gate wake phrases for launch (#687) (f9e6c359)

## [0.8.79] - 2026-10-03

### Fixed

- **settings:** General keeps only startup and the look (#686) (cdc6dabf)

## [0.8.78] - 2026-10-03

### Added

- **avatar:** default look, hover controls, and a mouth that moves with Juno's real voice (#684) (f92529ac)

## [0.8.75] - 2026-10-02

### Fixed

- **island:** Escape deadlock, hover controls, drag, and a way back to the answer (#682) (e85db84f)

## [0.8.73] - 2026-10-02

### Fixed

- **voice:** fast defaults, Kokoro kept warm, a voice choice that sticks (#678) (18a8df0d)

## [0.8.72] - 2026-10-02

### Fixed

- **bar:** Island is the default look, and its shadow fits its window (#679) (4c84708c)

## [0.8.69] - 2026-10-02

### Fixed

- **dictation:** partials on every microphone, and a session that always ends (#668) (6182d82a)

## [0.8.68] - 2026-10-02

### Fixed

- show what this Mac can do, with the control that changes it (#673) (fd4f5694)

## [0.8.67] - 2026-10-02

### Fixed

- **security:** one path gate for every file-touching command (#672) (9055705a)

## [0.8.66] - 2026-10-02

### Fixed

- put the file tools back inside the approval gate, and pin the names (#667) (af85dbec)

## [0.8.64] - 2026-10-01

### Fixed

- **timer:** make the shipping screen and file monitors honest, bounded and stoppable (#670) (13a021e1)

## [0.8.63] - 2026-10-01

### Fixed

- delete the second, ungated agent executor instead of gating it (#671) (68ae4513)

## [0.8.62] - 2026-10-01

### Fixed

- **audio:** the default voice engine needs no API key (#669) (cd133a58)

## [0.8.61] - 2026-10-01

### Fixed

- a reset lands on a provider that works, and the UI shows it (#661) (675cd31e)

## [0.8.58] - 2026-10-01

### Fixed

- **bar:** one Escape, shared by every appearance, always back to idle (#664) (076d5510)

## [0.8.57] - 2026-10-01

### Fixed

- **notifications:** the test button reports what happened, and the row stops saying "allowed" (#663) (65507bb7)

## [0.8.55] - 2026-10-01

### Fixed

- **settings:** a trigger conflict is a field state, not a remembered refusal (#662) (b3bd40ab)

## [0.8.54] - 2026-10-01

### Added

- show the screenshots a turn took, in the chat (#657) (99b55f53)

## [0.8.53] - 2026-10-01

### Fixed

- **macos:** the floating bar decides whether it is on top, and settings wins (#658) (5546f3a4)

## [0.8.50] - 2026-10-01

### Added

- **bar:** every appearance drops into a gravity well, not just the Pill (#654) (447e4825)

### Fixed

- **permissions:** the connector gate allows by default (#655) (77e38171)

## [0.8.48] - 2026-10-01

### Fixed

- **constants:** the generator cannot ship a wrong value, and cannot skip one quietly (#651) (17e84177)
- **triggers:** a gesture is a trigger, not a mode of one (LAC-4070) (#650) (90a0e267)

## [0.8.46] - 2026-10-01

### Fixed

- **permissions:** one shell parser, and deleting goes to the Trash (#648) (5550d864)

## [0.8.45] - 2026-10-01

### Fixed

- **macos:** settings comes to the front, and Juno owns the permission moment (#647) (77b2aa19)

## [0.8.44] - 2026-10-01

### Fixed

- **agent:** report what Juno observed, not that a command was sent (#646) (ef25bbdb)

## [0.8.43] - 2026-10-01

### Fixed

- **permissions:** one decision, three named modes, and no prompt for sleep (#645) (d555d930)
- **voice:** listen on a microphone with any channel count (#643) (02bbbd7b)

## [0.8.42] - 2026-10-01

### Fixed

- **chat:** collapse the thinking panel, and keep tool calls in development (#644) (1c0177b0)

## [0.8.40] - 2026-09-30

### Added

- **bar:** Island and Avatar react to your voice level (#642) (552e0a7c)

## [0.8.39] - 2026-09-30

### Added

- **voice:** answer the send-approval prompt by voice, yes/no (LAC-4066) (#641) (cd3dbc0d)

## [0.8.37] - 2026-09-30

### Fixed

- **menu:** Visit Website opens junebug.ai (#639) (5d0f010e)

## [0.8.36] - 2026-09-30

### Fixed

- **bar:** feed audioLevel from the voice plugin so waveforms move while you speak (#634) (6d959fb7)

## [0.8.35] - 2026-09-30

### Added

- **bar:** Avatar rebuilt as a character with speech bubbles (#633) (995f946f)

## [0.8.34] - 2026-09-30

### Added

- **demo:** call a demo build "Juno Demo" on screen (#637) (b6b44bc6)

## [0.8.33] - 2026-09-30

### Added

- **bar:** Halo rebuilt as a ring that measures the turn (#632) (42ba2e86)

## [0.8.31] - 2026-09-30

### Added

- **bar:** Orb rebuilt as a presence, state told by the orb itself (#630) (fa210ca0)

## [0.8.30] - 2026-09-30

### Fixed

- **studio:** do not read the spoken sentence twice (#635) (454daa0e)

## [0.8.29] - 2026-09-30

### Added

- **bar:** Bar rebuilt as the narrator, a timeline of the turn (#631) (86ee5315)

## [0.8.28] - 2026-09-30

### Fixed

- **pill:** every jump and flash on self-resize, with a ledger (#629) (3ad51ef0)

## [0.8.27] - 2026-09-30

### Added

- **bar:** Studio rebuilt as a recording studio, waveform and script (#628) (f03343b6)

## [0.8.26] - 2026-09-30

### Added

- **router:** smart routing beta, plus real orchestrator task timeouts (#624) (2d87cb59)
- **agent:** speak first and render components while the reply streams (#626) (606838b3)
- **local-intents:** instant system, timer and app commands (#625) (a11da515)

## [0.8.25] - 2026-09-30

### Added

- **updates:** Juno keeps itself current, on a channel that can see our builds (#623) (8cef2e2e)

## [0.8.24] - 2026-09-30

### Fixed

- **settings:** sync agent mode between Settings and chat pane (#622) (8997199c)

## [0.8.23] - 2026-09-30

### Added

- **bench:** record any bar appearance as an MP4; centre the island in its window (#620) (c29135fd)

## [0.8.22] - 2026-09-30

### Added

- **triggers:** double tap for hands-free, drop single-tap on hold keys (phase 1) (LAC-4070) (#619) (b877b8c5)

## [0.8.20] - 2026-09-30

### Added

- **cli:** ask before Juno sends — per-send approval for connector writes (LAC-4058) (#614) (cce7fcf5)

## [0.8.19] - 2026-09-30

### Added

- **bar:** Island rebuilt as one window that grows to hold the answer (#618) (0710e153)

## [0.8.18] - 2026-09-30

### Added

- **claude-cli:** make --strict-mcp-config a setting, default off (LAC-4056) (#610) (4f19676b)

### Fixed

- **claude-cli:** root every claude spawn at the home directory (#613) (9a8696d6)
- **security:** cap platform wait() and stop it starving the Tokio executor (LAC-4069) (#617) (12c387f8)

## [0.8.16] - 2026-09-29

### Changed

- **voice:** reuse ONNX Runtime's optimised graph instead of rebuilding it (#615) (185bd1b4)

## [0.8.14] - 2026-09-29

### Added

- **triggers:** tap to keep going hands-free, key caps, record-on-release (slice 3) (#611) (b00ddb5c)

## [0.8.12] - 2026-09-29

### Fixed

- **dictation:** boot the STT engine the person saved, not Whisper first (#609) (df62e81d)

## [0.8.10] - 2026-09-29

### Added

- **settings:** persistent Claude CLI session as a beta toggle under Advanced (LAC-4025) (#597) (69f66cfa)

## [0.8.9] - 2026-09-29

### Changed

- **anthropic:** cache the conversation prefix, with a 1-hour TTL on the stable breakpoints (#598) (3944d4f9)

## [0.8.7] - 2026-09-29

### Added

- **settings:** fewer switches, immediate apply, reachable search (slice 2) (#606) (56d94f36)

## [0.8.6] - 2026-09-29

### Added

- **settings:** live appearance picker and outcome-first copy (#604) (7119fda7)

## [0.8.5] - 2026-09-29

### Changed

- **startup:** stop ONNX Runtime burying the log, and write down two traps (#605) (318c74d7)

## [0.8.4] - 2026-09-29

### Fixed

- **dictation:** stop Text Input Services killing the app on paste (#603) (62b33d4b)

## [0.8.2] - 2026-09-28

### Added

- The floating bar has a React Orb appearance, built on ogl, with per-state hue, intensity, and audio reactivity (#570)
- The three.js orb, now named ElevenLabs Orb, carries matched colors and motion for every bar state (#570)
- Settings can show or hide the menu bar tray icon and the glowing bar border (#570)
- Dictation can stream provisional text while you speak, behind an advanced setting. The audio thread keeps a ten second sliding window and emits cumulative partials about every 600ms, drawn dimmed until the final decode replaces them. Partials are display only and never typed.
- A Models settings pane holds the dictation model and the assistant model in one place: Fast, Balanced, and Most accurate tier cards over Whisper tiny.en, large-v3-turbo, and large-v3, with inline download state and an arm64-gated on-device Parakeet option
- Whisper large-v3 joins the model catalog
- Settings > Models is one dictation-model list with a single action per row: Download, progress with cancel, Use, Active. The full catalog sits under Advanced, trash appears only on downloaded inactive models, and the bundled tiny.en is never deletable. Onboarding offers the download. (#578)
- Dictation can insert text without touching your clipboard, through unicode events posted to the focused process, with paste and per-character fallbacks. Copy to clipboard is now its own toggle. (LAC-3993, #571)
- Claude Opus 5.5 joins the model catalog. Anthropic serves its computer use only through a newer tool format that Juno does not send yet, so for now it answers questions but cannot drive the desktop, and the model list says exactly that rather than calling it a chat model.

### Changed

- The orb's perlin-noise texture is vendored into the bundle, so the orb renders offline (#570)
- A thin white separation halo replaces the black depth halo behind the bar, sized to stay inside the bar window (#570)
- Your speech to text provider persists to the central store and is honored at startup
- Each model carries one capability table, verified against the provider docs, replacing four hand-maintained model-ID lists and a `supports_computer_use` flag that was true for every model in the catalog and put a Computer Use badge on every row. (#580)
- The frontend moves to React 19, TypeScript 7, and Vite 8. No version bump and no tag: the release is held for one production build and a full QA pass. (#574)
- The Vite dev server stops watching in-repo agent worktrees, so another agent editing files there no longer spams a QA session with reloads. (#575)
- The assistant defaults to Claude Fable 5.1 again. The previous default, Claude Opus 5, is one of Anthropic's legacy models, and the capability table could not tell "legacy" apart from "supports the newer computer-use toolset" because both lived in one field. They are separate now, every row was re-checked against Anthropic's docs, and the model list follows Anthropic's own split: Fable 5.1, Opus 5.5, Sonnet 5 and Haiku 4.5 are offered, and Fable 5, Opus 5, Opus 4.8 and the 4.x models sit behind Advanced.
- OpenAI's computer-use-preview model is gone from the model list. OpenAI shut it down on 2026-07-23.

### Fixed

- The flame border stops biting inward when melt is zero, so the bar keeps a clean outline (#570)
- The main window's voice state receives the transcript again. The voice plugin emits `{ text }` and both listeners were reading the payload as a plain string.
- The live transcription setting survives the voice plugin's controller swap. The plugin builds a fresh controller once its speech to text engine loads, and every constructor hardcoded the flag off. (#579)
- The example prompts on an empty chat send instead of doing nothing, in the main window and in the bar's chat pane, and wait behind a loader while the backend connects. (#572, #576)
- The empty chat state scrolls, so the development commands drawer is reachable inside the bar pane. (#577)

## [0.7.3] - 2026-09-22

### Added

- A static depth halo sits behind the floating bar and chat pane, so a black bar stays visible on a dark wallpaper (#569)

### Fixed

- Transcripts rewrite "Juneau" back to "Juno", since Whisper knows the Alaska capital and not the assistant (#569)
- The chat stays pinned to the bottom when you submit. The self-scroll guard widened from a single flag to a short time window, so a burst of layout writes no longer reads as you scrolling away. (#569)

## [0.7.2] - 2026-09-22

### Added

- Juno mutes the always-listening microphone while she speaks, so her own text to speech cannot wake her (#567)
- A wake chime plays the instant a wake phrase lands, before the request is captured (#567)
- The screen edges glow in system blue while Juno captures a spoken request (#567)
- You can quit Juno by voice with "quit", "exit", "goodbye", or "shut down". A bare "stop" or "cancel" still only disarms listening, so quitting is never a surprise. (#567)
- The bar's border lights with a flame that holds a color per state: blue for Juno listening or working, green for your dictation, red for an error (#568)
- Builds sign and notarize locally, and a build that cannot sign fails rather than producing an unsigned app (#560)
- Demo builds are built, signed, and notarized in CI from a Demo build workflow, with the DMG attached to the run and optionally pushed to the private blob store (#564)
- Juno introduces herself by voice once when onboarding ends, naming the activation key that was actually bound (#561)
- An unlinked floating-bar state harness at `/__bar-harness` exercises every bar state without the backend (#565)

### Changed

- The updater signing key is regenerated without a password. Installs on the old key will not auto-update across this change. (#563)

### Removed

- The dead second copy of the shortcut dispatcher is gone, along with the legacy store it read from (#561)

### Fixed

- The Claude CLI session resumes per conversation, so a follow-up message continues the conversation instead of starting a new agent every turn (#562)
- Whole-utterance sound annotations such as "(upbeat music)" are dropped instead of typed into the document (#562)
- Trigger conflicts check against the triggers store, so a row no longer reports a conflict with its own binding and block its own rebinding (#561)
- Mouse control and notification settings accept the argument names the frontend actually sends, which had made both toggles fail silently (#562)
- The settings window comes back after you turn the Dock icon off, which used to close the window holding the switch (#562)
- Sending a message scrolls to it (#559)
- The bar's gravity wells stay in place while the bar resizes (#566)
- The always-listening agent path runs the same one-second dedup as every other submit path, so a stray re-fire cannot stack a second agent run (#567)
- Juno waits until the bar is on screen before she speaks her greeting (#562)

## [0.7.1] - 2026-09-20

0.7.1 is about Juno working without taking the machine away from you. The agent reaches other apps through accessibility actions and events posted to the target process, so you can keep typing while she works, and she asks before she touches the physical mouse. The release also brings demo builds that carry their own key, a waveform menu bar icon, the native share sheet for chats, and about thirty fixes from the first week of hardware testing.

### Added

- The agent works in the background through accessibility actions and events posted to the target process, so you can keep typing while Juno works (#547)
- Juno asks before taking the physical mouse, and says so on screen while she has it (#547)
- You can hide Juno's Dock icon and run her from the menu bar alone (#547)
- The menu bar icon is a five-bar waveform whose state reads from its shape rather than its color, with frames for idle, armed, recording, transcribing, agent, paused, and error. The first tray menu row and the tooltip name the state in words. (#549)
- The Claude CLI provider reaches Juno's computer-use tools through the juno-cua MCP server, instead of falling back to cliclick over Bash (#496)
- Demo copies of Juno carry their own compiled-in Anthropic key, bundle under a separate identifier so they install beside a normal Juno, and tell the recipient when the demo budget ends (#550, #551)
- Your own key takes precedence over the demo key, so adding a key to a demo copy stops it spending the demo budget (#550)
- Settings shows a Demo access row naming the cohort, so a build in the wild traces back to the key that can revoke it (#550)
- Holding Fn is a push-to-talk binding (#551)
- The floating bar has a composer, and the bar grows as the text grows (#551, #553)
- You can share or export a chat through the native macOS share sheet, with Save as Markdown and Save as HTML as Juno services inside it (#545)
- An export has the same shape every time: front matter, a title taken from your question, and Asked, Spoken, Written, and Generated sections (#545)
- Copy flips to a check for a second and a half and writes through the native pasteboard, since WebKit refuses `navigator.clipboard` in a window that is never key (#545)
- Copy takes the reply as read, meaning spoken lines, prose, and the words inside generated components, and never the `<TTS>` markers or the JSX (#545)
- The chat pane header reaches Open in window and Settings, and the hover pill offers Reopen chat once you have closed a conversation (#545)
- A ring drawn around the cursor replaces pointer scaling while the agent has control (#551)
- Cmd+W closes a window. The menu had no Close item, so it was inert everywhere. (#558)
- A permissions diagnostic reports what macOS actually thinks, in five states rather than a boolean, and refuses to read Juno's own cached answer (#558)
- You can reset a single permission from the debug toggle (#558)

### Changed

- Voice is one trigger method alongside key and mouse bindings, rather than a subsystem of its own (#555)
- Each macOS permission is asked for at the point it is needed instead of all at once during setup (#550)
- One event fires per agent phase, so nothing has to infer what "agent active" means (#557)
- The X means one thing everywhere: stop what is happening and go back to rest. The composer, the voice row, wake capture, driving, and working all call the same function, and the arrow still commits, so dictation is still typed. (#555)
- A voice session has an identity. There is one microphone, so there is at most one session: every start registers one, every stop claims it, and a claim that does not match is refused rather than acted on. (#556)
- Fn is a keyboard binding rather than its own kind of trigger, and older settings migrate on read (#558)
- Wake word matching is phonetic, so "juneau" reaches "juno" without anyone spelling homophones by hand. Vowels are kept on purpose, because dropping them the way Soundex does collapses juno, june, john, and jane onto one key. (#558)
- Each window is described once, in `tauri.conf.json`, so a window Juno rebuilds is indistinguishable from one Tauri made at startup (#558)
- shiki carries a curated grammar set, which cuts the frontend bundle (#541)

### Removed

- The abandoned settings redesign left behind in the codebase is gone (#548)
- The keyboard shortcuts pane is retired. Escape and Cmd+Comma keep their behavior as constants, normalized on read, so an older build's custom value cannot outlive the decision. (#555)
- The global voice activation shortcut is deleted outright, so its combination is claimable again (#555)
- The silent save to Downloads is gone, replaced by the share sheet's save panel (#545)
- The second text to speech implementation is deleted. Rust plays audio through afplay. (#558)

### Fixed

- `<TTS>` blocks are spoken from every provider; previously only the Anthropic API path spoke them (#544)
- A dictation transcript is typed at the cursor instead of being handed to the agent (#553)
- Stored voice triggers re-register at startup, so a saved wake phrase still listens after a restart (#555)
- A wake phrase survives the speech to text model loading late. A ready watcher re-applies the triggers, and it is armed before the first attempt so the engine cannot become ready in the gap. (#555)
- Cancel cancels. Both cancel paths called `stop_dictation`, which finalises and types what you had just abandoned. (#555)
- Releasing a held key no longer resurrects a cancelled session and submits it (#555)
- A coordinated stop re-arms the wake phrase from the stored triggers instead of revoking it until the next launch (#555)
- A trigger with no binding can never fire, so it no longer persists claiming to be on (#555)
- A trigger switches back on after you record a key, instead of staying off forever and reading as unbindable (#558)
- The tray icon is re-asserted as a template image after every icon change, so it stops rendering flat black on a dark menu bar (#553)
- Adding a trigger that already exists reports the collision instead of dropping the row and returning success (#553)
- Onboarding auto-grant registers the right row and checks real Input Monitoring state (#543)
- The bar's snap wells keep their place across displays, and a wide screen offers five stops (#546)
- The bar opens where you left it. Rust restores the stored well while the window is still hidden, instead of letting macOS cascade the window to mid-screen. (#558)
- The composer opens one row tall instead of several (#558)
- The pill stays where it is on hover. Well anchoring pinned a screen edge while the pill is centred in its window, so every hover teleported it 38px sideways and every collapse teleported it back. (#558)
- A quickly spoken "juno" is heard. Detection needed a full second of continuous speech, and the word takes about 450ms. (#558)
- The settings window keeps its transparency, shadow, and title bar style after a rebuild, instead of coming back opaque (#558)
- A typed agent run lights the tray. The single start site announced nothing, and every typed run goes through it. (#556)
- A spoken media command no longer animates the tray for an agent that was never asked to run (#556)
- A transcript with no owner is dropped with a warning instead of going to whichever session happened to be current when the text landed (#556)
- A transcription error stops recovering by committing whatever the failing engine managed to hear (#556)
- The composer mic targets the agent and says so. It was labelled "switch to dictation" while dictation types into whatever has focus, which is useless from inside Juno's own composer. (#558)
- The build script looks in the workspace target directory. The guard meant to stop an Anthropic key shipping inside a public build had been reporting success without reading a byte of the binary, and the artifact naming never ran. (#554)
- A build no longer reports success when tauri really failed, or failure when tauri exited non-zero after writing both bundles (#554)

## [0.7.0] - 2026-09-12

0.7.0 is the release where the floating bar became Juno's whole interface. The bar hosts the chat, shrinks to a pill when idle, snaps into magnetic wells, and follows your cursor across displays. Around it sit a unified trigger model that replaced fixed shortcuts, a Settings window rebuilt to match macOS System Settings, a native setup assistant, parallel agent sessions, conversation history that survives a restart, and local engines for both speech to text and text to speech. A security audit ran against the whole app and closed before the tag.

### Added

- The floating bar hosts the chat pane: a pill until you ask something, then the response streams in below it (#508)
- The idle bar is a small pill that grows on hover into mic and type buttons, and drags from anywhere (#510)
- The bar drags on the first click, even when Juno is not the active app (#509)
- The bar drags freely and snaps into magnetic wells on release, with a drop-well indicator that dims the screen and cuts clear holes where the bar can land, and a dock-aware pane (#513, #517, #523)
- A fresh launch parks the bar in the top-right well, and a saved position re-snaps to the nearest current well, so a remembered spot survives a resolution or monitor change (#523)
- The bar follows your cursor across displays (#528)
- You can reopen the chat pane from the tray, close it with a global Escape, and keep the history across opens (#526)
- The response view scrolls to the bottom as new messages stream in (#478)
- A unified trigger model replaces fixed shortcuts, pairing a method (push-to-talk, toggle, voice) with a target (agent or dictation) (#520, #521)
- A voice trigger listens for a wake phrase with an optional "hey" prefix, so "juno" reaches the agent and "transcribe" reaches dictation (#520)
- A global voice activation shortcut, Option+Shift+V, starts recording from anywhere without Juno focused (LAC-1420)
- Conversation history persists across launches, with a browser and reload (#527)
- The Settings window matches macOS System Settings, with sidebar vibrancy, inset traffic lights, row-level search that deep-links to the matching row, and an advanced toggle that hides the rest by default (#512, #505, #517)
- Onboarding is a native setup assistant with permission auto-grant, live shortcut demos, hand-drawn macOS glyphs, and a system palette (#529, #531)
- Onboarding polls macOS permissions once a second and advances the moment one is granted, and the state stays live on every step rather than only the permissions step (LAC-1862, LAC-1880)
- A permission dialog is asked for once per launch. Later clicks open System Settings instead of asking again. (#458)
- Several agent sessions run at once, with a session registry, an input arbiter, per-session cursors in an eight-slot identity palette, a roster strip, and a session switcher (LAC-1432)
- A background session posts a macOS notification when it finishes or fails, and Escape cancels only the focused session (LAC-1432)
- Automations run on a schedule, gated behind a high-risk confirmation because they re-execute unattended with full tool access (#476)
- Skill names complete as you type, fuzzy matched, in the bar and the main chat input (#480, #481)
- Agent memory persists across sessions (LAC-1429)
- Juno asks for human confirmation before a risky action (LAC-1427)
- Companion mode observes without acting, with a hard tool boundary (LAC-1411)
- Clicks go through the macOS accessibility tree by default and fall back to coordinates, and events post straight to the target process (LAC-1484, LAC-1487)
- A full-screen cursor overlay draws a Juno cursor sprite with per-state animations (#435)
- Juno highlights the element she is about to act on before a computer-use action (#475)
- Juno can point at something while she talks. A `[POINT:x,y:label:screenN]` tag in her reply flies a labelled cursor there on a bezier arc, and the tag is stripped from the text you read. (LAC-1418)
- Speech to text sits behind a provider interface, with Parakeet as an engine (#448)
- Kokoro-82M, Chatterbox, and Supertonic are local text to speech providers, and Whisper v3-turbo becomes the transcription default (LAC-1508, LAC-2050, LAC-1503)
- A live audio waveform draws while you record (#422)
- Agent replies render live React components, starting with a NowPlayingCard that reads real Spotify and Apple Music state and drives the player, plus a collapsed `<Why>` rationale block (#499, #503, #506)
- Playback commands answer locally. "Pause Spotify", "skip this song", and "what's playing?" run one AppleScript call inside `submit_query` rather than a model round trip. (#503)
- Claude Opus 5 becomes the default Anthropic model, then Fable 5.1, alongside Claude Sonnet 5 and Opus 4.8 (#492, #498, #472)
- Thinking models get an adaptive thinking summary on 4.6 and newer, and a server-side fallback so a safety-classifier refusal is retried instead of surfacing as an error (#498)
- TLS sessions warm before Anthropic API calls, which cuts first-request latency (#428)
- Onboarding asks about your role and work type, and offers a Claude CLI connect card as the primary way in (LAC-1428, LAC-1953)
- `browser_extract_content` takes a `property` option (LAC-3055)
- The macOS permissions check is cached for five seconds (#440)

### Changed

- chromiumoxide over the Chrome DevTools Protocol replaces the abandoned `playwright` crate
- Every query entry point routes through one submission pipeline (#497)
- Orchestrated queries register in the parallel-session registry, so the roster shows what a specialist agent is doing (#490)
- Escape is watched with a passive NSEvent monitor instead of being claimed as an exclusive hotkey, so other apps still receive it (#507)
- The Anthropic default `max_tokens` rises from 4096 to 16384, since component-rich replies were truncating mid-card (#498)
- The cloud connector is off by default. The hosted backend is down, and the app reconnect-looped at every launch. (#498)
- Sound cues play on the key edge rather than after audio setup or after Whisper finalizes, and resolved sound paths are cached, so starting and stopping dictation feels immediate (#519)
- Releases are Apple Silicon only
- Settings state is shared through one React context instead of each mount making its own IPC round trip
- The Rust toolchain is pinned, and rustfmt and clippy are gated in CI
- The repository is scanned with CodeQL on every push (#437)
- Verbose init logging drops from info to debug (#444)

### Removed

- The chat-based onboarding system the setup assistant replaced is gone (#533)
- Retired Claude models are gone from the provider definitions (#493)
- 14MB of unreferenced marketing PNGs leave the bundle (#530)

### Fixed

- Escape cancels the Claude CLI subprocess, now that the session cancellation token reaches the provider (#495)
- Multi-step tasks work again on thinking models. Thinking and redacted_thinking blocks are captured and replayed verbatim on the assistant turn that issued the tool calls, which the API rejects when they are dropped. (#498)
- Finishing a browser session no longer closes your browser. Cleanup and `Drop` called `browser.close()` over an attach, which terminates every Chrome window and tab you had open.
- A dropped clone of the browser controller no longer tears down the browser that every surviving clone is still using, and only pages Juno opened are closed
- MCP servers that fail to start are removed instead of left disabled, and that decision persists through the race that used to lose it (#413, #414, #409)
- ScreenCaptureKit captures exclude Juno's own windows (#418)
- Screenshots are sized to the model in use across the whole capture pipeline (#425)
- Onboarding state stops flapping when the frontend mounts, and chat input unblocks on complete or skip (#441, LAC-2072)
- The system cursor is restored on quit, and the reference counting that left it scaled is fixed (LAC-1078)
- The floating bar toggles from the menu, now that the event reaches the window manager (#491)
- The settings sidebar keeps a fixed width across panes (#469)
- Shortcut chips stop overlapping their descriptions (#504)
- Any JSX component tag in a reply is detected, instead of matching an allowlist that had been stripping NowPlayingCard (#501)
- NowPlayingCard shows Spotify artwork, now that the webview CSP allows the image host, and falls back to a music icon rather than an empty box (#502)
- The compact and hover bar sizes apply in one `setFrame`, so the pill no longer snaps sideways for a frame during the transition (#525)
- The status dot stops jumping when the pill grows on hover, and the window keeps one height and anchor across both idle layouts (#511)
- The bar leaves its listening state the moment you stop from the keyboard, and shows the transcribing state while speech to text finalizes (#524)
- Per-button hover works while Juno is unfocused (#524)
- Sound cues stop blocking the async runtime for the length of the clip (#518)
- Adding a trigger no longer flashes back to the previous list. A trigger with no binding yet persists as unconfigured. (#522)
- A toggle agent trigger stops and submits on the second tap (#522)
- Overlays stay visible above full-screen apps and never pull keyboard focus from the app you are using (LAC-1413)
- The `tool_choice` and screenshot token settings persist, and the bar reads real text to speech state instead of fabricated voice fields (#538)
- Juno's Info.plist merges correctly. The bundle had been shipping with no CFBundleIdentifier, which reset your permission grants on every update. (#532)
- The onboarding window stops flashing on launch (#532)
- An ActionButton command that does not exist routes through the agent instead of failing (LAC-2461)

### Security

- Cloud auth fails closed, spawning an MCP server needs your approval, and the entitlements are cleaned up (#534)
- A shell injection path in the agent is closed, and the file-write workspace boundary is enforced (#535)
- The browser runs behind sandbox flags, selector injection is closed, URL schemes are restricted, and the Gemini key no longer rides in the header it was leaking through (#537)
- Safari JavaScript execution goes through the approval flow (#539, #540)
- Strings truncate on character boundaries, and the panicking `expect` calls are gone from the Rust backend (#536)
- vite, react-router, and @babel/core are upgraded past their open advisories (#487)

## [0.6.0] - 2026-05-15

0.6.0 gives the agent a way to watch without touching anything, and teaches it to look before it acts. Companion mode is enforced at the tool boundary, window titles reach the agent's system context, and the system cursor grows while the agent has control. Releases move onto ShipEx.

### Added

- Companion mode watches without touching anything, enforced at the tool boundary
- A `list_visible_windows` tool reports open windows, and window titles reach the agent's system context (LAC-1199, LAC-1198)
- The system prompt tells the agent to observe before acting (#407)
- The system cursor grows while the agent has control

### Changed

- The screenshot is captured in parallel with speech-to-text finalization when you release push-to-talk (#424)
- ShipEx replaces the custom release script

### Removed

- macOS window vibrancy and the remote-control GitHub OAuth flow from 0.5.3 are reverted

### Fixed

- MCP servers that were configured by default but never existed are dropped (#409)

## [0.5.3] - 2026-05-11

### Added

- In-app updates ship through tauri-plugin-updater and a GitHub Actions release pipeline
- macOS windows gain vibrancy, and a GitHub OAuth flow covers remote control (#389, #390)

## [0.5.1] - 2026-04-30

### Added

- The agent runs through the Claude CLI as a provider, so a Claude subscription works without an API key (#398)
- Every click hit-tests the macOS accessibility tree and presses the element semantically when one is found, falling back to a coordinate click otherwise (#402)
- The project is licensed under FSL-1.1-MIT

### Fixed

- Microphone permission is asked for through one code path, so macOS stops showing the dialog repeatedly (#401)
- A running agent cancels reliably, the text-to-speech process is tracked by PID, and the browser is cleaned up on exit (#401)

## [0.4.13] - 2026-03-27

### Added

- One script cuts the Tauri, juno-cua, npm, and Homebrew releases

### Fixed

- A build script links the Swift runtime path for juno-cua
- Transcription markers filter through one shared `filter_transcription_text()` rather than several copies

## [0.4.11] - 2026-03-25

### Added

- juno-cua is a headless CLI that exposes computer-use tools as subcommands with JSON output: screenshot, click, type, key press, scroll, app and URL opening, accessibility tree reads, element search, and clipboard access (#387)
- Onboarding asks for an API key as a step (#386)

### Changed

- The floating bar and capabilities screens are interactive onboarding steps (#392)

### Removed

- Stale files are gone: `actions.rs`, the websocket test harness, and unused configs (#391)

### Fixed

- screencapturekit moves to 1.5.4 so x86_64 cross-compilation succeeds (#393)

## [0.4.9] - 2026-02-16

### Fixed

- Escape stops the agent reliably, where it had been blocking other apps without ending the run

## [0.4.7] - 2026-02-12

### Added

- Juno runs headlessly, with a test harness and CLI stubs
- Agent responses render through tri-modal UI components
- The bar appearance switches from General settings (#374)
- MCP settings open the MCP config directory, and diagnostics report a broken configuration
- The permissions screen sits on a shared permissions service (#383)

### Fixed

- Roughly 40 Rust backend bugs are fixed and the clippy warnings cleared across the app, the OS-level MCP server, and the voice transcription plugin
- Roughly 68 frontend TypeScript bugs are fixed across six audit passes
- Tool calls that arrive with an `end_turn` stop reason execute instead of being printed into the chat
- Computer-use tasks force single-agent mode, and `submit_query` runs the agent directly again

### Security

- A Content Security Policy is enabled in `tauri.conf.json`

## [0.4.1.2] - 2025-06-29

### Fixed

- Text-to-speech requests run asynchronously, closing a race that dropped or doubled speech
- Base64 decoding of text-to-speech audio is fixed

## [0.4.1.1] - 2025-06-29

### Changed

- Screenshots scale to the standard resolutions the Anthropic Computer Use API expects

## [0.4.1] - 2025-06-28

### Changed

- Configuration and error message templates live in one centralized module, replacing hardcoded strings across providers, settings, and the Anthropic path

### Fixed

- Agent memory trims aggressively, so a long run stops overflowing the model's context window

## [0.4.0] - 2025-06-24

### Added

- Debug command handlers and shared frontend modules cover formatting, validation, and development helpers

### Changed

- The agent runner loop is rewritten, and the mouse, filesystem, text editor, element, window, and shell command handlers validate their arguments

## [0.3.8] - 2025-06-23

### Added

- A desktop cursor overlay shows where the agent is pointing
- The developer tools gain a self-improvement panel and a click QA test panel

### Fixed

- Concurrent text-to-speech requests stop, which had been burning tokens on speech nobody heard

## [0.3.2] - 2025-06-21

### Added

- A UI token selector analyzes the screenshot and drops what the model does not need, which cuts screenshot tokens
- Settings persist through a settings manager with a typed store
- Escape and stop requests coordinate through dedicated coordinators, so one press ends everything that is running
- Text-to-speech shows what Juno is saying, with metadata, while it plays
- Dictation and always-on listening share one Whisper instance

## [0.3.0] - 2025-06-19

### Added

- The voice AI bar arrives, with a live audio visualizer
- macOS permissions are checked natively rather than inferred
- Linux and Windows have platform setup paths alongside macOS

### Fixed

- Microphone permission is detected without triggering repeated macOS authorization prompts

## [0.2.8] - 2025-06-18

### Added

- A menu bar tray menu and an application menu
- Dictation state lives in the backend, in a dedicated state manager
- Frontend constants generate from the Rust constants modules, so event names, timeouts, ports, and UI values have one source

### Changed

- Platform-specific code sits behind a platform module, with a shared error handling layer

## [0.2.4] - 2025-06-12

### Added

- The always-on-top floating bar and a transparent floating panel
- An onboarding window
- Settings screens for shortcuts, notifications, tools, and network
- A shortcut recorder for binding global keys
- A key press overlay and a command overlay while the agent types
- Juno launches at login
- A running agent stops from the tray or a shortcut

## [0.1.1] - 2025-06-09

### Added

- The Settings window, with sections for the AI provider, voice, and general behavior
- An onboarding flow
- JSX components render inside agent messages
- Agent execution progress shows while a task runs
- An empty chat suggests example prompts
- Agent memory stores through dedicated commands
- The agent recovers from errors instead of ending the run

## [0.1.0] - 2025-06-08

### Added

- Juno is a native macOS app built on Tauri v2 that gives Claude control of the desktop through Anthropic's Computer Use
- Work is orchestrated across desktop, browser, and system agents
- Backend tools control the mouse, keyboard, screen, filesystem, and shell
- A dedicated browser controller drives a browser
- Model Context Protocol servers extend the agent
- You can talk to Juno with local Whisper transcription, always-on listening, and dictation
- Anthropic, OpenAI, and Gemini are available as providers
- Juno runs from a CLI entry point without the UI

[Unreleased]: https://github.com/lacymorrow/juno/compare/v0.8.358...HEAD
[0.8.358]: https://github.com/lacymorrow/juno/compare/cua-v0.8.357...v0.8.358
[0.8.357]: https://github.com/lacymorrow/juno/compare/cua-v0.8.356...v0.8.357
[0.8.356]: https://github.com/lacymorrow/juno/compare/cua-v0.8.355...v0.8.356
[0.8.355]: https://github.com/lacymorrow/juno/compare/cua-v0.8.354...v0.8.355
[0.8.354]: https://github.com/lacymorrow/juno/compare/cua-v0.8.353...v0.8.354
[0.8.353]: https://github.com/lacymorrow/juno/compare/cua-v0.8.352...v0.8.353
[0.8.352]: https://github.com/lacymorrow/juno/compare/cua-v0.8.351...v0.8.352
[0.8.351]: https://github.com/lacymorrow/juno/compare/cua-v0.8.350...v0.8.351
[0.8.350]: https://github.com/lacymorrow/juno/compare/cua-v0.8.349...v0.8.350
[0.8.349]: https://github.com/lacymorrow/juno/compare/cua-v0.8.348...v0.8.349
[0.8.348]: https://github.com/lacymorrow/juno/compare/cua-v0.8.347...v0.8.348
[0.8.347]: https://github.com/lacymorrow/juno/compare/cua-v0.8.346...v0.8.347
[0.8.346]: https://github.com/lacymorrow/juno/compare/cua-v0.8.345...v0.8.346
[0.8.345]: https://github.com/lacymorrow/juno/compare/cua-v0.8.344...v0.8.345
[0.8.344]: https://github.com/lacymorrow/juno/compare/cua-v0.8.343...v0.8.344
[0.8.343]: https://github.com/lacymorrow/juno/compare/cua-v0.8.342...v0.8.343
[0.8.342]: https://github.com/lacymorrow/juno/compare/cua-v0.8.341...v0.8.342
[0.8.341]: https://github.com/lacymorrow/juno/compare/cua-v0.8.340...v0.8.341
[0.8.339]: https://github.com/lacymorrow/juno/compare/cua-v0.8.338...v0.8.339
[0.8.338]: https://github.com/lacymorrow/juno/compare/cua-v0.8.337...v0.8.338
[0.8.337]: https://github.com/lacymorrow/juno/compare/cua-v0.8.336...v0.8.337
[0.8.336]: https://github.com/lacymorrow/juno/compare/cua-v0.8.335...v0.8.336
[0.8.335]: https://github.com/lacymorrow/juno/compare/cua-v0.8.334...v0.8.335
[0.8.334]: https://github.com/lacymorrow/juno/compare/cua-v0.8.333...v0.8.334
[0.8.333]: https://github.com/lacymorrow/juno/compare/cua-v0.8.332...v0.8.333
[0.8.331]: https://github.com/lacymorrow/juno/compare/cua-v0.8.330...v0.8.331
[0.8.330]: https://github.com/lacymorrow/juno/compare/cua-v0.8.329...v0.8.330
[0.8.329]: https://github.com/lacymorrow/juno/compare/cua-v0.8.328...v0.8.329
[0.8.328]: https://github.com/lacymorrow/juno/compare/cua-v0.8.327...v0.8.328
[0.8.326]: https://github.com/lacymorrow/juno/compare/cua-v0.8.325...v0.8.326
[0.8.324]: https://github.com/lacymorrow/juno/compare/cua-v0.8.323...v0.8.324
[0.8.323]: https://github.com/lacymorrow/juno/compare/cua-v0.8.322...v0.8.323
[0.8.322]: https://github.com/lacymorrow/juno/compare/cua-v0.8.321...v0.8.322
[0.8.320]: https://github.com/lacymorrow/juno/compare/cua-v0.8.319...v0.8.320
[0.8.319]: https://github.com/lacymorrow/juno/compare/cua-v0.8.318...v0.8.319
[0.8.318]: https://github.com/lacymorrow/juno/compare/cua-v0.8.317...v0.8.318
[0.8.317]: https://github.com/lacymorrow/juno/compare/cua-v0.8.316...v0.8.317
[0.8.316]: https://github.com/lacymorrow/juno/compare/cua-v0.8.315...v0.8.316
[0.8.313]: https://github.com/lacymorrow/juno/compare/cua-v0.8.312...v0.8.313
[0.8.312]: https://github.com/lacymorrow/juno/compare/cua-v0.8.311...v0.8.312
[0.8.311]: https://github.com/lacymorrow/juno/compare/cua-v0.8.310...v0.8.311
[0.8.310]: https://github.com/lacymorrow/juno/compare/cua-v0.8.309...v0.8.310
[0.8.309]: https://github.com/lacymorrow/juno/compare/cua-v0.8.308...v0.8.309
[0.8.308]: https://github.com/lacymorrow/juno/compare/cua-v0.8.307...v0.8.308
[0.8.307]: https://github.com/lacymorrow/juno/compare/cua-v0.8.306...v0.8.307
[0.8.305]: https://github.com/lacymorrow/juno/compare/cua-v0.8.304...v0.8.305
[0.8.304]: https://github.com/lacymorrow/juno/compare/cua-v0.8.303...v0.8.304
[0.8.303]: https://github.com/lacymorrow/juno/compare/cua-v0.8.302...v0.8.303
[0.8.302]: https://github.com/lacymorrow/juno/compare/cua-v0.8.301...v0.8.302
[0.8.301]: https://github.com/lacymorrow/juno/compare/cua-v0.8.300...v0.8.301
[0.8.298]: https://github.com/lacymorrow/juno/compare/cua-v0.8.297...v0.8.298
[0.8.297]: https://github.com/lacymorrow/juno/compare/cua-v0.8.296...v0.8.297
[0.8.296]: https://github.com/lacymorrow/juno/compare/cua-v0.8.295...v0.8.296
[0.8.294]: https://github.com/lacymorrow/juno/compare/cua-v0.8.293...v0.8.294
[0.8.293]: https://github.com/lacymorrow/juno/compare/cua-v0.8.292...v0.8.293
[0.8.291]: https://github.com/lacymorrow/juno/compare/cua-v0.8.290...v0.8.291
[0.8.289]: https://github.com/lacymorrow/juno/compare/cua-v0.8.288...v0.8.289
[0.8.288]: https://github.com/lacymorrow/juno/compare/cua-v0.8.287...v0.8.288
[0.8.287]: https://github.com/lacymorrow/juno/compare/cua-v0.8.286...v0.8.287
[0.8.286]: https://github.com/lacymorrow/juno/compare/cua-v0.8.285...v0.8.286
[0.8.285]: https://github.com/lacymorrow/juno/compare/cua-v0.8.284...v0.8.285
[0.8.282]: https://github.com/lacymorrow/juno/compare/cua-v0.8.281...v0.8.282
[0.8.281]: https://github.com/lacymorrow/juno/compare/cua-v0.8.280...v0.8.281
[0.8.279]: https://github.com/lacymorrow/juno/compare/cua-v0.8.278...v0.8.279
[0.8.278]: https://github.com/lacymorrow/juno/compare/cua-v0.8.277...v0.8.278
[0.8.277]: https://github.com/lacymorrow/juno/compare/cua-v0.8.276...v0.8.277
[0.8.276]: https://github.com/lacymorrow/juno/compare/cua-v0.8.275...v0.8.276
[0.8.274]: https://github.com/lacymorrow/juno/compare/cua-v0.8.273...v0.8.274
[0.8.272]: https://github.com/lacymorrow/juno/compare/cua-v0.8.271...v0.8.272
[0.8.266]: https://github.com/lacymorrow/juno/compare/cua-v0.8.265...v0.8.266
[0.8.261]: https://github.com/lacymorrow/juno/compare/cua-v0.8.260...v0.8.261
[0.8.260]: https://github.com/lacymorrow/juno/compare/cua-v0.8.259...v0.8.260
[0.8.259]: https://github.com/lacymorrow/juno/compare/cua-v0.8.258...v0.8.259
[0.8.257]: https://github.com/lacymorrow/juno/compare/cua-v0.8.256...v0.8.257
[0.8.256]: https://github.com/lacymorrow/juno/compare/cua-v0.8.255...v0.8.256
[0.8.255]: https://github.com/lacymorrow/juno/compare/cua-v0.8.254...v0.8.255
[0.8.253]: https://github.com/lacymorrow/juno/compare/cua-v0.8.252...v0.8.253
[0.8.252]: https://github.com/lacymorrow/juno/compare/cua-v0.8.251...v0.8.252
[0.8.251]: https://github.com/lacymorrow/juno/compare/cua-v0.8.250...v0.8.251
[0.8.250]: https://github.com/lacymorrow/juno/compare/cua-v0.8.249...v0.8.250
[0.8.249]: https://github.com/lacymorrow/juno/compare/cua-v0.8.248...v0.8.249
[0.8.248]: https://github.com/lacymorrow/juno/compare/cua-v0.8.247...v0.8.248
[0.8.247]: https://github.com/lacymorrow/juno/compare/cua-v0.8.246...v0.8.247
[0.8.246]: https://github.com/lacymorrow/juno/compare/cua-v0.8.245...v0.8.246
[0.8.245]: https://github.com/lacymorrow/juno/compare/cua-v0.8.244...v0.8.245
[0.8.244]: https://github.com/lacymorrow/juno/compare/cua-v0.8.243...v0.8.244
[0.8.243]: https://github.com/lacymorrow/juno/compare/cua-v0.8.242...v0.8.243
[0.8.242]: https://github.com/lacymorrow/juno/compare/cua-v0.8.241...v0.8.242
[0.8.241]: https://github.com/lacymorrow/juno/compare/cua-v0.8.240...v0.8.241
[0.8.239]: https://github.com/lacymorrow/juno/compare/cua-v0.8.238...v0.8.239
[0.8.238]: https://github.com/lacymorrow/juno/compare/cua-v0.8.237...v0.8.238
[0.8.237]: https://github.com/lacymorrow/juno/compare/cua-v0.8.236...v0.8.237
[0.8.236]: https://github.com/lacymorrow/juno/compare/cua-v0.8.235...v0.8.236
[0.8.235]: https://github.com/lacymorrow/juno/compare/cua-v0.8.234...v0.8.235
[0.8.233]: https://github.com/lacymorrow/juno/compare/cua-v0.8.232...v0.8.233
[0.8.232]: https://github.com/lacymorrow/juno/compare/cua-v0.8.231...v0.8.232
[0.8.231]: https://github.com/lacymorrow/juno/compare/cua-v0.8.230...v0.8.231
[0.8.230]: https://github.com/lacymorrow/juno/compare/cua-v0.8.229...v0.8.230
[0.8.229]: https://github.com/lacymorrow/juno/compare/cua-v0.8.228...v0.8.229
[0.8.228]: https://github.com/lacymorrow/juno/compare/cua-v0.8.227...v0.8.228
[0.8.227]: https://github.com/lacymorrow/juno/compare/cua-v0.8.226...v0.8.227
[0.8.226]: https://github.com/lacymorrow/juno/compare/cua-v0.8.225...v0.8.226
[0.8.225]: https://github.com/lacymorrow/juno/compare/cua-v0.8.224...v0.8.225
[0.8.224]: https://github.com/lacymorrow/juno/compare/cua-v0.8.223...v0.8.224
[0.8.223]: https://github.com/lacymorrow/juno/compare/cua-v0.8.222...v0.8.223
[0.8.222]: https://github.com/lacymorrow/juno/compare/cua-v0.8.221...v0.8.222
[0.8.221]: https://github.com/lacymorrow/juno/compare/cua-v0.8.220...v0.8.221
[0.8.220]: https://github.com/lacymorrow/juno/compare/cua-v0.8.219...v0.8.220
[0.8.218]: https://github.com/lacymorrow/juno/compare/cua-v0.8.217...v0.8.218
[0.8.217]: https://github.com/lacymorrow/juno/compare/cua-v0.8.216...v0.8.217
[0.8.216]: https://github.com/lacymorrow/juno/compare/cua-v0.8.215...v0.8.216
[0.8.214]: https://github.com/lacymorrow/juno/compare/cua-v0.8.213...v0.8.214
[0.8.213]: https://github.com/lacymorrow/juno/compare/cua-v0.8.212...v0.8.213
[0.8.212]: https://github.com/lacymorrow/juno/compare/cua-v0.8.211...v0.8.212
[0.8.210]: https://github.com/lacymorrow/juno/compare/cua-v0.8.209...v0.8.210
[0.8.209]: https://github.com/lacymorrow/juno/compare/cua-v0.8.208...v0.8.209
[0.8.208]: https://github.com/lacymorrow/juno/compare/cua-v0.8.207...v0.8.208
[0.8.207]: https://github.com/lacymorrow/juno/compare/cua-v0.8.206...v0.8.207
[0.8.206]: https://github.com/lacymorrow/juno/compare/cua-v0.8.205...v0.8.206
[0.8.204]: https://github.com/lacymorrow/juno/compare/cua-v0.8.203...v0.8.204
[0.8.203]: https://github.com/lacymorrow/juno/compare/cua-v0.8.202...v0.8.203
[0.8.201]: https://github.com/lacymorrow/juno/compare/cua-v0.8.200...v0.8.201
[0.8.198]: https://github.com/lacymorrow/juno/compare/cua-v0.8.197...v0.8.198
[0.8.197]: https://github.com/lacymorrow/juno/compare/cua-v0.8.196...v0.8.197
[0.8.196]: https://github.com/lacymorrow/juno/compare/cua-v0.8.195...v0.8.196
[0.8.195]: https://github.com/lacymorrow/juno/compare/cua-v0.8.194...v0.8.195
[0.8.194]: https://github.com/lacymorrow/juno/compare/cua-v0.8.193...v0.8.194
[0.8.193]: https://github.com/lacymorrow/juno/compare/cua-v0.8.192...v0.8.193
[0.8.192]: https://github.com/lacymorrow/juno/compare/cua-v0.8.191...v0.8.192
[0.8.191]: https://github.com/lacymorrow/juno/compare/cua-v0.8.190...v0.8.191
[0.8.190]: https://github.com/lacymorrow/juno/compare/cua-v0.8.189...v0.8.190
[0.8.189]: https://github.com/lacymorrow/juno/compare/cua-v0.8.188...v0.8.189
[0.8.188]: https://github.com/lacymorrow/juno/compare/cua-v0.8.187...v0.8.188
[0.8.187]: https://github.com/lacymorrow/juno/compare/cua-v0.8.186...v0.8.187
[0.8.185]: https://github.com/lacymorrow/juno/compare/cua-v0.8.184...v0.8.185
[0.8.184]: https://github.com/lacymorrow/juno/compare/cua-v0.8.183...v0.8.184
[0.8.183]: https://github.com/lacymorrow/juno/compare/cua-v0.8.182...v0.8.183
[0.8.182]: https://github.com/lacymorrow/juno/compare/cua-v0.8.181...v0.8.182
[0.8.180]: https://github.com/lacymorrow/juno/compare/cua-v0.8.179...v0.8.180
[0.8.179]: https://github.com/lacymorrow/juno/compare/cua-v0.8.178...v0.8.179
[0.8.175]: https://github.com/lacymorrow/juno/compare/cua-v0.8.174...v0.8.175
[0.8.174]: https://github.com/lacymorrow/juno/compare/cua-v0.8.173...v0.8.174
[0.8.173]: https://github.com/lacymorrow/juno/compare/cua-v0.8.172...v0.8.173
[0.8.172]: https://github.com/lacymorrow/juno/compare/cua-v0.8.171...v0.8.172
[0.8.171]: https://github.com/lacymorrow/juno/compare/cua-v0.8.170...v0.8.171
[0.8.170]: https://github.com/lacymorrow/juno/compare/cua-v0.8.169...v0.8.170
[0.8.169]: https://github.com/lacymorrow/juno/compare/cua-v0.8.168...v0.8.169
[0.8.167]: https://github.com/lacymorrow/juno/compare/cua-v0.8.166...v0.8.167
[0.8.165]: https://github.com/lacymorrow/juno/compare/cua-v0.8.164...v0.8.165
[0.8.164]: https://github.com/lacymorrow/juno/compare/cua-v0.8.163...v0.8.164
[0.8.163]: https://github.com/lacymorrow/juno/compare/cua-v0.8.162...v0.8.163
[0.8.162]: https://github.com/lacymorrow/juno/compare/cua-v0.8.161...v0.8.162
[0.8.161]: https://github.com/lacymorrow/juno/compare/cua-v0.8.160...v0.8.161
[0.8.160]: https://github.com/lacymorrow/juno/compare/cua-v0.8.159...v0.8.160
[0.8.159]: https://github.com/lacymorrow/juno/compare/cua-v0.8.158...v0.8.159
[0.8.158]: https://github.com/lacymorrow/juno/compare/cua-v0.8.157...v0.8.158
[0.8.157]: https://github.com/lacymorrow/juno/compare/cua-v0.8.156...v0.8.157
[0.8.155]: https://github.com/lacymorrow/juno/compare/cua-v0.8.154...v0.8.155
[0.8.154]: https://github.com/lacymorrow/juno/compare/cua-v0.8.153...v0.8.154
[0.8.153]: https://github.com/lacymorrow/juno/compare/cua-v0.8.152...v0.8.153
[0.8.152]: https://github.com/lacymorrow/juno/compare/cua-v0.8.151...v0.8.152
[0.8.151]: https://github.com/lacymorrow/juno/compare/cua-v0.8.150...v0.8.151
[0.8.150]: https://github.com/lacymorrow/juno/compare/cua-v0.8.149...v0.8.150
[0.8.149]: https://github.com/lacymorrow/juno/compare/cua-v0.8.148...v0.8.149
[0.8.148]: https://github.com/lacymorrow/juno/compare/cua-v0.8.147...v0.8.148
[0.8.147]: https://github.com/lacymorrow/juno/compare/cua-v0.8.146...v0.8.147
[0.8.146]: https://github.com/lacymorrow/juno/compare/cua-v0.8.145...v0.8.146
[0.8.145]: https://github.com/lacymorrow/juno/compare/cua-v0.8.144...v0.8.145
[0.8.144]: https://github.com/lacymorrow/juno/compare/cua-v0.8.143...v0.8.144
[0.8.143]: https://github.com/lacymorrow/juno/compare/cua-v0.8.142...v0.8.143
[0.8.142]: https://github.com/lacymorrow/juno/compare/cua-v0.8.141...v0.8.142
[0.8.140]: https://github.com/lacymorrow/juno/compare/cua-v0.8.139...v0.8.140
[0.8.138]: https://github.com/lacymorrow/juno/compare/cua-v0.8.137...v0.8.138
[0.8.137]: https://github.com/lacymorrow/juno/compare/cua-v0.8.136...v0.8.137
[0.8.136]: https://github.com/lacymorrow/juno/compare/cua-v0.8.135...v0.8.136
[0.8.135]: https://github.com/lacymorrow/juno/compare/cua-v0.8.134...v0.8.135
[0.8.134]: https://github.com/lacymorrow/juno/compare/cua-v0.8.133...v0.8.134
[0.8.132]: https://github.com/lacymorrow/juno/compare/cua-v0.8.131...v0.8.132
[0.8.131]: https://github.com/lacymorrow/juno/compare/cua-v0.8.130...v0.8.131
[0.8.130]: https://github.com/lacymorrow/juno/compare/cua-v0.8.129...v0.8.130
[0.8.129]: https://github.com/lacymorrow/juno/compare/cua-v0.8.128...v0.8.129
[0.8.128]: https://github.com/lacymorrow/juno/compare/cua-v0.8.127...v0.8.128
[0.8.127]: https://github.com/lacymorrow/juno/compare/cua-v0.8.126...v0.8.127
[0.8.126]: https://github.com/lacymorrow/juno/compare/cua-v0.8.125...v0.8.126
[0.8.125]: https://github.com/lacymorrow/juno/compare/cua-v0.8.124...v0.8.125
[0.8.123]: https://github.com/lacymorrow/juno/compare/cua-v0.8.122...v0.8.123
[0.8.122]: https://github.com/lacymorrow/juno/compare/cua-v0.8.121...v0.8.122
[0.8.121]: https://github.com/lacymorrow/juno/compare/cua-v0.8.120...v0.8.121
[0.8.120]: https://github.com/lacymorrow/juno/compare/cua-v0.8.119...v0.8.120
[0.8.119]: https://github.com/lacymorrow/juno/compare/cua-v0.8.118...v0.8.119
[0.8.118]: https://github.com/lacymorrow/juno/compare/cua-v0.8.117...v0.8.118
[0.8.117]: https://github.com/lacymorrow/juno/compare/cua-v0.8.116...v0.8.117
[0.8.116]: https://github.com/lacymorrow/juno/compare/cua-v0.8.115...v0.8.116
[0.8.115]: https://github.com/lacymorrow/juno/compare/cua-v0.8.114...v0.8.115
[0.8.114]: https://github.com/lacymorrow/juno/compare/cua-v0.8.113...v0.8.114
[0.8.113]: https://github.com/lacymorrow/juno/compare/cua-v0.8.112...v0.8.113
[0.8.112]: https://github.com/lacymorrow/juno/compare/cua-v0.8.111...v0.8.112
[0.8.111]: https://github.com/lacymorrow/juno/compare/cua-v0.8.110...v0.8.111
[0.8.110]: https://github.com/lacymorrow/juno/compare/cua-v0.8.109...v0.8.110
[0.8.109]: https://github.com/lacymorrow/juno/compare/cua-v0.8.108...v0.8.109
[0.8.108]: https://github.com/lacymorrow/juno/compare/cua-v0.8.107...v0.8.108
[0.8.107]: https://github.com/lacymorrow/juno/compare/cua-v0.8.106...v0.8.107
[0.8.106]: https://github.com/lacymorrow/juno/compare/cua-v0.8.105...v0.8.106
[0.8.104]: https://github.com/lacymorrow/juno/compare/cua-v0.8.103...v0.8.104
[0.8.103]: https://github.com/lacymorrow/juno/compare/cua-v0.8.102...v0.8.103
[0.8.100]: https://github.com/lacymorrow/juno/compare/cua-v0.8.99...v0.8.100
[0.8.99]: https://github.com/lacymorrow/juno/compare/cua-v0.8.98...v0.8.99
[0.8.98]: https://github.com/lacymorrow/juno/compare/cua-v0.8.97...v0.8.98
[0.8.97]: https://github.com/lacymorrow/juno/compare/cua-v0.8.96...v0.8.97
[0.8.96]: https://github.com/lacymorrow/juno/compare/cua-v0.8.95...v0.8.96
[0.8.95]: https://github.com/lacymorrow/juno/compare/cua-v0.8.94...v0.8.95
[0.8.94]: https://github.com/lacymorrow/juno/compare/cua-v0.8.93...v0.8.94
[0.8.93]: https://github.com/lacymorrow/juno/compare/cua-v0.8.92...v0.8.93
[0.8.92]: https://github.com/lacymorrow/juno/compare/cua-v0.8.91...v0.8.92
[0.8.91]: https://github.com/lacymorrow/juno/compare/cua-v0.8.90...v0.8.91
[0.8.90]: https://github.com/lacymorrow/juno/compare/cua-v0.8.89...v0.8.90
[0.8.89]: https://github.com/lacymorrow/juno/compare/cua-v0.8.88...v0.8.89
[0.8.88]: https://github.com/lacymorrow/juno/compare/cua-v0.8.87...v0.8.88
[0.8.87]: https://github.com/lacymorrow/juno/compare/cua-v0.8.86...v0.8.87
[0.8.86]: https://github.com/lacymorrow/juno/compare/cua-v0.8.85...v0.8.86
[0.8.84]: https://github.com/lacymorrow/juno/compare/cua-v0.8.83...v0.8.84
[0.8.83]: https://github.com/lacymorrow/juno/compare/cua-v0.8.82...v0.8.83
[0.8.82]: https://github.com/lacymorrow/juno/compare/cua-v0.8.81...v0.8.82
[0.8.81]: https://github.com/lacymorrow/juno/compare/cua-v0.8.80...v0.8.81
[0.8.80]: https://github.com/lacymorrow/juno/compare/cua-v0.8.79...v0.8.80
[0.8.79]: https://github.com/lacymorrow/juno/compare/cua-v0.8.78...v0.8.79
[0.8.78]: https://github.com/lacymorrow/juno/compare/cua-v0.8.77...v0.8.78
[0.8.75]: https://github.com/lacymorrow/juno/compare/cua-v0.8.74...v0.8.75
[0.8.73]: https://github.com/lacymorrow/juno/compare/cua-v0.8.72...v0.8.73
[0.8.72]: https://github.com/lacymorrow/juno/compare/cua-v0.8.71...v0.8.72
[0.8.69]: https://github.com/lacymorrow/juno/compare/cua-v0.8.68...v0.8.69
[0.8.68]: https://github.com/lacymorrow/juno/compare/cua-v0.8.67...v0.8.68
[0.8.67]: https://github.com/lacymorrow/juno/compare/cua-v0.8.66...v0.8.67
[0.8.66]: https://github.com/lacymorrow/juno/compare/cua-v0.8.65...v0.8.66
[0.8.64]: https://github.com/lacymorrow/juno/compare/cua-v0.8.63...v0.8.64
[0.8.63]: https://github.com/lacymorrow/juno/compare/cua-v0.8.62...v0.8.63
[0.8.62]: https://github.com/lacymorrow/juno/compare/cua-v0.8.61...v0.8.62
[0.8.61]: https://github.com/lacymorrow/juno/compare/cua-v0.8.60...v0.8.61
[0.8.58]: https://github.com/lacymorrow/juno/compare/cua-v0.8.57...v0.8.58
[0.8.57]: https://github.com/lacymorrow/juno/compare/cua-v0.8.56...v0.8.57
[0.8.55]: https://github.com/lacymorrow/juno/compare/cua-v0.8.54...v0.8.55
[0.8.54]: https://github.com/lacymorrow/juno/compare/cua-v0.8.53...v0.8.54
[0.8.53]: https://github.com/lacymorrow/juno/compare/cua-v0.8.52...v0.8.53
[0.8.50]: https://github.com/lacymorrow/juno/compare/cua-v0.8.49...v0.8.50
[0.8.48]: https://github.com/lacymorrow/juno/compare/cua-v0.8.47...v0.8.48
[0.8.46]: https://github.com/lacymorrow/juno/compare/cua-v0.8.45...v0.8.46
[0.8.45]: https://github.com/lacymorrow/juno/compare/cua-v0.8.44...v0.8.45
[0.8.44]: https://github.com/lacymorrow/juno/compare/cua-v0.8.43...v0.8.44
[0.8.43]: https://github.com/lacymorrow/juno/compare/cua-v0.8.42...v0.8.43
[0.8.42]: https://github.com/lacymorrow/juno/compare/cua-v0.8.41...v0.8.42
[0.8.40]: https://github.com/lacymorrow/juno/compare/cua-v0.8.39...v0.8.40
[0.8.39]: https://github.com/lacymorrow/juno/compare/cua-v0.8.38...v0.8.39
[0.8.37]: https://github.com/lacymorrow/juno/compare/cua-v0.8.36...v0.8.37
[0.8.36]: https://github.com/lacymorrow/juno/compare/cua-v0.8.35...v0.8.36
[0.8.35]: https://github.com/lacymorrow/juno/compare/cua-v0.8.34...v0.8.35
[0.8.34]: https://github.com/lacymorrow/juno/compare/cua-v0.8.33...v0.8.34
[0.8.33]: https://github.com/lacymorrow/juno/compare/cua-v0.8.32...v0.8.33
[0.8.31]: https://github.com/lacymorrow/juno/compare/cua-v0.8.30...v0.8.31
[0.8.30]: https://github.com/lacymorrow/juno/compare/cua-v0.8.29...v0.8.30
[0.8.29]: https://github.com/lacymorrow/juno/compare/cua-v0.8.28...v0.8.29
[0.8.28]: https://github.com/lacymorrow/juno/compare/cua-v0.8.27...v0.8.28
[0.8.27]: https://github.com/lacymorrow/juno/compare/cua-v0.8.26...v0.8.27
[0.8.26]: https://github.com/lacymorrow/juno/compare/canary...v0.8.26
[0.8.25]: https://github.com/lacymorrow/juno/compare/cua-v0.8.24...v0.8.25
[0.8.24]: https://github.com/lacymorrow/juno/compare/cua-v0.8.23...v0.8.24
[0.8.23]: https://github.com/lacymorrow/juno/compare/cua-v0.8.22...v0.8.23
[0.8.22]: https://github.com/lacymorrow/juno/compare/cua-v0.8.21...v0.8.22
[0.8.20]: https://github.com/lacymorrow/juno/compare/cua-v0.8.19...v0.8.20
[0.8.19]: https://github.com/lacymorrow/juno/compare/cua-v0.8.18...v0.8.19
[0.8.18]: https://github.com/lacymorrow/juno/compare/cua-v0.8.17...v0.8.18
[0.8.16]: https://github.com/lacymorrow/juno/compare/cua-v0.8.15...v0.8.16
[0.8.14]: https://github.com/lacymorrow/juno/compare/cua-v0.8.13...v0.8.14
[0.8.12]: https://github.com/lacymorrow/juno/compare/cua-v0.8.11...v0.8.12
[0.8.10]: https://github.com/lacymorrow/juno/compare/cua-v0.8.9...v0.8.10
[0.8.9]: https://github.com/lacymorrow/juno/compare/cua-v0.8.8...v0.8.9
[0.8.7]: https://github.com/lacymorrow/juno/compare/cua-v0.8.6...v0.8.7
[0.8.6]: https://github.com/lacymorrow/juno/compare/cua-v0.8.5...v0.8.6
[0.8.5]: https://github.com/lacymorrow/juno/compare/cua-v0.8.4...v0.8.5
[0.8.4]: https://github.com/lacymorrow/juno/compare/cua-v0.8.3...v0.8.4
[0.8.2]: https://github.com/lacymorrow/juno/compare/cua-v0.8.1...v0.8.2
[0.7.3]: https://github.com/lacymorrow/juno/compare/v0.7.2...v0.7.3
[0.7.2]: https://github.com/lacymorrow/juno/compare/v0.7.1...v0.7.2
[0.7.1]: https://github.com/lacymorrow/juno/compare/v0.7.0...v0.7.1
[0.7.0]: https://github.com/lacymorrow/juno/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/lacymorrow/juno/compare/v0.5.3...v0.6.0
[0.5.3]: https://github.com/lacymorrow/juno/compare/v0.5.1...v0.5.3
[0.5.1]: https://github.com/lacymorrow/juno/compare/v0.4.13...v0.5.1
[0.4.13]: https://github.com/lacymorrow/juno/compare/v0.4.11...v0.4.13
[0.4.11]: https://github.com/lacymorrow/juno/compare/v0.4.9...v0.4.11
[0.4.9]: https://github.com/lacymorrow/juno/compare/v0.4.7...v0.4.9
[0.4.7]: https://github.com/lacymorrow/juno/compare/v0.4.1.2...v0.4.7
[0.4.1.2]: https://github.com/lacymorrow/juno/compare/v0.4.1.1...v0.4.1.2
[0.4.1.1]: https://github.com/lacymorrow/juno/compare/v0.4.1...v0.4.1.1
[0.4.1]: https://github.com/lacymorrow/juno/compare/v0.4.0...v0.4.1
[0.4.0]: https://github.com/lacymorrow/juno/compare/v0.3.8...v0.4.0
[0.3.8]: https://github.com/lacymorrow/juno/compare/0.3.2...v0.3.8
[0.3.2]: https://github.com/lacymorrow/juno/compare/0.3.0...0.3.2
[0.3.0]: https://github.com/lacymorrow/juno/compare/0.2.8...0.3.0
[0.2.8]: https://github.com/lacymorrow/juno/compare/0.2.4...0.2.8
[0.2.4]: https://github.com/lacymorrow/juno/compare/0.1.1...0.2.4
[0.1.1]: https://github.com/lacymorrow/juno/compare/0.1.0...0.1.1
[0.1.0]: https://github.com/lacymorrow/juno/releases/tag/0.1.0
