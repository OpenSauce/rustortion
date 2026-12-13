# Scene renders

Headless renders of the shared GUI (`SharedApp::view`) from the scene library in
`rustortion-ui/src/scenes/`, one directory per scene:

- `<id>/rustortion.png`: the scene as `render-scenes` draws it (tiny-skia, no window, GPU or audio).
- `HASHES`: the sha256 of every `<id>/rustortion.png`.

A scene is fixed data (`SceneBackend`: four presets, a seven-stage chain with one NAM stage, five
IRs, 48 kHz, IN and OUT peaks of −18.4 and −12.5 dB, trims at 0 dB), plugin or standalone capabilities, a logical size (the
layout size; at scale 1.0 except the `-zoom-` scenes), and the messages sent through `update` before drawing (the tab), plus an optional `prepare`
step for state no message reaches (the cabinet with no IR). The NAM catalog comes from the tiny
models in `src/scenes/nam/`. Every scene draws the default palette (Tokyo Night,
`ColorTheme::DEFAULT`) except those with `-rail-` in their id and `standalone-nam-bypassed-800x600`,
which draw the Rail charcoal/rust palette (`crate::theme::ColorTheme`), matching the RL-2 mockups
they are compared with, and those with `-sauce-dark-` or `-sauce-light-`, which draw Sauce Dark or
Sauce Light. `standalone-amp-sauce-{dark,light}-800x600` are `standalone-amp-rail-800x600`'s state
in the two Sauce palettes (TH-2). The other `*-nam-*` scenes are the NAM tab's states: model missing, rate
mismatch, two NAM stages, and no NAM stage with filter text (`plugin-nam-none-900x700`).
Every NAM scene draws the switcher row above the stage's scrollable (RL-4 PN-2, SW): `NAM <n>` per NAM
stage and `+ NAM` at its right end. `standalone-nam-*-rail-800x600` are its states in Rail: `none`
(`+ NAM` alone, S1), `empty` (`+ NAM` pressed: `NAM 4!` selected, an empty stage, NU-6), `hint` (that
state with the slot's line for the pointer on `NAM 3`, SW-5), `nine` (nine stages wrapping to a second
line, one bypassed and two that cannot run, S11; `plugin-nam-nine-rail-900x700` fits seven a line) and
`full` (64 stages: `+ NAM` off, its hint in the slot, SW-8). `zh_cn()` adds
`standalone-nam-empty-zh-rail-800x600`, the `empty` state with `+ NAM`'s hint in ZH.
The NAM stage unit (RL-4 NU, RM): the shared header with `↑ ↓ ×`, the neighbours line, the missing
model's line (`standalone-nam-missing-long-800x600`: a long missing key, so the title wraps to two
lines), and the rate notice's fix sentence with `Open Settings` (`standalone-nam-rate-800x600`) or in
the plugin's wording without it (`plugin-nam-rate-900x700`). `SceneBackend` is fixed at 48 kHz and 1×,
so the oversampling and both-settings sentences are covered by unit tests only. `zh_cn()` adds
`standalone-nam-rate-zh-800x600`.
Under the NAM stage unit (or the no-stage block) every NAM scene draws the Cabinet IR unit (RL-4 CB):
⏻, the IR pick list (names without `.wav`) and Level, and as its first line what the file of the cab's
stage's model claims (nam-cab-mem CM-7 rows 6–11; the scene chain's Crunch Plexi says no cab, so
`The file says: no cab`). `standalone-nam-cab-*-800x600` are its states: `two` (a cab-included model
with the IR on, the line warning; the 44.1 kHz fixture, so the pane is scrolled to its end), `bypassed`
(the IR off under a no-cab model: grey rail, `BYPASSED`, the line warning at full contrast), `noir` (no
IR chosen: the placeholder, `CAB!`), `missing` (the name in the warning colour, the note under Level),
`nofiles` (the locked `No IRs found.`) and `other-stage` (two NAM stages, the first selected, the line
led by `NAM 6 · `). `zh_cn()` adds `standalone-nam-cab-bypassed-zh-800x600`. With no NAM stage the
block's third line names the stage a clicked model goes after (NU-9). On the NAM tab the chain's `CAB`
is bright with the selected NAM word (CH-1).
Every NAM scene's list carries the `Models | IRs` switch right of the filter (RL-4 LS-1).
`standalone-nam-irs-{rail-,}800x600` are the list in IRs mode in Rail and the default theme (Sauce Dark),
the `.wav` IR picked from it (its row marked, its folders open, `6 IRs`); `standalone-nam-irs-filtered-800x600` has
`4x12` typed (flat rows with their folder), `standalone-nam-irs-none-800x600` no IR files (`No IRs
found.`, `0 IRs`; the empty list is set in `prepare`). `zh_cn()` adds `standalone-nam-irs-zh-rail-800x600`.
`standalone-nam-nomodels-800x600` and `plugin-nam-nomodels-900x700` are the NAM tab with no models
(NAM-EMPTY): the how-to block in the list's place (`No models yet.`, three numbered steps with the
`tone3000.com ↗` link, the models folder with `Open Folder`, and `Rescan Models`), no Models footer,
and the stage line `Add models to get started: see the list on the left.` They draw the first-launch
rig, the shipped NAM Starter's: one empty NAM stage, no IR picked, the IR off. The state is the
backend's word (`SceneBackend::set_nam_catalog(Some(NamCatalog::Empty))` in `prepare`), not the
registry's, which keeps the fixtures every other scene lists. `standalone-nam-nomodels-longpath-800x600`
has a models folder too long for one line (`SceneBackend::set_models_dir`), wrapping in the block.
`zh_cn()` adds `standalone-nam-nomodels-zh-800x600`. The standalone scenes show absolute models and IR
folders, as the standalone does.
`plugin-settings-900x700` is the plugin's NAM tab with the ⚙ settings sheet open (RL-3 §PL: 480 px,
General with Language, Theme and Zoom, Engine with Oversampling and the NAM note); `plugin-settings-mismatch-900x700`
has the 44.1 kHz model in the NAM stage, so the note warns. `zh_cn()` adds `plugin-settings-zh-900x700`.
`plugin-tuner-900x700` is the plugin's AMP tab with the Tuner sheet open (TUNER-P), D-8's reading.
`standalone-{settings,midi,hotkeys,tuner}-*-rail-800x600` are the standalone's dialogs as sheets over
the AMP tab (RL-2 §D, RL-3 §SE): Settings matching and mismatching JACK, scrolled to the end of its body
(`Scene::scrolled_to_end` snaps a scrollable before drawing), with an Audio row not applied and 2x
oversampling against the chain's 48 kHz model, and at 1280×800 where nothing scrolls; MIDI idle / learning / captured, Hotkeys
with a capture and a preset chosen or not, the Tuner 3 cents sharp. Settings and MIDI keep their state
in the standalone, so `src/scenes/dialogs.rs` hands their views (`components::dialogs::{settings, midi}`)
fixed data. The Tuner is `SharedApp`'s own sheet in both shells: its scenes open it with `Toggle` and
take one `Update`, which `SceneBackend::tuner_info` answers with D-8's reading. CJK
needs a system font, so there is no ZH_CN dialog scene.
`standalone-status-*-rail-800x600` and `plugin-status-error-rail-900x700` are the AMP tab with the
tab row's status slot showing each kind (RL-3 §SS): a hint, an info line, a save, a recording with
its Open Folder action, a clip warning and a save error; the recording and error lines are cut at
the slot's edge. `standalone-status-imported-rail-800x600` is the first launch's one-time import
line (PS-4b), built by `report_preset_setup` as start-up calls it. `src/scenes/checks.rs` checks
against the same scene with an empty slot that only the slot's pixels change.
`standalone-bar-*-rail-800x600` are the preset bar's states (RL-3 §TB, rows of `states.png`): the
first preset (‹ off), no preset, Save As opened on the selected preset's copy (`Scene Crunch copy`)
and typed, the overwrite prompt (and a name cut at 240 px), the delete prompt, recording under and
past an hour, and the looks PS-SHARE adds, drawn through `PresetHandler::set_share_looks`: a save in
flight, changed and deleted elsewhere. `standalone-bar-rest-rail-800x600` is the bar on the
preset as loaded, the reference the bar checks compare with. `standalone-bar-edited-{rail-,}800x600`
are the edited mark (TB-8: ` *`, the `*` in the accent; `Update` and `Revert` on) in Rail and Tokyo
Night, and `standalone-bar-edited-locked-rail-800x600` the locked look-alike while edited. Their one
edit is the IR level, which the AMP tab does not show. Any scene that changes what a preset stores
(a bypass, a stage, a filter) shows the mark too, and an `↩` that acts (RL-3d2). The history glyphs
(UN-1): `standalone-bar-redo-rail-800x600` (an edit undone: only `↪`),
`standalone-bar-undo-redo-rail-800x600` and `plugin-bar-undo-redo-rail-900x700` (both on),
`standalone-bar-undo-hint-rail-800x600` (the pointer on `↩`, the hint naming the step, UN-6);
`standalone-status-removed-undo-rail-800x600` and `standalone-status-edits-kept-rail-800x600` are
result lines carrying `Undo` (AM-6, TB-10). `plugin-amp-900x700` is the plugin's bar before it can
save (row A6). `standalone-bar-shared-*-rail-800x600` are the same looks over the shared library
(PS-4c), computed by the store rather than forced: the four scene presets are written to a fresh folder
under `target/scene-presets/` (cleared by the first scene of each run), listed in one A-Z list with the
shipped presets. They show `Scene Lead`, last in that list (`›` off), the selected file deleted elsewhere
as a poll reads it, and an Update in flight past the 1 s tick (`Saving...`). `scenes::zh_cn()` holds ZH_CN bar states that are never hashed (CJK needs a system
font): render them by id with `--system-fonts --out-dir <dir>`.
The `-zoom-` scenes are drawn at a UI zoom step (RL-3 §ZM): the layout at `size`, the PNG at
`size × scale`, so their id ends in the PNG's size. `standalone-zoom-150-rail-1200x900` is
`standalone-amp-rail-800x600`'s state at 150 % (ZM-3's minimum window at that zoom);
`standalone-settings-zoom-small-rail-1200x900` is Settings scrolled to General with 200 % chosen and
150 % shown, the Zoom row's `⚠ Window too small` note at its right (ZM-4). `zh_cn()` adds
`standalone-settings-zoom-small-zh-rail-1200x900`. `plugin-settings-zoom-150-1350x1050` is
`plugin-settings-900x700`'s state at 150 % (ZM-3's 1350 × 1050 minimum), the Zoom row reading
`150 %`; the plugin never shows a step below the chosen one, so it has no note (RL-3k C8b).
`standalone-amp-1700x800` shows the content column stopping at 1040 px and centring (330–1370).
`standalone-amp-nam-tags-800x600` is the AMP tab with five NAM link rows, one per tag state (RL-3
AM-5): loaded (no tag), model missing, empty (`NAM 3` alone), at another rate, and missing but
bypassed (only `BYPASSED`); the chain's NAM words warn for the same three.
`standalone-gate-*` and `plugin-gate-*` are the noise gate's activity dot (NG-4,
`claude/design/ng-gate`), the only scenes whose `SceneBackend` returns stage readings (every
other scene has no stage meters, so no dot): closed at rest (grey ring), open (green disc, in Rail
with the pointer's hint and in Tokyo Night), closing (green ring), collapsed and open, bypassed
(`BYPASSED`, no dot), and the plugin with no reading (dash, its hint) and open. `zh_cn()` adds
`standalone-gate-zh-rail-800x600`, closed with its hint.
`standalone-gate-key-tip-rail-800x600` is the closed gate with the pointer resting on Key from input
past the tooltip delay, its explanation open above the box (TT-2a; `Scene::hovered_at`). `zh_cn()` adds
`standalone-preamp-gain-tip-zh-rail-800x600`, the pointer on Preamp's Gain label, its tooltip in ZH.
Layout C (user 2026-12-08): row 2 is the levels row, in both hosts (RL-3 SG-2…SG-6, RL-3i): the IN
block from the column's left edge, the OUT block with its last ink on the right edge, in line with
`CPU 18%` and the ⚙. Each block is its word, then the peak bar (−6 dB tick, clip mark) and value over
the trim slider and its value; the bars are 56 px, 112 px once the column is 1040 (`standalone-amp-1700x800`).
`standalone-levels-clip-800x600` has both clip marks latched after the levels dropped, IN trimmed +6 dB,
and the slot's sticky `Input clipped` warning; `standalone-levels-trim-800x600` and
`plugin-levels-trim-900x700` have the trims dragged to −12.5 dB (IN) and +6.0 dB (OUT). `zh_cn()` adds
`standalone-levels-{widest,silence,clip}-zh-800x600`: the widest values in the 58 px value column,
`-∞ 分贝` at silence, and the clip warning in ZH. The chain is the window's last row, the chain line: `IN ›`,
the chain's words, `CAB › OUT`, all words. `standalone-signal-row-rail-800x600` and
`plugin-signal-row-rail-900x700` are its end state: a Graphic EQ before Delay, Preamp and Reverb bypassed
(struck through). `standalone-chain-wrap-800x600` loads a 40-stage
chain shifted +2 (`Pitch +2` leads it) so the chain line wraps to three lines and grows upward (SG-15);
it has bypassed stages and a NAM stage whose model is not in the registry (warning colour and "!").
`standalone-chain-empty-800x600` has no stages (`IN › HP/LP › CAB › OUT`, SG-16). The two-NAM scene
(`standalone-nam-two-stages-800x600`) shows only the focused NAM stage's word and `CAB` bright (SG-12, CH-1).
`standalone-bar-update-hint-rail-800x600` is a factory preset as loaded from the shared library: `Update` and
`Revert` off, the pointer's hint on `Update` in the slot (TB-5). `standalone-cabinet-missing-800x600` is
CABINET with the presets naming an IR the list lacks: the picker shows the name, the line under Level reads
"IR not found · The previous cab may still be playing.", and the chain shows `CAB!` (CA-2, SG-14). `zh_cn()`
adds `standalone-amp-zh-800x600`
(`IN` / `OUT` as 输入 / 输出 in row 2 and the chain line).
The tabs' content states (RL-3 TR-2, IN, AM-4), all in Rail. Every other scene starts on AMP, as a
shell restoring a saved tab; `standalone-first-launch-rail-800x600` has no saved tab and opens on
NAM. `standalone-input-off-rail-800x600` and `plugin-input-off-rail-900x700` show Pitch Off and both
filters off (grey rails, dim titles, no tag). `standalone-input-shifted-rail-800x600` and
`plugin-input-shifted-rail-900x700` show Pitch -2 with Lowpass off (lit rails and the latency note). Neither
shell has an Engine section here; the plugin sets oversampling in its ⚙ sheet (CA-3).
`standalone-effects-empty-rail-800x600` shows EFFECTS with no effect stages (the empty line, Collapse All
off). `standalone-amp-full-rail-800x600` holds 64 stages, so the add control is the locked `Chain full`
look-alike.

`src/scenes/checks.rs` measures layout on renders (band edge against the tab hairline on lists that
scroll and lists that fit; an off input filter's dimming and its slider still taking a press).

List: `cargo run -p rustortion-ui --features render --bin render-scenes -- --list`

Regenerate: `cargo run -p rustortion-ui --features render --bin render-scenes -- --all --update-hashes`
(or name scene ids instead of `--all`). Commit the PNGs and `HASHES` together, in the commit that
intends the change.

Check: `cargo test -p rustortion-ui --features render` renders every scene again and compares both
the fresh render and the committed PNG with `HASHES` (`scenes::hashes::tests::committed_scenes_match_hashes`).
`make test` runs it too, since it builds with `--all-features`, so CI checks the renders on every
PR (intended). On failure the fresh render of every scene is kept in `target/scene-check/<id>/rustortion.png`,
and the message names those paths with the expected and actual hashes. The HASHES were made on
x86_64; whether aarch64 (tiny-skia's NEON path) gives the same bytes is unverified.

Fonts: renders use the embedded Inter, the embedded icon font (`assets/RustortionIcons.ttf`,
family "Rustortion Icons": `⚙ ⏻ ▾ ▸`) and iced's embedded faces only, so they are the same on
every machine. Glyphs drawn through `font::icon()` use the icon font; a bare `⏻ ▾ ▸` string set in
Inter also falls back to it here, which a system without those glyphs may not do. Both shells
load both fonts (the plugin editor since T12b), and both set the 13 px body size the renders use.
To see what this machine's fonts give, write elsewhere:
`render-scenes --system-fonts --out-dir target/scenes-system --all`.

Known renderer difference: tiny-skia does not clip pick-list text (drawn through `fill_text`, a
`Text::Cached` primitive) at the edge of a scrollable, so the Amp tab's last visible pick list can
draw past the list's bottom edge. Plain `text` labels in the same row are clipped. The wgpu window
clips both. The cause is in `iced_tiny_skia` 0.14.0/0.14.1 `engine.rs:418-429`: for `Text::Cached`
it tests the widget's clip rectangle (the scrollable's viewport) against the layer, finds it inside,
and draws with no mask, where `Text::Paragraph` (`engine.rs:343-356`) tests the text's own bounds.
Wrapping the pick list in a clipping container does not help: the clipped viewport is still inside
the layer. A real window hits it only when iced falls back to tiny-skia (no GPU adapter).
`standalone-picklist-clip-800x630` is `standalone-chain-wrap-800x600` 30 px taller, so Tone Stack's
pick list starts just above the list's bottom edge and its "Modern" draws over "+ Add Stage". It shows the bug (iced_tiny_skia draws cached text without the clip mask; wgpu clips) — it does not guard against it: a layout change can move the pick list off the edge.
