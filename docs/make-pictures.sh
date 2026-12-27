#!/bin/sh
# Remakes every picture in the README and the manual from the release build.
# Usage: docs/make-pictures.sh   (run from the project folder, after cargo build --release)
set -e
BIN=./target/release/hybridslicer
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT

# The pictures don't depend on the settings of whoever runs this: a fresh settings folder,
# English (German for the German website), no update check, dark theme unless a step switches to light.
export HYBRIDSLICER_CONFIG="$TMP/config"
mkdir -p "$HYBRIDSLICER_CONFIG" "$TMP/de"
# theme <Dark|Light> [language]
theme() {
  cat > "$HYBRIDSLICER_CONFIG/config.toml" <<EOT
schema_version = 1

[appearance]
theme = "$1"

[general]
language = "${2:-en}"

[updates]
check_at_start = false
EOT
}
theme Dark

# Full-size picture for the README.
big() { out=$1; shift; $BIN --screenshot "$TMP/$out" "$@" >/dev/null; rm -f "docs/$out"; optipng -quiet -o2 -out "docs/$out" "$TMP/$out"; echo "docs/$out"; }
# Smaller picture for the manual.
man() {
  out=$1; shift
  $BIN --screenshot "$TMP/$out" "$@" >/dev/null
  ffmpeg -v error -y -i "$TMP/$out" -vf scale=1400:875:flags=lanczos "$TMP/s-$out"
  rm -f "docs/manual/images/$out"; optipng -quiet -o2 -out "docs/manual/images/$out" "$TMP/s-$out"; echo "docs/manual/images/$out"
}

big fdm-preview.png --slice
big fdm-painted.png --printer "Snapmaker U1 (0.4 nozzle)" --demo-paint --zoom 1.6
big resin-preview.png --resin --supports --hollow --slice --cut-view
big resin-prepare.png --resin --supports --hollow --cut-view
# For the "Inside the app" screens on the website's start page.
big fdm-prepare.png
big fdm-multi-tool.png --printer "Snapmaker U1 (0.4 nozzle)" --slice --demo-paint --scheme Filament --zoom 1.6
big fdm-find.png --find seam

man fdm-prepare.png
man fdm-lay-flat.png --tool lay-flat
man fdm-cut.png --tool cut
man fdm-measure.png --tool measure
man fdm-paint.png --printer "Snapmaker U1 (0.4 nozzle)" --tool paint --demo-paint --zoom 1.6
man fdm-mixes-painted.png --tool paint --demo-mixes --demo-paint
man fdm-settings-quality.png --tab 0
man fdm-settings-strength.png --tab 1
man fdm-settings-speed.png --tab 2
man fdm-settings-support.png --tab 3
man fdm-settings-other.png --tab 4
man fdm-printer-editor.png --window printer
man fdm-filament-editor.png --window material
man fdm-mixes-editor.png --demo-mixes --window mixes
man fdm-send.png --window send
man preferences.png --window preferences
man preferences-agent.png --window preferences:agent
man agent-panel.png --window agent
man fdm-preview.png --slice
man fdm-preview-speed.png --slice --scheme Speed
man fdm-preview-filament.png --slice --demo-mixes --demo-paint --scheme Filament
man fdm-tree-supports.png --printer "Snapmaker U1 (0.4 nozzle)" --supports --slice --zoom 2.5
man resin-prepare.png --resin
man resin-supports.png --resin --supports
man resin-support-points.png --resin --supports --tool support-point
# A small trough held by supports, branches, a bridge, braces and a kickstand placed by hand.
man resin-hand-supports.png --resin --tool support-point --zoom 1.8 docs/automation/hand-placed-supports.hsproject
man resin-settings-supports.png --resin --supports --tab 2
man resin-hollow.png --resin --hollow --cut-view
man resin-drain-holes.png --resin --hollow --tool drain-hole
man resin-preview.png --resin --supports --hollow --slice
man resin-cut.png --resin --supports --slice --cut-view

# The Plugins chapter, with the example plugins the tests use installed.
mkdir -p "$HYBRIDSLICER_CONFIG/plugins"
cp tests/fixtures/plugins/pause_at_height.wasm tests/fixtures/plugins/feature_flow.wasm tests/fixtures/plugins/numbered_gcode.wasm \
   tests/fixtures/plugins/stair_steps.wasm tests/fixtures/plugins/subdivide.wasm tests/fixtures/plugins/big_layer_care.wasm \
   tests/fixtures/plugins/cube_maker.wasm "$HYBRIDSLICER_CONFIG/plugins/"
man fdm-plugins-tab.png --tab 5
man fdm-plugins-manage.png --window plugins
# The cube maker's card beside the model, with the cards above it folded so it shows.
man fdm-plugin-card.png --fold plates,objects,placement,model,this_model
big fdm-plugins.png --tab 5

# The German website's pictures, with the program in German (docs/de/).
theme Dark de
big de/fdm-plugins.png --tab 5
rm -rf "$HYBRIDSLICER_CONFIG/plugins"
big de/fdm-prepare.png
big de/fdm-preview.png --slice
big de/fdm-multi-tool.png --printer "Snapmaker U1 (0.4 nozzle)" --slice --demo-paint --scheme Filament --zoom 1.6
big de/fdm-find.png --find naht
big de/fdm-printer-editor.png --window printer
big de/fdm-filament-editor.png --window material

# One picture in the light theme, for comparison.
theme Light
man fdm-prepare-light.png
