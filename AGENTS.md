# AGENTS.md

Notes for AI coding agents (and people) working on HybridSlicer: a hybrid slicer for
filament (FDM) and resin (MSLA) 3D printers, written in Rust with egui/wgpu. One binary, no
workspace. License: MIT OR Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`, notices in `NOTICE`).

Up to 0.29 the project was called HybridSliceCraft (program `hybridslicecraft`, repository
`Jorgen-VikingGod/HybridSliceCraft`, which GitHub now redirects). Some things still know the old
name on purpose, so existing installs move over: the settings folder is copied from
`hybridslicecraft` on first start (`profiles::config_dir`), `.hscproject` files still open
(`project::is_project`), the updater reads the old release file names (`former_ids` in
`src/app/updates.rs`), the `.deb` takes over the old packages and their apt source
(`packaging/deb/take-over.sh`), and the `.msi` removes an installed HybridSliceCraft (the WiX
fragment in `Cargo.toml`). Keep those when touching that code.

Other slicers may show how a feature behaves, but code from GPL or AGPL projects is never copied
or translated line by line: write new Rust in this code base's style, and prefer a craft crate.
Data or code taken from a project under MIT or Apache-2.0 is credited in `NOTICE`.

## Build, run, test

    cargo build                 # dev profile is optimised (opt-level 2, deps 3): fast enough to use
    cargo run --release         # the app; add model files to open them, --help for every option
    cargo test                  # unit tests in src/ plus tests/mcp.rs (drives the binary over --mcp)
    cargo test raft             # filter by name while iterating
    cargo test -- --ignored live_          # tests that talk to GitHub (network)
    cargo test bench_layers -- --ignored --nocapture   # resin timing (needs a GPU)

- There is **no CI test workflow**. The workflows in `.github/workflows/` build installers and
  publish releases (`cache.yml` fills on `main` the build cache the release jobs read: a tag
  can't read another tag's cache); only `lint.yml` runs on pull requests, and it runs no tests.
  Run `cargo test` yourself before you call a change done, and report the result. The release
  jobs run the tests once, on Linux.
- Outside the tests, `unwrap`, `expect`, `panic!`, `unreachable!`, `todo!` and `unimplemented!`
  are not allowed (the list is at the top of `src/main.rs`). Check with
  `cargo clippy --locked -- -A clippy::all`. Handle the case or return an error. If neither makes
  sense, put `#[expect(clippy::expect_used, reason = "...")]` on that one place.
- Headless checks without a window: `--export <file>` slices and saves (`.gcode`, or `.sl1`,
  `.ctb`, `.goo`, `.pwmx` and others with `--resin`), `--bench-resin <model>` prints timings,
  `--screenshot <file.png>` draws the window and exits.
- Driving the open window: `HYBRIDSLICER_CONTROL_PORT=0` starts craft-automation's control
  server (clicks, keys, `ui.menu.invoke`, `ui.screenshot`, `app.state`; see `src/app/control.rs`).
  `docs/automation/control.py` runs a JSON list of steps against a fresh settings folder.
- Use `HYBRIDSLICER_CONFIG=<dir>` to run with a throwaway settings folder instead of the
  user's own.
- **Don't run `cargo fmt`** on the whole tree. The code is not rustfmt-formatted: lines are long
  and short calls stay on one line. Match the style of the code around you, and keep diffs to
  the lines you change.

## Layout

Every file starts with a `//!` comment saying what it is for; read it first.

| Path | What |
| --- | --- |
| `src/main.rs` | Command-line options (`HELP`) and start-up |
| `src/app/` | The window: `settings.rs` (left panel, every setting row), `actions.rs` (import, slice, export, support cache keys), `panels.rs`, `view.rs`, `preview.rs`, `theme.rs`, `menu.rs`, `top.rs`, `craft.rs` (the craft-ui runtime), `control.rs` (the control server), `updates.rs` (new releases through craft-update), `preferences.rs` (File › Preferences…), `agent.rs` (the agent panel and its tools run on the plate) |
| `src/profiles.rs` | Every setting the slicers understand (`FdmPrinter`, `Filament`, `FdmProcess`, `ResinPrinter`, `ResinMaterial`, `ResinProcess`), their `Default`s and the built-in presets |
| `src/fdm/` | Filament slicer: `plan.rs` (mesh to layer plans), `writer.rs`, `gcode.rs`, `infill.rs`, `support.rs`, `contour.rs`; end-to-end tests in `tests.rs` |
| `src/resin/` | Resin slicer: `supports.rs` (automatic supports and raft), `links.rs` (bridges, braces and kickstands placed by hand; the window side is `src/app/joins.rs`), `hollow.rs`, `raster.rs`, `gpu.rs`, and file formats `export.rs`, `goo.rs`, `anycubic.rs` |
| `src/geom.rs` | 2D polygon helpers on clipper2 (integer coordinates; convert with `pt`/`from_pt`) |
| `src/mesh.rs` | Triangle meshes: loading, repair, BVH ray casts, `triangulate`, primitives |
| `src/slicing.rs` | Cutting meshes into layers, shared by both slicers |
| `src/mcp/` | The MCP server behind `--mcp` (`tools.rs` lists what agents can call) |
| `src/agent/` | The in-app agent (craft-agent): what it is told, its tool list, which calls wait for an Allow (`context.rs`), and the thread that hands its calls to the window |
| `src/plugins/` | Plugins: WebAssembly modules run in a wasmi sandbox (`manifest.rs`, `sandbox.rs`, `commands.rs`, `items.rs`, and `hooks/` with `gcode.rs`, `layers.rs`, `mesh.rs`, `export.rs`, `support.rs`), and trusted native or Python plugins in `.hsplugin` packages run as programs of their own (`package.rs`, `process.rs`, protocol `hs-stdio/1`); the window side is `src/app/plugins.rs`, the MCP tools are in `src/mcp/tools.rs` |
| `plugins/` | Not built with the app: the Rust plugin SDK (`sdk/`, WebAssembly or native), the Python SDK (`sdk-python/`), `template/` and `template-python/` to start from, example plugins, `support-fins/` (Support Fins by gittrahan as a support plugin; its packages are built by `build.py` from upstream's release and attached to each release) and `AGENTS.md` for writing one. `docs/plugin-manifest.schema.json` is the manifest's JSON Schema |
| `src/i18n/translations.tsv` | Interface text: English, German, French, Spanish, tab-separated |
| `docs/manual.md` | The user manual; pictures in `docs/manual/images/`, remade by `docs/make-pictures.sh` |
| `release-notes/vX.Y.Z.md` | One file per release |
| `packaging/` | Flatpak manifest and metadata, apt repository, release signing key |
| `contributors/` | The About window's credits: `contributors.json`, made by `update.py` from git and GitHub, and `people.toml`, the names contributors chose to show |
| `website/` | The hybridslicer.de site: `build.py` makes it from the manual, README, release notes, `Cargo.toml` and the pictures (see `website/README.md`). It reads the `<details>` blocks under README's `## Features` and the commands under `## Download`, so keep their shape |

Shared libraries come from `storytold/craft-libs` (`craft-*` crates), all pinned to **one**
commit in `Cargo.toml`. If you move one pin, move them all to the same commit, and set the
`[patch.crates-io]` revisions of storytold's egui and winit forks at the bottom of `Cargo.toml`
to the ones in craft-libs' own root `Cargo.toml` at that commit. The
`kurbo`, `linesweeper`, `simplecss` and `usvg` patches come from craft-libs itself and move with
the pins. Prefer a craft crate over a
new dependency or code of our own when one does the job.

## The window on the craft-ui runtime

- The craft-ui runtime is installed on the window (`src/app/craft.rs`) and owns keyboard focus,
  Escape, F10 and the close path. Before each frame it gets the menu bar, light or dark and the
  mode's accent; `eframe::App::raw_input_hook`, `logic` and `ui` call its `embed` hooks.
- The menu bar is `App::menu_bar` (`menu.rs`), a craft-menu model. A choice comes back as a
  fired command and runs in `App::run_menu` at the start of the next frame. One of a list ends
  its command id in its number (`view.theme.2`); `key.<id>` entries are commands from `keys.rs`.
  Give every label its English name (`.english(...)`), so mnemonics and `ui.menu.invoke` find it.
- When the app draws the window's title bar, the top row (name, menus, mode switches, Slice) *is*
  the title bar: `App::top_bar` hands it to `frame::title_bar`, which keeps room for the window
  buttons or the traffic lights. With the system's frame or in full screen it is a plain bar.
- Updates come from craft-update (`src/app/updates.rs`): Help › Check for updates…, the quiet
  check at start, the update prompt and installing. It picks this system's file from the newest
  GitHub release by its name, so `release.yml` names them `hybridslicer-<version>-<os>-<arch>.<ext>`
  (a test in `updates.rs` checks that each system finds its file), and finds a `.deb` install by
  the package name `hybridslicer` (`package-name` in `Cargo.toml`; it was `hybridslicecraft`
  in 0.29 and `hybrid-slice-craft` before, see `docs/distribution.md`). Its dialogs draw on a `DialogHost` of their
  own and take their words from the craft-ui `Host` (`craft.rs`): their English texts need lines
  in `translations.tsv`. The check at start never runs in a debug build, a picture, a scripted
  run or with `HYBRIDSLICER_NO_UPDATE_CHECK` set; `HYBRIDSLICER_PRETEND_VERSION=0.20.0`
  makes a copy believe it is that version, to try it against the real releases.
  `--window update-prompt` shows the prompt for a made-up release.
- The person's own choices live in `crate::prefs::Prefs` (`config.toml`). **File › Preferences…**
  (`preferences.rs`) is craft-ui's `PreferencesWindow` over a copy of them; it opens in an OS
  window of its own and is app-modal, so pictures draw it inside the main window instead. A new
  choice gets a field there (with `#[serde(default)]`), a row in `pages()` and a line in
  `translations.tsv`.
- The agent panel (View › Agent, `agent.rs`) is craft-agent's chat panel. It runs the person's
  own Claude Code, Codex or OpenCode against the tools in `src/agent/context.rs`. Each call reaches
  the window as a `crate::agent::Call` and runs at the start of a frame on the live `App`; one that
  starts the window's work (slice, read files, save) answers when that work is done. Changes go
  through `push_undo`, files only inside the agent folders (`Roots`). A tool that overlaps the
  `--mcp` server keeps its name and arguments. Tests build an `App` without a window
  (`App::build` with `StartOptions { no_session: true, .. }`) and call `agent_call`.
- Dialogs go through `theme::dialog`, on craft-ui's `Dialog` shell: a title row that moves the
  dialog and has a small close button, a body that scrolls, and the buttons in the footer (pass
  them with `theme::button`; Close is added last). The shell may run a body twice in one frame
  (measuring, then for real); the helper draws the measuring run invisible, so a click in the
  body still counts once.
- The runtime only leaves a key in egui's input for the app's own focused widget or for the
  window's document canvas. The plate view registers as that canvas (`view.rs`) and claims every
  bound key (`App::canvas_keys`), which is why `keys.rs` still sees them. A bare Tab with nothing
  focused arrives as a panel toggle and runs whatever is bound to Tab (`craft::TAB`).

## Adding or changing a setting

1. Add the field to the right struct in `src/profiles.rs`, with a `///` comment if its name
   doesn't say enough, and a value in that struct's `impl Default`. The structs use
   `#[serde(default)]`, so presets saved by older versions still load.
2. Add a row in `src/app/settings.rs` (`r.num`, `r.int`, `r.flag`, ...). The last argument marks
   it as an advanced setting.
3. Add the label (and tooltip) to `src/i18n/translations.tsv` with all four languages. Without a
   line the text stays English in every language. The table's own tests check the format, the
   placeholders and that headings stay in capitals.
4. If it changes resin supports, add it to `support_key` in `src/app/actions.rs`, or the cached
   supports won't be rebuilt when it changes.
5. Use it in the slicer, test it, and mention it in `docs/manual.md`.
6. If it maps to an OrcaSlicer or Bambu Studio setting, handle it in `src/import.rs`.

Changing a default changes what new prints come out as. Say so in the release notes.

## Plugins

The contract for plugin authors is `docs/plugins.md`. To write a plugin, follow
`plugins/AGENTS.md`. When you work on the host itself:

- A new plugin kind needs a manifest check (`src/plugins/manifest.rs`), a hook in
  `src/plugins/hooks/` called from the slicer or the window, a test that builds its plugin from
  WebAssembly text (`plugins::testing`), and its section in `docs/plugins.md`.
- A new command for plugins goes into `commands::ALLOWED`, with its row in `docs/plugins.md`.
  It must never read or write a file, change the person's preferences or touch another plugin.
- Printer output with no plugin turned on must stay byte-identical; `fdm::slice` is
  `slice_with` with no plugins.
- A plugin's own text isn't in `translations.tsv`: it brings its own `translations`. The
  window's text about plugins is in the table as usual.
- `--plugin-check` and `--plugin-run` drive plugins without the menus; prefer them in tests and
  when checking a change by hand. Over MCP, `plugin_check`, `plugins_list` and the `plugins`
  argument of `slice_filament` and `slice_resin` do the same (tested in `tests/mcp.rs`).
- A manifest field, kind, permission, command or icon changes `docs/plugin-manifest.schema.json`
  too; a test in `manifest.rs` fails when its lists and the host's differ.
- The examples in `plugins/examples/` that tests use are built into `tests/fixtures/plugins/`
  by their `build.sh`. Rebuild and commit the `.wasm` when you change an example or the SDK.

## Interface text

- Text in the code is English and goes through `crate::i18n::tr`. The test
  `every_translatable_string_in_the_ui_is_in_the_table` fails if a literal `i18n::tr("...")` in
  `src/app/` has no line in the table.
- The house style is plain words for someone who prints, not for a programmer. The app talks
  about "the person", not "the user". Use short sentences and the printer's terms, and keep
  jargon out (see the existing tooltips and `docs/manual.md`). The same goes for code
  comments: say what something is for and why, in plain sentences.

## Tests

- Unit tests live next to the code (`#[cfg(test)] mod tests`). FDM end-to-end tests in
  `src/fdm/tests.rs` read the finished G-code like a printer would.
- Prefer checks that measure something: volume, bounds, extruded plastic, a ray hitting the
  mesh. A test that only checks "no panic" proves little.
- Keep printer output stable. Release notes state when output for the same model and settings
  is unchanged ("Printer instructions ... are exactly the same as in 0.19.0"), so only change
  G-code or layer output on purpose, and say so.

## Dependencies

When `Cargo.lock` changes, run `packaging/flatpak/update-cargo-sources.sh` and commit the new
`packaging/flatpak/cargo-sources.json`. The Flatpak build has no network and fails without it.

## Git, branches, releases

- Work on a branch, never on `main`; changes land through pull requests on GitHub
  (`Jorgen-VikingGod/HybridSlicer`). Branch names used so far: `feature/...`,
  `fix/...`, `docs/...`, `release/X.Y.Z`.
- Commit subject: `Area: what changed` in plain words (`Raft: round vent holes on a staggered
  grid`, `CI: upload each checksum file once`), or a plain sentence. The body explains why.
  Write `Closes #N` when it fixes an issue.
- When you merge a pull request someone else wrote, name its author when you report the
  merge: their GitHub `@login`, or the name they chose in `contributors/people.toml`. Credit
  them in the next release notes too (see *Making a release*).
- Installers, signing and the apt repository are described in `docs/distribution.md`. Don't
  touch the signing setup or the secrets it names unless asked.

## Making a release

A release is version `X.Y.Z` (for example `0.21.0`). The tag is `vX.Y.Z`, and the GitHub
release is named `HybridSlicer X.Y.Z`.

1. **Branch** `release/X.Y.Z` from an up-to-date `main`.
2. **Write the release notes** as `release-notes/vX.Y.Z.md`, in the same form as the earlier
   ones (read the latest first):
   - one opening line: `**HybridSlicer X.Y.Z** ...` summing up the release in a sentence;
   - `## New` for new features and `## Better` for improvements (and `## Fixed` if needed),
     each a list of short bold lead-ins followed by plain sentences for the person who prints;
   - a closing line saying whether printer output changed, for example "Printer instructions
     for the same model and settings are exactly the same as in 0.19.0.", or what changed and
     why (a new default, a fix).
   Collect the content from the commits and merged PRs since the last tag
   (`git log vPREVIOUS..main`). Leave out internal changes that the person never sees.
   - When an entry fixes or answers a GitHub issue, name the issue and link it at the end of
     the entry, for example
     `([#122 Resin hole slice](https://github.com/Jorgen-VikingGod/HybridSlicer/issues/122))`.
     The release notes are also the text of the GitHub release, so the links show up there.
     List the fixed issues, with their names and links, in the release pull request's
     description too.
   - Credit everyone whose pull request is in the release, except the maintainer. End their
     entry with the pull request's name, link and author, for example
     `([#287 Right-click menu: ...](https://github.com/Jorgen-VikingGod/HybridSlicer/pull/287), by [@J-x-O](https://github.com/J-x-O))`,
     and thank them in a `## Thanks` section before the closing line, as in 0.31.0 and
     0.32.0. Use the name they chose in `contributors/people.toml` (`Real Name (@login)`)
     when there is one, else their `@login`. Find them with
     `gh pr list --state merged --search "merged:>=YYYY-MM-DD"` since the last release.
3. **Bump the version** in one commit named `Release X.Y.Z`:
   - `contributors/contributors.json`: run `python3 contributors/update.py` (needs `gh`) so
     the About window credits everyone up to this release;
   - `Cargo.toml` (`version = "X.Y.Z"`) and `Cargo.lock` (run `cargo build` so the lock
     file follows);
   - `README.md`: the Flatpak file name in the install example
     (`HybridSlicer-X.Y.Z-x86_64.flatpak`);
   - `packaging/flatpak/io.github.jorgen_vikinggod.HybridSlicer.metainfo.xml`: a new
     `<release version="X.Y.Z" date="YYYY-MM-DD">` at the top of `<releases>`, with a
     one-paragraph `<description>` and the `<url>` of the release tag;
   - the new `release-notes/vX.Y.Z.md`.
4. **Check it:** `cargo test` passes, and `cargo build --release --locked` works.
5. **Push** the release branch and open a pull request named `Release X.Y.Z` into `main`.
6. **After the merge, tag the merge commit** on `main` and push the tag:

       git checkout main && git pull
       git tag vX.Y.Z
       git push origin vX.Y.Z

7. **Publish the GitHub release** from that tag, with the release notes as its text:

       gh release create vX.Y.Z --title "HybridSlicer X.Y.Z" --notes-file release-notes/vX.Y.Z.md

   Publishing starts `.github/workflows/release.yml` (installers, signatures, checksums) and
   `flatpak-bundle.yml` (the `.flatpak` file). Check that both runs finish and that the files are
   attached to the release.
8. **Pin the Flatpak manifest** to the new release in a follow-up branch and PR
   (`release/X.Y.Z-flatpak-pin`, commit `Flatpak: pin to vX.Y.Z`): in
   `packaging/flatpak/io.github.jorgen_vikinggod.HybridSlicer.yml` set `tag: vX.Y.Z` and
   `commit:` to the full hash the tag points at (`git rev-parse vX.Y.Z^{commit}`).
9. **The website follows by itself:** `website.yml` rebuilds hybridslicer.de once "Release
   installers" has finished, with the new download links and release notes. Check that it ran
   (see `website/README.md`).

Pushing, tagging and publishing are visible to everyone and start the release builds. Do steps
5 to 8 only when the maintainer has asked for the release, and confirm before each one.

## Not yet proven

Printed files haven't been tried on real printers, and only Linux has been built and run so
far. Don't claim that a change "works on printer X" or "works on Windows/macOS" unless it was
actually checked there.
