# HybridSlicer manual

HybridSlicer slices models for **filament (FDM)** printers and **resin (MSLA)** printers in one program. This manual explains every feature, how to use it, and gives examples and hints. The pictures were taken from the program itself.

**Contents**

- [Getting started](#getting-started)
- [Filament (FDM)](#filament-fdm)
  - [Preparing the plate](#preparing-the-plate)
  - [Printers, filaments and print settings](#printers-filaments-and-print-settings)
  - [Importing your own presets](#importing-your-own-presets)
  - [Layers and line width](#layers-and-line-width)
  - [Walls](#walls)
  - [Infill](#infill)
  - [Top and bottom surfaces](#top-and-bottom-surfaces)
  - [Ironing and fuzzy skin](#ironing-and-fuzzy-skin)
  - [Z contouring](#z-contouring)
  - [Seam and scarf seam](#seam-and-scarf-seam)
  - [Size accuracy: holes, cracks and the first layer](#size-accuracy-holes-cracks-and-the-first-layer)
  - [Supports](#supports)
  - [Skirt, brim and raft](#skirt-brim-and-raft)
  - [Spiral vase](#spiral-vase)
  - [Speed, acceleration, flow and cooling](#speed-acceleration-flow-and-cooling)
  - [Retraction, Z-hop and machine limits](#retraction-z-hop-and-machine-limits)
  - [Several filaments and the prime tower](#several-filaments-and-the-prime-tower)
  - [Painting with filaments](#painting-with-filaments)
  - [A filament for each feature](#a-filament-for-each-feature)
  - [Several nozzle sizes](#several-nozzle-sizes)
  - [Mixed filaments (colour mixing)](#mixed-filaments-colour-mixing)
  - [Painting supports, seams and fuzzy skin](#painting-supports-seams-and-fuzzy-skin)
  - [Height ranges](#height-ranges)
  - [Added parts: cut-outs, modifiers, support blockers](#added-parts-cut-outs-modifiers-support-blockers)
  - [Pause, filament change and G-code at a layer](#pause-filament-change-and-g-code-at-a-layer)
  - [No-go areas on the bed](#no-go-areas-on-the-bed)
  - [The preview](#the-preview)
  - [Calibration tests](#calibration-tests)
  - [Saving and sending the print](#saving-and-sending-the-print)
- [Resin (MSLA)](#resin-msla)
  - [Preparing the plate](#resin-preparing-the-plate)
  - [Printer, material and print settings](#printer-material-and-print-settings)
  - [Orienting the model](#orienting-the-model)
  - [Supports](#resin-supports)
  - [Hollowing and drain holes](#hollowing-and-drain-holes)
  - [Floating parts and trapped resin](#floating-parts-and-trapped-resin)
  - [Smoothing, bottom layers and elephant foot](#smoothing-bottom-layers-and-elephant-foot)
  - [Exposure test piece](#exposure-test-piece)
  - [The preview and cut view](#the-resin-preview-and-cut-view)
  - [Saving the print](#saving-the-print)
- [Plugins](#plugins)
  - [Installing and removing plugins](#installing-and-removing-plugins)
  - [Using a plugin in a print](#using-a-plugin-in-a-print)
  - [What else plugins can add](#what-else-plugins-can-add)
  - [Support fins](#support-fins)
  - [Writing a plugin](#writing-a-plugin)
- [The agent panel](#the-agent-panel)
- [Use with AI agents (MCP)](#use-with-ai-agents-mcp)
- [Tips for both](#tips-for-both)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Command line](#command-line)

> **Not yet tried on real printers.** The files the program writes haven't been checked on every printer. Print something small first, especially with a new printer, a new file type (such as CTB) or a new feature.

---

## Getting started

![The workspace: printer and settings on the left, the plate in the middle, the model on the right](manual/images/fdm-prepare.png)

1. **Add a model** with **File → Add models…** (Ctrl+O), by dropping a file onto the window, or from the **Add** menu (a starter bear, a cube, a cylinder or a sphere). The program opens STL, OBJ, 3MF, PLY, glTF (.gltf, .glb), FBX and STEP (.step, .stp) files. glTF files are in metres and FBX files name their own unit; both are turned into millimetres with Z up.
2. **Choose Filament or Resin** at the top. The two modes keep their own printer, material and settings.
3. Pick the **printer** and **material** in the left panel, then the **print quality** preset.
4. Press **Slice plate** (Ctrl+R). When it is done the view switches to **Preview**; Tab flips between *Prepare* and *Preview*.
5. **Save G-code** (filament) or **Save print** (resin), or send it to a network printer.

**Your workspace.** Both side panels are made of cards: drag a card by its title to reorder it or move it to the other panel, click a title to fold it away, right-click for *Move up, down, to the other panel*. **View → Restore default layout** puts everything back. The program remembers your layout, language and theme (View → Theme, View → Language), and the window's size and place. At first the language and the theme follow the system: the system's language if there is a translation for it, and light or dark as the system is set, switching when the system does.

![The same workspace in the light theme](manual/images/fdm-prepare-light.png)

**Preferences.** **File → Preferences…** (Ctrl+,) holds your own choices in one place: the theme and the system title bar under *Appearance*, the *Language*, the check for *Updates* at start, and the [agent](#the-agent-panel). The search field at the top finds a setting by name. The theme and the language show at once; **OK** keeps them, **Cancel** puts back what was there. The same choices are still in the View and Help menus.

![File → Preferences…](manual/images/preferences.png)

**The title bar.** On most desktops the program draws its own title bar, with the window buttons in your desktop's style and order (GNOME, KDE, Windows) and the traffic lights on macOS. The top row is the title bar: the menus, the Filament and Resin switch and Slice sit in it, and dragging an empty part of it moves the window. On tiling desktops such as Sway or Hyprland the system's frame stays, and the row sits under it. **View → Use system title bar** gives it to the system everywhere, from the next start.

**Hint:** the search box above the print settings (*Find a setting…*) finds a setting in every tab. Turn on **Advanced** to see the settings that are hidden by default.

---

# Filament (FDM)

## Preparing the plate

![Tools down the left side of the plate: move, turn, resize, lay flat, cut, support point, measure and paint](manual/images/fdm-prepare.png)

- **Move, Turn, Resize** (keys M, R, S): drag the arrows or rings on the model (a press a little beside one still takes it), or type exact values in the **Placement** card (*Position*, *Turn*, *Size*). *Keep proportions* scales evenly; *Actual size* goes back to 100%. With any of the three, dragging the model itself, away from its arrows and rings, slides it across the plate; a press a few pixels beside a thin part still takes hold of it.
- **Lay a face flat** (F): click a face, and the model turns so that face lies on the plate. ![Lay flat tool](manual/images/fdm-lay-flat.png)
- **Cut** (C): slices the selected models with a plane across X, Y or Z, at the position you set; useful to split a big model or to print it flat. *Lay the cut faces on the plate* turns each piece onto its cut face. *Find room for the pieces* places them in free space; turned off, they stay where the model was, just apart. Only the pieces move, never the rest of the plate.
  ![Cut tool](manual/images/fdm-cut.png)
- **Measure**: click two points to read the distance.
  ![Measure tool](manual/images/fdm-measure.png)
- **Arrange the plate** (A) packs the models; **Arrange the selection** (Shift+A) packs only the selected ones around the models already on the plate and leaves the rest where they are. **Space between models**, under those buttons, sets how far apart they are packed, separately for filament and resin; it is measured between the models themselves, so with a small space resin rafts may meet and print as one. **Auto-orient** (O) turns a model so it needs the fewest supports. In resin mode it weighs the largest layer that peels off the film, how much surface needs supports, flat areas that would stick to the film, how tall the print gets and whether it would sway, and picks the best balance. The largest layer and the supports count most; height only costs time and counts little. A flat plate ends up standing on an edge, a rod or a cylinder leaning, and a figure on a base standing on it, leaning. **On the plate** lowers it to the bed.
- **Repair** (in the *Model* card) fixes holes, small gaps and faces pointing the wrong way, and removes loose crumbs and copies of parts hidden inside others (a hollow turned inward stays). **Split into parts** separates pieces that are not joined. **Edit → Merge into one** does the opposite: it joins the selected models into one, as they are placed. **File → Save selection as STL…** saves just the selected models as one STL file. The card tells you if the model is *Solid and watertight*.
- **Simplify** (in the *Model* card) gives a model with too many triangles fewer, without moving its surface by more than the amount next to the button (± 0.05 mm to start with). Open edges stay where they are.
- **Join**, **Subtract** and **Intersect** show in the *Model* card when two or more models are selected. *Join* makes them one solid without the parts inside each other, *Subtract* takes the others out of the model selected first, and *Intersect* keeps only where they overlap. The result takes the print settings of the first model. Hollowed models are combined before hollowing.
- **Text and drawings** (in the *Model* card) puts raised or cut text on the selected model: type the text, choose the *Height* of the capital letters, the *Depth*, the *Side* of the model (top, front, back, left or right) and whether to *Cut into the model*, then **Add text**. The text goes in the middle of that side and follows the surface under it, so it sits on curved faces too. **Add SVG…** does the same with the filled shapes of an SVG drawing (outlines alone are left out); *Height* is then the height of the whole drawing. *Font* takes a font family installed on the computer; left empty, a common bold sans is used. With no model selected, the text or drawing becomes a model of its own, lying in the middle of the plate.
- **Several copies:** *Duplicate* (Ctrl+D) or *Make several copies* with the space between them. **Several plates** (the *Plates* card) hold different arrangements in one project.
- **Undo / Redo** (Ctrl+Z, Ctrl+Shift+Z). While you type in a field, they take back the typing instead; Enter or Escape leaves the field.

**Examples**
- A statue with a flat back: use *Lay a face flat* on the back, so it needs no support there.
- A tall thin model: *Cut* it in two halves and print each half flat; glue them afterwards.

**STEP files.** A STEP file holds exact curved surfaces, which the program cuts into fine triangles, converting the file's unit (mm, cm, m, inch) to millimetres. Some STEP files use shapes the reader can't handle yet; then the program says so. Export STL or 3MF from your CAD program in that case.

## Printers, filaments and print settings

![The printer and material card, with print settings below](manual/images/fdm-settings-quality.png)

- **Printer**: choose one from the list or press **Edit** to change bed size, nozzle, firmware (Marlin, older Marlin 1.x, Klipper, RepRapFirmware, Repetier, Smoothieware), retraction, start and end scripts. *Keep this printer in my list* saves your changes as your own printer.
  ![The printer window](manual/images/fdm-printer-editor.png)
- **Filament**: one list per tool head. **Edit** changes temperatures, fan, flow, pressure advance and cost.
  ![The filament window](manual/images/fdm-filament-editor.png)
- **Print quality** presets: *0.20 mm Balanced*, *0.20 mm Strong (40% infill)*, *0.20 mm Vase* and more. Change any setting and the preset shows a star; **Save** keeps it as your own preset (named with "(mine)" when it would replace a built-in one).
- A **Snapmaker U1** is included with four tool heads, five nozzle sizes and the start/end scripts it needs.
- Popular printers are in the list with their makers' bed size, height and limits: Prusa MK4S, Core One and MINI+; Bambu Lab A1, A1 mini, P1S and X1 Carbon; Creality K1, K2 Plus and Ender-3 V3; Elegoo Neptune 4; Anycubic Kobra 3; Qidi Q1 Pro and Plus4; Sovol SV08; Voron 2.4 (350) and Trident (300). Their start scripts are short and plain (heat, home, prime line; Prusa printers also measure the bed, Voron printers call `PRINT_START`). For the maker's own start routine, paste it in under **Edit**, or add the printer from an installed slicer (see [Printers from an installed slicer](#printers-from-an-installed-slicer)).
- Besides PLA, PETG, ABS, ASA, TPU, nylon and PC, the filament list has PLA-CF, PETG-CF, PA-CF, PC-ABS, HIPS, PVA and PP. Carbon-filled filaments wear brass nozzles quickly: use a hardened one.

**Scripts** in the printer window can use `{bed_temp}`, `{nozzle_temp}`, `{bed_x}`, `{bed_y}`, `{height}`, `{layer_height}`, `{filament_type}`, `{nozzle_temp-50}` and `{tool}` (in the tool change script).

Scripts written for OrcaSlicer, Bambu Studio or PrusaSlicer work as they are. Their placeholders in `{...}` or `[...]` are filled in, sums such as `{print_bed_max[1]*0.8}` or `{min(max_layer_z+2, printable_height)}` are worked out, and `{if ...}`, `{elsif ...}`, `{else}`, `{endif}` blocks print the right part. That covers the bed mesh over the print (`adaptive_bed_mesh_min`, `adaptive_bed_mesh_max`, `bed_mesh_probe_count`, `bed_mesh_algo`), the print's height (`max_layer_z`, `total_layer_count`), the bed (`print_bed_min`, `print_bed_max`, `printable_height`) and the temperatures, nozzle and filament of each tool. Layer numbers count from 1, as in `{layer_num}`. A line with a placeholder HybridSlicer doesn't know is turned into a comment, so the printer never gets text it can't read, and the slice shows a warning naming it. Placeholders inside a comment are left as they are.

**Hints**
- Start from the preset closest to what you want, change one thing at a time, and save it under your own name.
- A setting with a small arrow beside it is not at the preset's value; click the arrow to go back.
- You can paste text into the script boxes from other programs.

## Importing your own presets

### Printers from an installed slicer

If OrcaSlicer or Bambu Studio is installed on the computer, **Add printer from library…** (under the print quality list, filament mode) offers every printer they have profiles for. Choose the **Maker**, type part of the model or nozzle in **Search**, pick a line such as *Ender-3 V3 · 0.4 mm nozzle* and press **Add printer**. The printer comes in with the filaments and print settings its maker made for it, and all three are chosen at once.

- The profiles are read where the other slicer keeps them; nothing is copied into HybridSlicer except the presets you add.
- The usual places are found by themselves: the installed program (also as a Flatpak) and the copies those programs keep among their settings. For an AppImage or an unusual place, press **Choose folder…** and pick the program's folder or its `profiles` folder.
- What has no counterpart here is listed after adding, as with **Import profiles…** below.

### Presets you exported

**Import profiles…** (under the print quality list) reads printer, filament and print presets you exported from OrcaSlicer or Bambu Studio: plain `.json` files or their export bundles (`.orca_printer`, `.orca_filament`, `.bbscfg`, `.bbsflmt`, `.zip`). The button is also in resin mode, where it reads resin printers, resins and print settings from PrusaSlicer `.ini` files: a config bundle, or a single exported preset.

- Choose several files at once; a preset that inherits from another is completed from the files you picked.
- A report lists parent presets that were missing (their settings come from our defaults) and settings that have no counterpart here. Nothing is dropped silently.
- Imported presets never replace built-in ones; a clashing name gets "(imported)" added.
- Start and end scripts are copied as they are; their placeholders are filled in when you slice (see *Scripts* above). If the slice warns about a placeholder it doesn't know, change that line in the printer's scripts.

## Layers and line width

*Print settings → Quality.* **Layer height** (thinner is smoother and slower), **First layer height** (a thicker first layer sticks better), **Adaptive layers** (finer layers on gentle curves, thicker on straight sides; *Adaptive quality* sets how strong), **Line width**, **Outer wall width** and **First layer width**.

**Example:** a 0.4 mm nozzle prints well at 0.2 mm layers; use 0.12 mm for a smooth miniature and 0.28 mm for a quick draft. The program warns when the layers are thick for the nozzle.

**Hint:** line widths follow the nozzle of the tool that prints each feature (see [Several nozzle sizes](#several-nozzle-sizes)).

## Walls

*Print settings → Strength → Walls.*

- **Wall loops**: more walls make a stronger part. Two is normal, three or four for functional parts.
- **Outer wall first**: better accuracy, slightly worse overhangs. **Inner-outer-inner walls**: first inner wall, then outer, then the rest (needs three or more); clean overhangs with good accuracy.
- **One wall on top**: a single wall on islands open to the sky, for a smoother top. **Reverse wall direction**.
- **Detect thin walls** prints features too narrow for a loop; **Fill gaps** fills narrow spaces between walls.
- **Wall generator** chooses how walls are made. *Classic* prints every loop at one width. *Variable width* keeps loops where they fit and prints narrower places with lines as wide as the space: a thin rib, small lettering or the gap between two loops comes out solid, without a loop folded over itself. With variable width, **Narrowest line** (percent of the nozzle) leaves out anything narrower, **Width change length** sets how gently a line widens or narrows, and **Width change angle** keeps blunt corners from getting a short line of their own. With variable width, *Detect thin walls* and *Fill gaps* have no effect: the variable lines do both.

**Hint:** a wall count is set for a whole model under *This model only → Own wall loops*, or for part of its height with [height ranges](#height-ranges).

## Infill

![Strength tab with the infill settings](manual/images/fdm-settings-strength.png)

*Print settings → Strength → Infill.* **Infill density** (15% suits most decorative prints), **Infill pattern**, **Infill angle**, **Infill anchor** (longest link between lines) and **Infill overlap**.

**Twenty-three patterns:** grid, lines, rectilinear, triangles, cubic, quarter cubic, adaptive cubic, support cubic, stars, gyroid, TPMS-D, TPMS-FK, honeycomb, 3D honeycomb, 2D lattice, lateral lattice, locked zag, concentric, cross hatch, lightning, Hilbert curve, Archimedean chords and octagram spiral.

- **TPMS-D** and **TPMS-FK** are smooth surfaces that repeat in every direction (the diamond surface and Fischer–Koch's), cut at each layer; like gyroid, they are strong every way.
- **Lateral lattice** has two sets of lines that lean opposite ways as they rise, crossing into slanted struts.
- **Locked zag** prints saw-tooth lines whose teeth swap sides every layer, so each layer locks into the one below.
- **Adaptive cubic** is cubic at half the density in the middle of the part, and at the full density along the walls and up to 3 mm under each top. It saves plastic where nothing needs holding.
- **Support cubic** is cubic only in a cone under each top surface, and nothing elsewhere.

| Want | Try |
| --- | --- |
| Strong in every direction | Gyroid, cubic, 3D honeycomb |
| Fast and light | Lines, grid, lightning (only supports the top skin), support cubic, adaptive cubic |
| Flexible or decorative walls | Concentric, honeycomb |
| Pretty see-through prints | Hilbert curve, octagram spiral |

**Infill every** prints the sparse infill once every so many layers, as tall as all of them, which is faster; it goes no taller than the nozzle is wide, and the solid layers near the top and bottom keep their own height. **Infill lines side by side** lays each infill line as several lines next to each other, spaced so the density stays the same: stiffer struts with fewer of them.

Each pattern in the *Infill pattern* list has a small picture of one layer beside its name, drawn by the slicer itself. Hold the pointer over a picture for a larger one, with a layer higher up shown faintly behind it: that shows which patterns turn or shift from layer to layer.

**Examples:** *0.20 mm Strong (40% infill)* for a bracket; 5% lightning for a vase that only needs its top supported.

**Hints:** give one model its own density with *This model only → Own infill*. Print the infill with a bigger nozzle for speed (see [A filament for each feature](#a-filament-for-each-feature)).

## Top and bottom surfaces

*Print settings → Strength → Top and bottom.* **Top layers**, **Bottom layers**, **Top pattern** and **Bottom pattern** (monotonic, zig-zag, concentric), **Top surface density** and **Bottom surface density** (fill them less than solid to save time; 100 is solid).

**Keep shell thickness on slopes** measures the shell across a sloped surface instead of straight up or across. Top and bottom layers are counted straight up and down, and walls straight across, so on a dome or a slope the shell can come out thinner than either. With *All*, solid infill goes wherever the inside comes closer to the surface than the walls are thick (sideways) or the top and bottom layers are deep (up and down). *Critical only* skips pieces narrower than half a line, which saves time where the walls nearly cover it. **Solid layer every** prints a whole solid layer every so many layers, which makes a tall part stiffer.

Bridges (surfaces printed over air) have **Bridge speed** and **Bridge flow**, and **Thick bridges** (*Support* tab) prints them as round strands as wide as the nozzle, which sag less over long gaps.

Next to *Thick bridges*:

- **Extra bridge layer** lays the layer on top of a bridge as a bridge too, across the first one. The surface above a bridge comes out flatter.
- **Counterbore bridging** helps where a screw hole starts on top of a wider hole (a counterbore printed upside down). Lines across the wide hole would end in the screw hole, held at one end only. Instead, the first layer leaves a slot as wide as the screw hole, so every line runs from wall to wall; the next layer bridges across the slot, leaving a square round the hole; the layer after closes the square.
- **Internal bridges** lays solid layers that rest on sparse infill (the first solid layer under a top surface) like bridges: in the direction of the shortest span, or the **Internal bridge angle** you set, with their own **density** and **flow**. They print at the bridge speed and with the bridge fan.

**Hint:** four top layers at 0.2 mm give a closed, smooth top. Use more for thin nozzles or low infill.

## Ironing and fuzzy skin

*Print settings → Quality → Surface.*

- **Ironing** runs the hot nozzle over the top surface with very little flow to smooth it. **Ironing type**: all top surfaces, topmost only, or all solid layers. Adjust *Ironing flow*, *spacing* and *speed*. Ironing is slow: use it on small flat tops.
- **Fuzzy skin** roughens outer walls for grip or looks. Choose which walls (*outline*, *holes* or *both*) and the *thickness*. To roughen only a part of a model, [paint it](#painting-supports-seams-and-fuzzy-skin).
  - **Fuzzy pattern**: *Classic* puts random bumps at every point. *Smooth* (soft hills), *Ridged* (sharp crests), *Cells* (like a honeycomb or cracked mud) and *Ripples* (even waves) are patterns in space, so they carry on from one layer to the next. **Fuzzy pattern size** sets how large the features are; **Fuzzy detail** lays finer copies of the pattern on top, each **Fuzzy detail strength** times as strong as the one before. The same settings always give the same file.
  - **Fuzzy skin by**: *Move the nozzle* in and out (as before), *Change the flow* (the nozzle stays on the wall and lays more or less plastic, as if the wall were that much thicker or thinner there), or *Both*.

**Example:** fuzzy skin on a handle for grip, nothing on the rest.

## Z contouring

*Print settings → Quality → Surface* (shown with *Advanced*).

Every layer leaves a small step on a slope or a curve. **Z contouring** (also called Z anti-aliasing) moves the nozzle up and down *within* a layer, so the top-surface lines, ironing and the walls just under the top follow the model's real surface instead of the flat layer. Domes, chamfers, rounded edges and gentle slopes come out smoother, and the rest of the print keeps its layer height.

- **Z contouring** turns it on.
- **Lowest contour height** (default 0.05 mm) is the thinnest a contoured line may get. Layers are also cut this far above their bottom, so a lower value lets lines follow the surface further down, and a higher one keeps lines thicker. Top-surface lines can also rise by up to this much above the layer; walls are never raised.
- **Lower walls steeper than** (default 35°): on surfaces steeper than this, walls are lowered a little more, so their outer edge meets the slope instead of their middle. 0 turns it off.
- **Keep fill direction** lays solid and top lines in the same direction on every layer instead of turning them 90°, which gives a more even look on contoured tops.

A contoured line gets the plastic for its own thickness: lower lines get less. In the preview the lines show at the height they are printed.

**Good to know**

- Only surfaces that face up gain. Overhangs and the undersides of curves keep their steps.
- The first layer always stays flat on the plate, and spiral vase layers are not contoured.
- A flat top doesn't change at all, so turning it on costs nothing on boxy parts. Slicing takes a little longer.
- The printer moves Z a little while it extrudes, which every common firmware can do.

**Example:** a dome or a filleted lid at 0.2 mm layers with Z contouring on, and ironing on the top for an even finish.

## Seam and scarf seam

*Print settings → Quality → Seam.*

- **Seam position**: *Aligned* (corners hide it), *Nearest*, *Back* or *Random*. **Seam gap** stops slightly short to hide the join. **Stagger inner seams** keeps inner walls from lining up.
- **Scarf seam** fades the outer wall in and out over a stretch at the seam (*Scarf length*, *Scarf start flow*), so it leaves no bump. It needs a good flow and slow, clean walls to shine.
- **Paint** seam enforcers and blockers to choose where seams go (see below).

**Hint:** put the seam at the back of the model (*Back*) or on a sharp inside corner (*Aligned*).

## Size accuracy: holes, cracks and the first layer

*Print settings → Quality → Size accuracy.*

- **Size correction**: grow or shrink outlines to match real measurements. **Hole size correction** moves holes on their own (positive makes them bigger).
- **Polyholes**: redraw small round holes as polygons that print to size (*Polyhole up to* sets the largest hole). Great for holes that take a bolt.
- **Close gaps up to**: closes cracks in the model's skin up to this width while slicing; handy for models with tiny holes in the surface.
- **Elephant foot fix**: pulls the first layer in so it doesn't bulge.

**Example:** print a 5 mm hole test; if the bolt does not fit, set *Hole size correction* to 0.1 mm.

## Supports

![Tree supports in the preview](manual/images/fdm-tree-supports.png)

*Print settings → Support.*

![The Support tab](manual/images/fdm-settings-support.png)

- **Support type**: none, normal (grid), tree or organic tree. Tree supports use less plastic and are easier to remove. **Organic tree supports** are round branches that start thin under each overhang, grow thicker on the way down, lean round the model with room to spare (never through it) and join into trunks as thick as the branches they carry. Set the **Organic branch angle** (how far a branch may lean), the **Organic branch diameter** (how thick a single branch grows) and the **Organic tip diameter** (thinner tips break away more cleanly).
- An installed **support plugin** adds a type of its own to the list, under its name. Picked, the plugin decides where the supports go and how they are shaped, and its own settings show below on the Support tab. The gaps, the support and interface patterns and their spacing still count, so the supports print the way you set them. Painted support enforcers still get ordinary supports. You see its supports on the plate before slicing: support in grey, the layers under the model in green-blue and pieces that print with the model in amber. They are built again a moment after you move a model or change a setting. Faces the plugin wants you to look at are painted on the model, and what it says about each model is listed below its settings.
- **Support style** (normal supports): *Snug* follows the outline of what it holds up; *Grid* fills a rectangle around it.
- **Support from angle**, **Only from the plate**, **Top gap** (empty layers between support and model), **Side gap**, **Support spacing**, **Interface layers** and **Interface spacing** (dense layers just under the model), and for tree supports **Tree branch angle** and **Tree tip radius**.
- **Interface pattern**: *lines* that cross the layer below, a *grid* both ways on every layer, *concentric* loops that follow the outline, or *interlaced* lines that turn a right angle every layer and shift half a gap every other one. **Iron the support top** irons the last interface layer (with the ironing spacing and flow), so the underside of the model comes out smoother.
- **Support base pattern**: *lines*, which go the same way on every layer and stack into thin walls that are easy to snap off; *crossed lines*, which turn every layer; *honeycomb*; or *lightning*, which keeps only what the interface above needs and thins out toward the plate, saving plastic.
- **Support layer height** prints the support body in thicker layers than the model to save time: a whole number of the model's layers (0.4 mm over 0.2 mm layers prints the body every other layer, twice as tall), no taller than the nozzle is wide. Interface layers keep the model's height, so the gap under the model stays exact.
- Support that stands on the model leaves the *Top gap* below it too, so it comes off the surface it rests on. With *Only from the plate*, tree branches steer around the model to reach the plate; a branch that can't is left out whole instead of standing on the model.
- A different filament for the support and its interface (for example soluble) is chosen under [A filament for each feature](#a-filament-for-each-feature).
- To add or forbid supports in chosen places, [paint support enforcers and blockers](#painting-supports-seams-and-fuzzy-skin).

**Examples:** tree supports for a figure with outstretched arms; normal supports with *Only from the plate* for a bridge-like part.

**Hints:** more *Top gap* means easier removal but a rougher underside. A 0.2 mm gap with 2 interface layers is a good start.

## Skirt, brim and raft

*Print settings → Other → Bed adhesion.*

![The Other tab with bed adhesion, several filaments and flow ratios](manual/images/fdm-settings-other.png)

- **Skirt loops** and **Skirt distance**: lines around the print that prime the nozzle.
- **Skirt height**: how many layers tall the skirt is. **Draft shield** takes it all the way up, as a thin wall round the print that keeps drafts and cold air off it, which helps ABS and ASA in an open printer.
- **Skirt round each model**: a skirt round each model instead of one round the whole print. Skirts of models close together join into one. Printing one model after another, each model's skirt is printed just before it; a taller skirt or a draft shield then stays one layer, so the nozzle can't hit it.
- **Brim width** and **Brim type** (outside, inside holes, both, or **mouse ears**): a flat border that helps parts stay down. *Mouse ears* put round pads only at sharp outer corners (*Mouse ear angle*), where parts lift first, using far less plastic than a full brim.
- **Brim where needed**: instead of one brim width for everything, a brim only for models that stand tall on a narrow or small foot. A pin 4 mm wide and 30 mm tall gets one; a flat plate gets none. The taller a model is against its foot, the wider its brim, from 3 to 10 mm. A model's own brim (*This model only → Own brim*) still wins.
- **Raft layers** and **Raft margin**: a disposable base under the whole print.

**Example:** a tall thin box that lifts at its corners: brim type *Mouse ears*, width 6 mm.

**A brim for some models only:** select a model and tick *This model only → Own brim*. Its width is that model's brim; **0 mm** gives it none. A model left unticked follows *Brim width*. So with a 5 mm brim in the print settings, set *Own brim* to 0 on the models that don't need one; or keep the brim at 0 and give only the tall, thin model its own. A brim stops short of a model next to it that has no brim.

## Spiral vase

*Print settings → Strength → Special → Spiral vase.* One continuous wall rising in a spiral with no top. Pick the *0.20 mm Vase* preset, and print a hollow model with a solid base (bottom layers).

## Speed, acceleration, flow and cooling

![Speed tab](manual/images/fdm-settings-speed.png)

- **Speeds** for every kind of line: first layer, outer and inner walls, sparse and solid infill, top surface, gap fill, support, bridge, overhang, ironing, travel.
- **Slow down by overhang**: walls slow down in four steps by how much of the line hangs in the air (up to 25%, 50%, 75%, 100%).
- **Make overhangs printable** fills steep overhangs from below with a slope, so they print without support. **Steepest overhang** is the slope left, in degrees from upright (90 changes nothing). Holes larger than **Largest hole to fill** stay open, so a box with a lid stays hollow. This changes the shape of the part: check the preview.
- **Reverse on overhangs** prints wall loops that hang the other way round on every other layer, which pulls an edge that wants to curl back down. **Reverse from** says how much of a line must hang first.
- **Slow down for curled edges** slows walls to the overhang speed where they print on top of the layer below's own overhang, whose edge may have curled up.
- **Overhang fan from** turns the overhang fan (*Fan, bridges and overhangs* in the filament) on where at least this much of a line hangs. At 100 it comes on only for lines that hang entirely, as before.
- **Acceleration** for outer walls, inner walls, infill, top surface, bridges, first layer and travel (zero follows the default). The preview's time estimate accounts for acceleration.
- **Flow ratios** for each kind of line (*Print settings → Other*), on top of the filament's flow.
- **Fan** (filament window): *Fan, slow layers* and *Fan, fast layers*, *Fan off for layers* at the start, and extra for *bridges and overhangs*, *support interface* and *ironing*. Cooling slows small layers (*Shortest layer time*, *Slowest speed*).
- **Melt limit** (filament window) limits the speed so the nozzle is never asked to melt more than it can.
- **Less flow in small areas** gives short infill lines less plastic, so small patches of solid fill don't bulge. The *Small area flow curve* lists pairs of size and flow factor (`0, 0.5; 1, 0.7; ... 10, 1`): a line, or a zigzag that covers an area, of that size in mm prints with that share of its plastic. Lines of 10 mm and more are unchanged.
- **Largest flow change** (mm³/s²) limits how fast the flow may change from one line to the next. Where the speed or the width jumps, the line before and after slows down over a short stretch instead, which keeps walls even at high speed. 0 leaves the speeds as they are.

**Hints:** if the preview colours by *Flow* show red, the nozzle can't melt that fast; lower the speeds. Calibrate with the [calibration tests](#calibration-tests).

## Retraction, Z-hop and machine limits

*Printer window.*

- **Retraction length**, **Retraction speed**, **Return speed** and **Wipe distance**; **Shortest retract distance** (print settings).
- **Z-hop** (*Lift during travel*): *Lift type* straight, **slope** or **spiral**; *Lift only above* / *below* two heights; *Retract at layer change*.
- **Pressure advance** (filament window). With **Adaptive pressure advance** the value follows each kind of line: list a few measured points, one per line as flow (mm³/s), acceleration (mm/s²) and the value that printed best, for example `5, 1000, 0.04`. Between the points the value is read off a straight line; past the last one it stays the same. Calibration prints keep their own values. **Input shaper X / Y** frequencies and **Label objects** so a failed object can be skipped (Klipper, Marlin).
- **Thumbnails**: pictures of the plate written into the file, so the printer's screen can show what it will print. List each picture as width x height and a format, separated by commas, for example `48x48/PNG, 300x300/PNG`. The formats are **PNG** (read by Klipper screens, Prusa and most others), **JPG**, **QOI** (Prusa's newer firmware) and **BTT_TFT** (BigTreeTech touch screens, written at the very top of the file). Which sizes and formats a screen shows depends on its firmware: look it up for your printer. Leave the field empty to write no pictures. Elegoo's Neptune 3 Pro, Plus and Max and the Neptune 4 screens read pictures only in Elegoo's own ColPic form, which HybridSlicer can't write yet, so they show no picture; the print itself is not affected.
- **Machine limits** (*Top speed*, *Top acceleration*, *Cornering speed*, and the Z and extruder limits) are sent at the start of a print when *Send limits to the printer* is on.
- **Smooth arcs (G2/G3)** make smaller files and smoother motion. **Relative extrusion** and **Firmware** match your printer. Besides Marlin, Klipper and RepRapFirmware there are **Marlin 1.x (older)**, **Repetier** and **Smoothieware**: each gets the commands it understands for speed, acceleration and corner limits and pressure advance, and settings the firmware has no command for (input shaping, object labels on the older ones) are left out with a note in the file.
- **Bed mesh over the print**: probe only the area the print covers, with 5 mm around it. A line in the start script that reads just `G29` (Marlin, RepRapFirmware) or `BED_MESH_CALIBRATE` (Klipper) gets the area added. The start script can also use `{print_min_x}`, `{print_min_y}`, `{print_max_x}` and `{print_max_y}` itself.
- **Before and after layer change scripts**: lines sent at every layer change, before the nozzle rises and once it is at the new height. They can use `{layer_num}` (counting from 1) and `{layer_z}`.
- **Binary G-code**: save `.bgcode` files, as Prusa's newer printers (MK4, MK4S, Core One, MINI with current firmware, XL) read them. The moves are the same as in a `.gcode` file; the pictures and the print details go into blocks of their own, each with a check so the printer notices a damaged file. Saving a file with the `.bgcode` extension, from the command line too, always writes binary G-code. The blocks are stored without compression, so the file is about as big as the text.
- **File name**: the name offered when you save, for example `{name}_{filament_type}_{print_time}`. Empty uses the model's name.
- **Chamber** (in the filament): a chamber temperature, set with `M141` before the start script so the chamber warms while the rest heats. Scripts can use `{chamber_temp}`.

**Hint:** for a bowden printer start with 4–6 mm retraction; for direct drive 0.5–1.5 mm. Print the *Retraction test* to tune it.

## Several filaments and the prime tower

*Print settings → Other → Several filaments.* With a printer that has several tool heads (or a filament changer) you can print with several filaments in one print.

- **Prime tower**: a small tower that clears the old colour after each change. **Tower width**, **Purge per change**, **Tower X / Y**.
- **Flush volumes**: a table with how much to purge when changing from one filament (row) to another (column). Changing from dark to light purges more than the other way round.
- **Tower base** and **Tower ribs**: a wider first layer under the tower and thin fins at its corners, so a tall, narrow tower doesn't tip over.
- **Purge into infill** and **Purge into support**: after a change, the new filament first prints the infill (or the support) of the layer, and the tower only gets what is left of the purge. The old colour ends up hidden inside the model, and the tower uses less plastic. Leave it off when the infill shows through, for example with clear filament.
- **Interlocking beams**: where two objects of different filaments touch, they reach into each other with short beams, crossing from layer to layer, like woven fingers. This holds filaments together that don't stick to each other, for example PLA and TPU. **Interlocking depth** is how far the beams reach into each object, **Interlocking beam width** how wide each beam is.
- **Print order**: all objects layer by layer, or one object at a time.

**Hint:** place the prime tower where it can't collide with a model; the program moves it when needed. Fewer colour changes means less waste, so put models of one colour together.

## Painting with filaments

![The paint tool with filament swatches](manual/images/fdm-paint.png)

Choose the **paint tool** (brush icon). Pick a filament swatch, then **Brush** (drag over the model), **Fill** (a whole connected face; *Stop at creases over* sets the angle) or **Erase**. **Paint everything** and **Clear paint** act on the whole model. **Colour reaches in** sets how deep the colour goes into the part.

![A model painted with a mixed filament](manual/images/fdm-mixes-painted.png)

Each colour prints with its own filament, so tool changes and the prime tower come automatically.

**Hints:** a small reach (2–3 mm) paints only a shell and keeps the inside one colour, which saves purging. Large reach gives full-depth colour.

## A filament for each feature

In the **This model only** card choose a filament for a model's **walls**, **inner walls**, **sparse infill**, **solid infill**, **top surface**, **bottom surface**, **support** and **support interface**. Everything left on "Same as walls" follows the main filament.

**Examples:** a flexible or soluble support interface; a different colour for the inner walls (they show through thin translucent outer walls); a strong filament for the infill and a pretty one for the skin.

## Several nozzle sizes

With a printer whose tools have different nozzles (set each tool's nozzle in the printer window) every kind of line gets its width from the nozzle of the tool that prints it. Print the outer wall with a 0.4 mm nozzle for detail and the inner walls and infill with a 0.8 mm nozzle for speed.

**Hint:** the program assumes the printer's firmware applies each tool's offsets, as tool changers and IDEX printers do.

## Mixed filaments (colour mixing)

![The mixed filament window](manual/images/fdm-mixes-editor.png)

Alternate a few filaments **layer by layer** in a repeating pattern, such as red, yellow, yellow, and the eye blends the thin layers into one colour (orange here). This is often called full-spectrum printing. It suits printers with several tool heads and ornamental prints.

**Make a mix:** under the filaments press **Add a mix** (or **Add all 50/50 blends** for every pair). In the window:

- **Ratio**: set how much of the layers each filament gets; the program builds a short, even pattern.
- **Cycle**: click the filaments in the order they print, e.g. 1-2-2-4.
- **Match**: pick a colour or enter a hex code; the program finds the closest blend of your loaded filaments (*Least share per filament* keeps tiny shares out) and tells you when no blend gets close.

The colour shown is an **estimate**; real filaments blend differently. **Use it** like any filament: choose its swatch (≈) in the [paint tool](#painting-with-filaments) and paint, or *Paint everything*.

**Hints**
- Use **thin layers**, 0.08–0.12 mm, and **short patterns** of 2–4 layers. A pattern taller than about 0.2 mm shows as stripes (the window shows the pattern height).
- **Translucent filament** blends better than very opaque filament, especially black.
- Keep adaptive layers off: the pattern repeats by layer.
- Print flat, and calibrate your tool changer's XY offsets, so the colours line up.
- A thin colour reach keeps the number of tool changes down.

## Painting supports, seams and fuzzy skin

![The paint tool with the surface marks](manual/images/fdm-paint.png)

Next to filament colours the paint tool has five more kinds of mark:

- **Support enforcer**: supports appear where you paint, even if supports are off.
- **Support blocker**: no supports in the painted area, however far down it reaches.
- **Seam enforcer / Seam blocker**: choose where outer walls start and where they must not.
- **Fuzzy skin**: roughen only the painted part of the outer wall.

Marks are shown in green, red, blue, orange and violet, and are saved with the project.

**Examples:** block supports inside a decorative hole so it stays clean; enforce a seam along the back edge of a vase; fuzzy skin only on the grip of a handle.

**Hint:** painting a mark replaces another mark on the same triangles, but never removes filament colour.

## Height ranges

In the **This model only** card press **Add a height range** and give a model its own **wall loops**, **infill density** or **infill pattern** between two heights.

**Example:** a tall bracket with 4 walls and 40% infill only in the bottom 20 mm where the bolts go, and 15% above.

## Added parts: cut-outs, modifiers, support blockers

In the **This model only** card press **Add a part** to put a box, a cylinder or a ball on the model. It moves, turns and scales with the model, and its outline shows in the 3D view while the model is chosen. Give it its **Middle** and **Size** in millimetres, measured in the model's own coordinates, and pick what it does:

- **Cut-out** (red): nothing is printed where it is. The cut gets walls and skins of its own, like any hole.
- **Settings modifier** (yellow): inside it the model gets its own **infill density** or **infill pattern**. **Wall loops** change for each piece of a layer that lies mostly inside it. Where two modifiers overlap, the one added later counts.
- **Support blocker** (purple): no support where it is, as if it were painted with the support blocker.
- **Support enforcer** (green): support where it is, even with supports turned off.

**Example:** a modifier box round the holes of a bracket with 60% infill makes the bolts sit in strong material, while the rest stays at 15%.

Added parts work for filament prints. Joining models leaves them behind. A part from a model file is not possible yet: only the three shapes.

## Pause, filament change and G-code at a layer

![The layer actions in the preview](manual/images/fdm-preview.png)

In the preview, move the layer slider to the layer you want, then in **Layer actions**: **Pause here**, **Change filament here**, or type your own G-code and **Add G-code here**. They are saved in the project and put into the G-code when you slice again. The printer window can set the commands the printer uses (otherwise M601, PAUSE or M226 for a pause, and M600 for a filament change).

**Examples:** pause to insert nuts or magnets; change filament at layer 40 for a colour change; send `M117 Halfway there` as a message.

## No-go areas on the bed

In the printer window, **No-go areas → Add area** places a rectangle (x, y, width, depth from the front left corner) that nothing may sit on, such as a clip or a wiper. It is drawn in red on the bed, **Arrange** avoids it, and slicing warns when a model touches it.

## The preview

![The preview coloured by line type, with the layer slider and the estimate](manual/images/fdm-preview.png)

After slicing: the **Print** card shows **time, filament weight and length, cost and layers**; **Worth checking** lists warnings (thick layers for the nozzle, gaps bridged in the skin, tall mix patterns and more).

- Drag the **layer slider** on the right to step through layers; **Play** replays the print.
- **Colour by** picks how lines are coloured: line type, speed, flow, layer height, width, fan, temperature, layer time or filament. Tick lines on or off in the legend (for example hide *Travel*).
  ![Coloured by speed](manual/images/fdm-preview-speed.png)
  ![Coloured by filament, with a mixed filament](manual/images/fdm-preview-filament.png)
- The legend shows the time and share of each line type, which helps find what makes a print slow.

**Hint:** colour by *Speed* to see where the printer slows down, and by *Flow* to find lines that are too fast for the nozzle.

## Calibration tests

*Calibrate* menu: **Temperature tower**, **Flow test**, **Flow test, fine**, **Retraction test**, **Pressure advance tower**, **Pressure advance lines**, **Pressure advance pattern**, **Max flow tower**, **Speed ripple tower**, **Input shaper frequency tower**, **Input shaper damping tower**, **Cornering tower** and **First layer test**. Each adds a ready-made model with the right changes at the right heights or on the right pieces. Slice, print, and read off the best one; the note on the plate says which value is where.

- Entries ending in "…" first ask for the range to try: **From**, **To** and **Step**, and for the towers that need it the **Print speed** (fast enough to show the effect) and the input shaper frequency.
- **Flow** in two passes: the *Flow test* puts five slabs from 90 % to 110 % in a row; the *fine* test then tries steps of 1 % in rows of three. Pieces that must be told apart stand in a fixed order next to a small square that marks the first.
- **Pressure advance** three ways: the *tower* changes it with height; the *lines* print one straight line per value, front to back (choose the line that is even from end to end); the *pattern* prints nested chevrons, left to right (choose the sharpest corner without a bulge or a gap after it).
- **Speed ripple tower** (vertical fine artefacts, VFA): one speed per step; avoid the speeds where fine vertical ripples show.
- **Input shaper towers** print thin walls fast and change the input shaper's frequency (or its damping, at a set frequency) with every step. Choose the step with the least ringing after the corners. The printer must have its input shaper on (Klipper `SET_INPUT_SHAPER`, Marlin and RepRapFirmware `M593`).
- **Cornering tower**: how fast corners may be taken, one value per step (Klipper square corner velocity, Marlin jerk with the matching junction deviation, RepRapFirmware `M566`). Keep the highest step whose corners are still crisp and enter it as the printer's corner speed.

**Example:** print the *Temperature tower* for a new spool, find the cleanest section and set that temperature in the filament window.

## Saving and sending the print

![Send to a network printer](manual/images/fdm-send.png)

- **Save G-code** (Ctrl+E) writes the file for an SD card or USB stick.
- **Send to printer…** (also *File → Send to network printer…*) uploads over your network, over `http://` or `https://`. For filament: **OctoPrint, Moonraker (Klipper), Creality's Klipper printers (K1, K2, Ender-3 V3), PrusaLink, Duet or Flashforge** (Adventurer 5M, AD5X in LAN mode). For resin: **Elegoo's printers on Wi-Fi** and **PrusaLink** (SL1, SL1S); the file goes in the format chosen for saving. Choose the printer type, type its **Address** (`http://192.168.1.50`) and the **API key** if it needs one. Leave out the port and the usual one for the type is used (7125 for Creality, 8898 for Flashforge, 3030 for Elegoo). A Flashforge printer wants its serial number and check code from its screen, written as `SERIAL:CODE`. With *Binary G-code* on, the printer gets a `.bgcode` file.
- **Find printers** asks the local network which printers are there (printers that announce themselves, such as OctoPrint, Moonraker, PrusaLink and Elegoo's resin printers) and lists them to pick from. A printer that doesn't answer can still be reached by typing its address. An `https://` address needs a certificate this computer trusts.
- **Save project** (Ctrl+S) keeps plates, models, paint, mixes, settings and layer actions in one file you can reopen later.

---

# Resin (MSLA)

Switch to **Resin** at the top. The program has presets for Elegoo, Anycubic, UniFormation, Phrozen, Prusa and Concepts3D printers (screen size, build volume and file type) and can write SL1, a PNG layer stack (zip), CTB (versions 3 to 5, plain or encrypted), GOO, NanoDLP, LUMEN and several Anycubic types.

![Resin workspace: a model on the plate and the cards on both sides](manual/images/resin-prepare.png)

## Resin: preparing the plate

Everything in [Preparing the plate](#preparing-the-plate) (move, turn, resize, lay flat, cut, arrange, repair, split, plates, undo) works the same. The resin cards are **Printer and material**, **Print settings**, **Plates**, **On the plate**, **Placement**, **Model**, **Hollow**, **Drain holes**, **Orient** and **Supports**; the default order follows a typical workflow: size the model, check and repair it, hollow it, orient it, then add supports.

**Hint:** drag cards to the order you like; your layout is remembered.

## Printer, material and print settings

- **Printer**: choose your machine. **Edit** shows the screen resolution and size, build height and file type.
- **Material**: a resin with its **Exposure**, **Bottom exposure**, **Density**, **Cost per litre** and display colour, for example *Standard grey* or *ABS-like black*. Edit it to match your bottle.
  - **Tested resins**: for 44 Anycubic, Elegoo and UniFormation printers the list also holds Siraya Tech's own tested exposure times, about three dozen resins per printer (*Siraya Tech Fast (Navy Grey)*, *Siraya Tech Tenacious (Clear)* and so on). The list shows the ones tested on the chosen printer; tick **Show resins tested on other printers** at the top of the list to see the rest. When you change printer, the same resin tested on the new printer is chosen, if there is one.
  - The times were tested with 0.05 mm layers. With thicker layers give the resin more time, and check it with an exposure test. Some resins carry a remark (for example to set the printer's light to 80 %); it shows when you point at the list and under **Edit**.
  - These presets only fill in the exposure times and the cost. Lift, waits and bottom layers stay as your **Print settings** have them.
- **Print quality** presets: *0.025 mm Ultra detail*, *0.035 mm Miniature*, *0.05 mm Standard*, *0.10 mm Fast draft*. Save your own.
- **Print settings** tabs: **Layers**, **Lift**, **Supports**, **Hollow**. Layer height, edge smoothing and bottom layers on **Layers**; lift height and speed and *Light-off delay* on **Lift**; *Lift off the plate* (room under the model for supports) on **Supports**.
- **Rests and two-part moves** (advanced rows under *Movement between layers*): the plate can rest before each exposure (*Light-off delay*, with its own value for bottom layers), after each exposure (*Wait after exposure*) and at the top of the lift (*Wait after lift*). Newer printers peel in two parts: set *Fast lift height* and *Fast lift speed* to lift slowly off the film by the lift height, then quickly the rest of the way. *Slow return height* and *Slow return speed* make the last stretch down, close to the film, gentle. At 0, the plate lifts and returns in one go, as before. The time estimate counts every rest and move. CTB, GOO and the Anycubic files carry these values where the format has a place for them; SL1 leaves the moves to the printer.

**Examples:** 0.05 mm for most prints; 0.025 mm for tiny faces; 0.10 mm for quick test fits.

## Orienting the model

The **Orient** card (and the O key) tilts the model to spread the peel forces and keep surfaces facing down to a minimum. **Do this before adding supports:** turning a model clears its supports. The card also shows **How it sits now**: the print height, the area lying on the plate, the *flat roof (suction)* area and the area that *needs support*, with a warning when a big flat roof would trap resin or the model is tall and narrow enough to sway while peeling.

Other buttons there: **Lay a face flat** (then click a surface), **Arrange plate** and **Arrange selected**.

**Hint:** large flat surfaces facing the plate pull hard when peeling; a tilt of 15–45° reduces the suction.

## Resin: supports

![Automatic supports](manual/images/resin-supports.png)

- **Strength**: *Light* (fewer, thinner supports, small marks, for sturdy models), *Medium* (a balance for most models) or *Heavy* (many thick supports for big, heavy or delicate overhangs). Light supports surfaces shallower than 40° with tips 6 mm apart, Medium and Heavy surfaces shallower than 50°, 4 and 3.5 mm apart. A new strength changes the thickness of the supports on the model straight away, but not how many there are: when they were placed with other settings, the card says so, and **Place again** places them with the settings shown.
- **Your own strengths**: set the supports up as you like them, then press **…** beside *Strength* and pick **Save as a new strength…**. It gets a button of its own beside *Light*, *Medium* and *Heavy*. It keeps the support settings: placing, tips, pillars, feet and bracing, but not the raft and the lift. The same menu saves changes, renames, deletes and exports a strength as a file; **Import a strength…** adds one from such a file, and one that has the name of a strength you already have comes in under a new name.
- **Add automatically** lifts the model and places supports wherever it needs holding: thin, shallow tips that snap off cleanly, kept clear of the model along their whole length, with branches, cross-bracing and an optional raft. It replaces the automatic supports from before; supports placed by hand or with kept sizes stay, and no new tip is put right next to them. **Remove all** clears them. With several models selected, both buttons act on all of them.
  - Every part that would start in mid-air is held at its lowest point first.
  - The outer rims of down-facing areas, where a layer starts to peel, get supports all along, a little closer together than the rest. On rounded parts that is where the surface turns steep enough to hold itself.
  - The lowest point of a part that starts in mid-air gets a small ring of tips around it (**Ring at low points**, **Ring size**: 3, 4 or 6 tips with the Light, Medium and Heavy strengths), so its first layers don't tear off or wobble. A sharp point whose sides are too steep for a ring keeps its single tip.
  - A part tilted so it stands on an edge or a corner gets **teeth**: the supports along that low edge, up to *Teeth up to* percent of the part's height (10 % by default), are made half as thick again, so the part doesn't twist when the layers peel. A part standing on a flat or gently rounded underside gets none. Turn them off with **Teeth on low edges**.
  - Edges that point down like a knife's edge, such as the lower edge of a wing or blade, are held along their length, whether the faces beside them are steep enough to hold themselves or need supports of their own.
  - The rest of each down-facing surface is covered tip by tip: each tip holds the area within its reach (a little more than half the *Spacing*), more of it uphill, since every layer adds only a thin strip to a slope. A first pass places tips apart; up to three more passes fill the gaps between them until the share set in **Coverage** is held. Flat undersides get the full density; slopes that nearly hold themselves get fewer supports and fewer marks.
  - Large flat undersides stick to the film as it lifts and pull hard on their supports. **Large flat areas** adds that many percent more tips under a flat underside of 1000 mm² or more, less for smaller ones, and none under 100 mm².
  - Thin parts, less than 3 mm across, such as arms, horns and tails, get supports closer together, because they bend in the peel.
  - Under a part thinner than the tip, such as a finger, a sword or an antenna, the tip is made smaller, at most four fifths of the part's width (**Tip on thin parts**), and sinks in no more than a quarter of it, so the mark it leaves is no bigger than the detail. *Tip diameter* is the most a tip may be.
  - Each support leaves the model with a short cone, takes at most one 45° step (**Branches lean up to**) to a clear spot and then goes straight down. Nearby supports share a pillar: higher ones branch into a pillar below them (*Join pillars within*), and two neighbours close to the plate lean in and meet halfway, so fewer feet stand on the plate. A pillar gets a tenth thicker for every support it carries beyond its own, up to 1.3 times, where that still keeps clear of the model.
  - Tall, large or heavy models get thicker supports (**Thicker for large models**, on by default): feet grow with the model's weight (from about 20 cm³ of resin) or height (from 60 mm), up to 1.6 times (**Thicker at most**), and tips and pillars half as much. The sizes set stay the smallest, and supports whose sizes you kept don't change.
  - Pillars that cross-bracing ties to a neighbour, or a kickstand props, keep their thickness down to the plate: the braces stop the sway. A pillar taller than 20 mm that stands alone gets thicker towards its foot, up to half as thick again at 50 mm, so it doesn't sway in the peel.
  - The raft keeps clear of any part of the model that stands on the plate.
- **Keep supports off an area**: pick the *paint* tool in resin mode and paint with the *Support blocker* (Brush, Fill a whole face, or Erase). Painted areas show red, and *Add automatically* puts no tip on them or close enough to touch them, such as a face or a fine detail. A part whose lowest point is painted is held by the ring around it instead. Supports placed by hand go where you click.
- **Place by hand**: pick the *support point* tool in the toolbar, then click the model where a support should touch it. Shift-click a support to remove it. The tool's panel, top left of the 3D view, holds everything about supports: **Strength**, **Add automatically** and **Remove all** (the same as in the *Supports* card), and two switches.
  - Four more kinds join supports to each other or to the model. Pick one with its button in the tool's panel, or hold a key while you click with *Support* chosen. A line follows the pointer to the second end and is red where it can't go; **Escape** drops one that is half placed.
    - **Branch** (click the model, then a support; Alt): a support that joins another one instead of standing on the plate.
    - **Bridge** (click two spots on the model; Alt): a rod between two parts of the model, with a tip at both ends.
    - **Brace** (click two supports; Alt): a rod between two supports, so they sway less.
    - **Kickstand** (click a support; Ctrl): a strut from the support down to the plate, on the side you click.
  ![A branch, a bridge, braces and a kickstand placed by hand](manual/images/resin-hand-supports.png)
  - With Alt, what you click decides the kind. On desktops where Alt and a click move the window, use the buttons. Pillars are hidden when you look from below the plate: click the model from below, turn the view, then click the support.
  - A branch that would lean too far joins its pillar lower down. Right beside its pillar it becomes one short cone. A short bridge is one thin rod, a longer one is thicker in the middle.
  - Small squares mark bridges, braces and kickstands. Shift-click a square, or the rod itself, to remove it. Pillars are placed anew when settings or supports change: a brace or kickstand then holds on to the nearest support. If none is within about 3 mm, or the way is blocked, its squares turn red, it is left out of the print, and the *Supports* card counts it.
  - **Overhangs** (also under *View › Highlight overhangs*) colours the surfaces that need supports: orange just past the *Support needed from* angle, deepening to red where they face straight down.
  - **Islands** puts a thin, see-through mark around the start of every part that begins in mid-air: red for one that needs a support (1 mm² or more), orange for a small one (from 0.15 mm²). What counts is how large the part gets in its first millimetre, before it joins the rest of the model: the very first layer of a round or pointed part is always tiny. The mark goes away as soon as a support tip lands on the part's first layers, or a *Bridge* ends there whose other end is on the rest of the model or on a part that is held already. The search uses the print's layer height and the printer's own pixels (a little coarser for very large models and very fine screens), and runs while you work, so it keeps up as you add or remove supports.
  - The panel counts the islands that still need a support. **← Previous** and **Next →** step through them by height, the way they print, and turn the camera to a side where each one can be seen, with its height and how large it gets. **Add support** puts a support at the island's lowest point, with the usual ring around it (*Ring at low points*); **Support all** does that for every island in the list; **Ignore** leaves one out of the list until you close the tool. Nothing of this is saved.
  - Specks, smaller than 0.15 mm², are often just the tip of a support and stay out of the list unless **Show specks** is on. After slicing, the *Floating parts* list (see below) judges parts by the same size and remains the final check, supports included.
  - A spot that needs holding but has no clear path for a support, not even one standing on the model, is counted in the Supports card (*spots have no clear path for a support*) and painted as a bright red patch on the model, whether overhangs are highlighted or not. Place a support by hand within 1.5 mm of it and the patch goes, and the count drops. These are usually spots hanging just above another part of the model, closer than the *Tip length*. Turn the model a little, or shorten the *Tip length*, and place the supports again.
  - Looking from below the plate, the pillars are hidden, the raft turns almost clear and every tip shows as a small blue dot where it touches the model. The model stays solid, so you can see the underside of the model, what holds it, and place supports there.
  ![Placing supports by hand](manual/images/resin-support-points.png)
- **Keep these sizes** fixes the thickness of the supports placed so far, not their number or places. They stay when supports are added automatically. A new *Strength* or new sizes then apply only to supports added after that, so you can add light supports automatically, keep them, pick *Heavy* and place a few thick ones by hand where the model needs more. **Follow the settings** lets all of them take the print settings again.
- *Print settings → Supports*: **Support needed from** (angle), **Spacing**, **Coverage**, **Large flat areas**, **Ring at low points**, **Ring size**, **Teeth on low edges**, **Teeth up to**, **Tip diameter**, **Contact depth** (shallower snaps off more cleanly, deeper holds better), **Tip length**, **Pillar diameter**, **Thicker for large models**, **Base diameter**, **Join pillars within**, **Cross-bracing** (*Off*, *One neighbour*, or *Two directions*: every pillar taller than 10 mm is tied to two neighbours at an angle, and a pillar that can't be tied both ways gets a kickstand, a strut from half way up leaning down to the plate), **Allow on the model**, and the **Raft** (thickness, margin, edge slope, vent holes).
  ![The support settings](manual/images/resin-settings-supports.png)
- More of them show with **Advanced** on. They start at values that suit most prints:
  - *Placing*: **Smallest underside** leaves out undersides smaller than this many mm², for fewer marks; a part that starts in mid-air is always held. **Wider on slopes** is how much more room there is between tips on a slope that nearly holds itself.
  - *Tips*: **Tip shape** is a *Cone*, which ends flat and is the easiest to snap off, or a *Ball*, which leaves a mark of the same size however the support leans. **Tip leans up to** is the furthest a tip leans from upright.
  - *Pillars*: **Branches per pillar** is how many supports may join one pillar (0 gives each its own), **Branch thickness** how thick they are in percent of the pillar. **Lean on the model** lets a support that has to stand on the model lean to find a spot for its foot; 0 only looks straight down.
  - *Feet*: **Base cone height** and **Base disc height** shape the foot on the plate: a flat disc, then a cone up to the pillar. **Bases on the raft** gives pillars these feet on a raft too.
  - *Cross-bracing*: **Brace pattern** is *Zigzag*, *One way* or *Crossed*, the stiffest. **Brace thickness** (0 follows the pillars), **First brace at**, **Gap between braces** (0 puts one right after another), **Brace pillars within** (how far apart two tied pillars may stand) and **Brace pillars from** (shorter ones stand alone).
- **Raft type**: *Solid* is one slab (with vent holes if they are on). *Lines* are bars across with gaps the width of a vent hole, tied together by a solid rim and a solid disc under every foot: less resin, and resin flows through. *Wall with gaps* adds a low wall on the raft's rim (**Wall height** above the raft), broken every 10 mm so the resin drains; it keeps the raft from bending in the peel. *Lines with a wall* puts that wall on the lines. *Only a wall* has no floor: the pillars stand on the plate with their own feet, inside the wall. **Raft wall thickness**, **Wall gap width** and **Wall gap every** shape the wall. **Raft line width** and **Raft line height** shape the lines; lower lines save resin, while the rim and the discs under the feet stay as thick as the raft.
- **Lift automatically** lifts each model, when supports are added, to a height that suits it: 3 mm plus a tenth of its footprint's diagonal, up to 15 mm, and never lower than *Lift off the plate*. A large model gets more room underneath for its supports to branch, join and be braced.
- **Raft vent holes** (on by default) punch round holes on a staggered grid through the raft, clear of the pillar feet and the raft's edge. They save resin (about a quarter of the raft with the default 4 mm holes every 5.5 mm), let resin flow through and lower the pull while peeling. Holes much smaller than that tend to hold a drop of resin instead of letting it drain. Closer spacing saves more; turn them off for a solid raft.

**Examples:** tip 0.4 mm and contact depth 0.15 mm for minis; tip 0.8 mm for big heavy parts.

**Hints:** a check warns about any part that would start in mid-air (see below); the *Islands* switch of the support tool shows them before slicing, and adds supports where they are needed. Use **Lift off the plate** of at least 5 mm so resin can flow under the model.

## Hollowing and drain holes

![A hollowed model cut open](manual/images/resin-hollow.png)

The **Hollow** card makes the model a shell to save resin and reduce peel force: choose **Wall thickness** (thicker is stronger), **Detail** (smaller follows the shape more closely), and optionally an **Inner lattice** (thin bars for strength) with its spacing. **Fill with** picks bars in every direction (*Lattice*) or upright **Pillars** from the floor of the hollow to its ceiling; pillars leave more room for resin to drain and wash out. **Open face** leaves the hollow open at the bottom or the top, as the model stands when you press Hollow: a figure on a flat base drains through its open bottom and needs no drain holes. Only the outermost face is opened; walls on the way, such as the underside of an arm, stay closed. **Make solid** undoes it.

A closed hollow traps liquid resin, so add **drain holes**:

- **Add at lowest point**: resin drains out through the bottom.
- **Place by hand**: click the model where a hole should go.
  ![Drain holes](manual/images/resin-drain-holes.png)
- The **Drain holes** card sets the holes you add next; the same settings are in *Print settings → Hollow*:
  - **Hole size**: how wide the hole is. A hollow print needs holes for the resin to escape.
  - **Shape**: *Round*; *Oval*, as wide as the size and **Length** long up the slope of the surface (on a level face, front to back), which lets more resin out without being wider; or *Funnel*, round and wider where it opens (**Opening**), narrowing at 45 degrees to the hole size like a countersunk screw hole, so a plug sits in it more easily.
  - **Depth**: how far the hole reaches into the model. It only has to get through the wall. *Automatic* (0) goes half the model's smallest side deep, from 3 to 40 mm.
  - **Apply to these holes** gives the holes already on the selected model the settings shown.
- Each hole shows as a dark opening on the model, as deep as it is cut. While you place holes by hand, a red ring also marks each one, seen through the model. In the **Preview** you see it in the cut at the current layer too.

**Hint:** the *cut view* (see below) shows the inside so you can check the wall; if the model changes size, hollow it again to keep walls right.

## Floating parts and trapped resin

After slicing, **Worth checking** and the **Floating parts** list name every island that would start in mid-air, sorted into *critical*, *minor* and specks, with how large each one gets in its first millimetre (the same measure as in the support tool) and its height (step through them with *Previous / Next*, *Show this layer*). The 3D view turns to the one you pick, and each part starting on the current layer is ringed there in its colour. **Add a support under each**, under *This layer*, places a support by hand where each of them starts; slice again to check. A separate check finds **resin trapped inside** a hollow print and tells you about how many millilitres would be sealed in, and to add a drain hole.

**Hints:** critical islands need a support; specks can be ignored. Trapped resin means a closed void: add a drain hole or open it.

## Smoothing, bottom layers and elephant foot

*Print settings → Layers.*

- **Edge smoothing** (anti-aliasing) softens pixel steps. Pick **Sharp**, **Balanced** or **Smooth** and the app works out how much from the layer height and the printer's pixel size: pixels much smaller than a layer get less, pixels wider than a layer more. **Manual** takes *Edge smoothing samples*: 1 is off, 2 or 4 suit most prints, 8 is finest. **Off** gives hard edges.
- **Grey curve** changes the greys on the edges before they go to the screen, as pairs of percentages, grey drawn and grey sent: `0, 0; 30, 50; 100, 100` makes dim edges brighter so they still cure in a resin that needs more light. Empty leaves them as drawn.
- **Dither greys**: a screen that shows only a few shades of grey (the printer's **Grey levels**, for example 16) would round every edge grey to the nearest one. Dithering spreads the rounding over the neighbouring edge pixels, so the edge keeps its shade on average.
- **Z smoothing** draws each layer at several heights and blends them, so sloped surfaces and the top of the model get smooth steps. Each extra height costs about one more drawing of the layer; the graphics card blends the heights itself, so with *Draw layers on* the graphics card it stays close to normal speed. *Smoothing curve* and *Dimmest grey* tune how partly lit pixels cure.
- **Bottom layers** are cured longer so the print grips the plate; **Transition layers** step down to normal exposure.
- **Elephant foot fix** pulls the bottom layers in to keep their size true.
- **Draw layers on** chooses which part of the computer draws the layer pictures. The default times the graphics card and the processor and takes the faster.

**Hints:** use 4× smoothing as a default; for miniatures with smooth curves add Z smoothing 4. If the base looks too wide, raise the elephant foot fix by 0.05 mm steps.

## Exposure test piece

*Calibrate → Exposure test piece* adds a small plate with **thin pins** (0.3 to 1.5 mm wide), **thin walls** (0.2 to 1 mm), small holes and **overhanging fins** (up to about 8 mm). A note window explains how to use it. Print it at a few exposures, keep the exposure that shows the finest features cleanly, and set it in the material (*Exposure*).

## The resin preview and cut view

![The preview with the lit area chart and a cut through the model](manual/images/resin-preview.png)

After slicing: the **Print** card shows **time, resin volume and cost**; **This layer** shows height, lit area and exposure; **Lit area by height** is a chart of the area exposed on every layer (sudden jumps mean a big change in peel force). The **layer picture viewer** shows what each layer exposes, with a slider to scrub through layers.

The **cut view** slices the model open so you can look at supports, walls and the lattice inside:

![Cut view of a supported model](manual/images/resin-cut.png)

**Hint:** a lit area that suddenly doubles (a large flat surface) is where the print is most likely to fail; tilt the model or add supports there.

## Saving the print

**Save print** (Ctrl+E) writes SL1, a PNG layer stack (zip), CTB, GOO or the Anycubic type for your printer, including the newer zip-based files of the Photon Mono M7, M7 Pro, M7 Max, Mono 4 Ultra, P1 and P1 Max (`.pm7`, `.pwsz`, `.pm7m`, `.pm4u`, `.pp1`, `.pp1m`). It also writes **NanoDLP** plates (`.nanodlp`): the numbered layer pictures with their areas, for printers run by NanoDLP. **LUMEN** (`.lumen`) is the Open Resin Alliance's open format: the layers, every exposure and movement setting, the resin and the previews in one file, for printers whose firmware reads it. A NanoDLP plate carries no exposure or movement settings; NanoDLP prints it with the resin profile chosen on the printer. Which kind of **CTB** file comes out is set on the printer (**Edit** beside the printer, *CTB file*): version 3 for older machines, and version 4 or 5, plain or encrypted, for newer ones. Newer Elegoo printers (the Saturn 2, 3 and 4 Ultra models, the Mars 3, Mars 4 Ultra and Mars 5 Ultra) read the encrypted kind, and their presets choose it; the Jupiter and Jupiter SE get plain version 5. The same goes for **GOO** (*GOO file*): version 3 for most printers, version 5 for the Jupiter 2. A version 5 GOO file names Elegoo's own slicer in its header, because the printer refuses it otherwise. Printers whose vat tilts to peel each layer (the Saturn 4 Ultra and Mars 5 Ultra presets) have *Tilting vat* turned on: the file then lifts the plate by one layer at a time and leaves the peeling to the tilt. A note tells you when a format hasn't been tried on a real printer; check the file in a slicer such as UVtools and print a small test first.

---

# Plugins

A **plugin** adds something to HybridSlicer without a new version of it: for example a pause at a height, more or less plastic for one kind of line, a slower lift after big resin layers, a new model shape or a file format of your own. A plugin is usually one `.wasm` file and works on every system; some come as a `.hsplugin` package.

## Installing and removing plugins

**Install** a plugin with **Plugins › Install plugin…**, or drop its file on the window. A plugin that wants to do more than its own work (add menu items, run commands, keep values of its own) shows what it may do first, and is installed only when you agree. Plugins in `.wasm` files run in a sandbox: they can't read or change your files, use the network or see the rest of the program.

A `.hsplugin` package may instead hold a program for your computer or a Python script. Those are faster and can do more, but they run like any program you start: they can read and change your files and use the network. Installing one always shows a warning and the program it will run; install it only if you trust where it comes from. Python plugins run with the Python set under **File › Preferences › Plugins** (empty uses `python3`, or `py -3` on Windows).

**Plugins › Manage plugins…** lists what is installed, with what kind of plugin each one is, and removes plugins. It also lists any plugin files that didn't load, with the reason. **Plugins › Reload plugins** reads the plugins folder again after you copied files into it by hand.

![Plugins › Manage plugins… with seven plugins installed](manual/images/fdm-plugins-manage.png)

Start with `--no-plugins` to run without any of them, for example to see whether a plugin causes a problem.

## Using a plugin in a print

Plugins that change the print get a card in the **Plugins** tab of the print settings. The tab shows up once such a plugin is installed. Turn on **Use** for the plugins this print should run, and set their values.

![The Plugins tab with the cards of two plugins](manual/images/fdm-plugins-tab.png)

- The values are saved with the print settings, so a saved preset or project keeps them.
- A project that uses a plugin you don't have slices without it and says so under WORTH CHECKING.
- Changing a plugin's value, or installing a newer version of it, marks the last slice as out of date.
- The search box of the print settings finds plugin values too.

Plugins change the printer instructions only when you turn them on: with none turned on, the G-code and resin files are the same as without plugins. The preview and print time come from the slicer, so they don't show what a G-code plugin adds. Resin layer plugins do show in the print time.

**Example:** the *Flow for one kind of line* example plugin with **Lines** set to *sparse-infill*, **Flow** 1.1 and **From height** 20 mm prints the infill with 10 % more plastic from 20 mm up, and leaves every other line as it was.

## What else plugins can add

- **File formats.** For filament prints, type a file name with the plugin's ending in **Save G-code…**. For resin prints, pick the format in the list under SAVE IT. `--export` uses it too.
- **Models.** A plugin that makes models puts an entry in the **Add** menu. A plugin that changes a model puts one in the model's right-click menu and in the **Plugins** menu. One with values asks for them first, and **Undo** takes the change back.
- **Cards, menu items and buttons.** A card beside the model or under the sliced result, items in the **Add**, **Calibrate** or **Plugins** menu (each plugin's own items are under its name), and buttons below the plate's toolbar. What such a card or button does, it does through the commands you agreed to when installing it, and **Undo** takes back what it changed on the plate in one step.
- **Tools for the plate.** A button among the plate's tools, like Move or Paint. While it is on, a click (or for some, a drag) on the model goes to the plugin, which may draw lines, labels and shapes on the plate, paint faces of the model and keep what you drew with the model, so it is saved in the project. **Escape** leaves the tool.

A plugin's card beside the model starts at the bottom of the right panel. Like the app's own cards, click its title to fold it, and drag it by the title to another place or to the left panel. Where it sits is remembered, even while the plugin is turned off.

![The cube maker example's card in the right panel, below the folded cards](manual/images/fdm-plugin-card.png)

## Support fins

**Support fins** are thin walls under each overhang that grip the part with one-layer *tines* and snap off clean. They come from [Support Fins](https://github.com/gittrahan/support-fins) by gittrahan, whose engine (also behind printfins.com and its plugins for other slicers) HybridSlicer runs unchanged, as a plugin. Thanks to gittrahan for making it and letting HybridSlicer use it.

Each release has a package for each system, `support-fins-<system>.hsplugin` (for example `support-fins-linux-x64.hsplugin`). Install the one for your computer with **Plugins › Install plugin…**. It is a Python plugin and asks first, like every plugin that runs a program; it needs Python 3.8 or newer and nothing else, since the package brings its own JavaScript engine (V8).

- On the Support tab, pick **Support type › Support fins**. Its settings show below: **Placement mode** (*Auto* lays fins about 9 mm apart, *Full coverage* holds every overhang, *Only drawn walls* builds only the walls you draw), the **Overhang** angle, **Tines** and how firmly they grip, the gaps, the **Bed pad**, **Sway braces** for tall parts and **Cutouts** to save plastic. Rest the pointer on a setting for what it does.
- The fins show on the plate a moment after you change something, before slicing. Below the settings, Support Fins says what it built for each model: walls, tines, overhangs it couldn't reach this way up (and a tilt that would reach them, when it finds one), and pieces held only by supports. Faces the fins hold are painted blue on the model, slivers and small holes it leaves for bridging amber.
- The **fin tool** among the plate's tools draws a wall by hand: click on the model where the wall starts, then where it ends. Shift-click a drawn wall to take it away. Drawn walls move with the model and are saved in the project; the model's **DRAWN WALLS** card counts them and removes them all.
- The fins print as part of the model, joined to it by the tines. After printing, snap them off.

Not offered yet: *Bridge counterbores* (they cut steps into the model) and vertical tines for resin.

## Writing a plugin

To write a plugin, see `docs/plugins.md` in the source code: it describes the interface. `plugins/template` is a plugin to start from, and `plugins/examples` holds eight more, one for each kind (pause at height, flow for one kind of line, slower lifts after big resin layers, stair steps, subdivide, numbered G-code, a PNG layer stack and a cube maker card).

`hybridslicer --plugin-check plugin.wasm` checks a plugin file, and `hybridslicer --plugin-run plugin.wasm --plugin-params '{"height": 12}' model.stl --export out.gcode` slices with it once, without installing it.

An AI agent can write a plugin too: `plugins/AGENTS.md` tells it how, and over [MCP](#use-with-ai-agents-mcp) it can check the plugin and slice with it.

---

# The agent panel

**View → Agent** (Ctrl+Shift+A) opens a panel on the right where you can ask an AI agent to work on the plate you see: "Add a 20 mm cube next to the bear, set the walls to 3 and slice", "Switch to resin, put the model on supports and slice it at 0.05 mm", "Which of my print profiles prints this fastest?". The agent picks printers and materials, changes print settings by name, opens models, moves, turns and resizes them, places resin supports, slices and saves the print, and tells you what came out (print time, material, warnings).

![The agent panel on the right of the window](manual/images/agent-panel.png)

**What it needs.** The agent is your own **Claude Code**, **Codex** or **OpenCode**, installed and signed in on this computer with your own plan; HybridSlicer runs it and never sees your sign-in. Pick the program and its model at the top of the panel or in **File → Preferences… → Agent**. If the program is missing or not signed in, the panel says how to install it or sign in, with the command to type in a terminal.

**What it may do.** Claude Code and OpenCode get only HybridSlicer's tools: they can't run other programs or look around your computer. Codex also keeps its own tools for reading files, inside its read-only sandbox, so what it can read depends on how you set Codex up. The agent opens models and saves prints only in the **agent folders** (your Documents folder at first; set them in Preferences, one per line). With **Ask before opening or saving files** on, it waits for your **Allow** each time it wants to read a file or save a print. Changes to the plate and the settings happen at once. **Undo** (Ctrl+Z) takes back what it did to the models on the plate (adding, moving, deleting, supports), as it does for your own changes; a changed setting stays until you change it back. A changed print profile shows a `*`, as when you change it yourself, so you can keep it as your own preset or not. **Stop** ends a request at any time, and **New chat** starts over.

**Looking at the result.** With **Look at the plate after each change** on (Preferences → Agent), the agent checks a picture of the window before it answers, and fixes what doesn't match your request. It takes a little longer.

![Preferences → Agent](manual/images/preferences-agent.png)

The chat is kept in the settings folder between sessions. For an agent outside the window, the next section explains the MCP server.

# Use with AI agents (MCP)

HybridSlicer can run as an **MCP server** (Model Context Protocol), so an AI agent, such as Claude or another assistant that supports MCP, can slice models for you. It runs without a window and talks over standard input and output.

**Start it** with `hybridslicer --mcp`. In the settings of your agent program add it as a server. For example, for programs that read a `mcpServers` list (Claude Desktop, Cursor and others):

```json
{
  "mcpServers": {
    "hybridslicer": { "command": "hybridslicer", "args": ["--mcp"] }
  }
}
```

For Claude Code: `claude mcp add hybridslicer -- hybridslicer --mcp`. If the program isn't on your PATH, give the full path to it instead (for example `C:\Program Files\HybridSlicer\hybridslicer.exe`, or the AppImage file).

**What the agent can do**

| Tool | What it does |
| --- | --- |
| `list_catalog` | Lists the printers, filaments, resins and print profiles, including your own and imported ones. Give `printer` to list the resins tested on that resin printer. |
| `describe_settings` | Lists every setting of a group (print profile, printer, filament, resin profile, resin printer, resin material) with its default and the allowed values of choice settings. |
| `inspect_model` | Reads a model file: size, volume, triangles, and whether it is solid and watertight. |
| `slice_filament` | Slices models (or a calibration model) for a filament printer and writes the G-code. Returns print time, filament use, cost, warnings and a `slice_id`. |
| `slice_resin` | Slices models for a resin printer and writes SL1, PNG zip, CTB, GOO, NanoDLP, LUMEN or an Anycubic file. Can add supports, hollow the model and add drain holes. Returns time, resin use, floating parts and trapped resin. |
| `render_layer` | A picture of one layer of a slice: filament layers from above with the line types coloured, resin layers as the exposure picture. |
| `plugins_list`, `plugin_check` | Lists the installed [plugins](#plugins) with their values, and checks a plugin file without installing it. |

The manual you are reading is also offered to the agent as the resource `hybridslicer://manual`.

**Examples to ask for**

- "Slice `bracket.stl` for the Snapmaker U1 with 4 walls, 25% gyroid infill and tree supports, and tell me the print time."
- "Slice this miniature for my Anycubic Photon Mono 4 at 0.05 mm with supports, hollowed with a drain hole, save it as `.pwmx`, and show me layer 400."
- "Print a temperature tower for the PETG Clear Blue filament."
- "Which of these three models fits on my printer's bed?" (the agent uses `inspect_model` and the printer list.)

**Good to know**

- Settings are changed by name, for example `{"walls": 4, "infill_pattern": "Gyroid"}`. Settings whose name doesn't say enough are explained in `describe_settings` under `explained`, for example the [Z contouring](#z-contouring) ones (`zaa_enabled`, `zaa_min_z`, `zaa_wall_angle`, `zaa_keep_direction`). `slice_filament` reports `z_contouring` with how many lines were contoured. A wrong name or value comes back as a message that says what is allowed, so the agent can correct itself.
- Models without a position are arranged on the bed automatically; with `fit_to_bed` too-large models are shrunk. Models can be placed (`x`, `y`), turned (`rotate_z`), scaled and copied.
- The server reads and writes only the files the agent names. G-code and print files go to a temporary folder unless `output_path` is given.
- `slice_filament` and `slice_resin` take `plugins`: plugin files or installed plugins, with their values, used for that slice only. An agent can write a plugin, check it and slice a model with it to see what it does. A file format plugin writes the file when `output_path` ends in one of its endings.
- Nothing is sent to a printer by this server; the agent gets the file and you decide what to do with it.
- A Flatpak install can't see files outside its sandbox, so use the `.deb`, AppImage, `.msi` or `.dmg` for agents.
- As always, print a small test first.

# Tips for both

- Slice often and look at the preview; most problems are visible there.
- Save a **project** (Ctrl+S) before long edits; **undo** has you covered for most changes.
- Change one setting at a time. Calibration models open a *note* window that says how to read them.
- Test a new printer or feature with a small print.

# Keyboard shortcuts

| Key | Action |
| --- | --- |
| Ctrl+O | Add models |
| Ctrl+S, Ctrl+Shift+S | Save project, save project as |
| Ctrl+R | Slice |
| Ctrl+E | Save the print (G-code or resin file) |
| Ctrl+Z, Ctrl+Shift+Z or Ctrl+Y | Undo, redo |
| Ctrl+D, Ctrl+A, Delete | Duplicate, select all, delete |
| M, R, S | Move, turn, resize tool |
| F, C | Lay a face flat, cut |
| A, Shift+A, O | Arrange the plate, arrange the selection, auto-orient |
| Tab | Prepare / preview |
| Home | Reset the view |
| F11 | Full screen, and back |
| Ctrl+, | Preferences |
| Ctrl+Shift+A | Show or hide the agent panel |

You can change the keys in **Help → Keyboard shortcuts**. Each command has a row with its keys. Click a key and press the new one to change it, or click **+** to give the command one more key. The curved arrow puts the command's usual keys back, and **×** leaves it without a key. **Escape** stops waiting for a key, and **Reset all** puts every key back. A key you give to one command is taken away from the command that had it, and the list says which one.

**F10** or **Alt** goes to the menu bar; **Alt** and a letter opens that menu. Right-click a model or the plate for a menu of what you can do with it, and right-click a card's title to fold or move the card.

**Finding a command.** The **Help** menu starts with a search field. Type a few letters, and up to 15 commands from any menu show below it, each with the menu it is in. Click one, or pick it with the arrow keys and Enter, to run it.

**Updates.** **Help → Check for updates…** looks for a newer release. When there is one, a window shows what is new and offers **Update and Restart**: the program downloads the new version, checks it against the checksum GitHub publishes, installs it the way it was installed (the `.dmg`, the AppImage, or the `.deb`, which asks for your password) and starts again. Where it can't install itself (the Windows installer, the Flatpak file, a copy built from source) it offers **Download** instead. **Later** puts the window away. The program also looks once at start, quietly, and only says something when there is a new version; **Help → Check for updates at start** turns that off.

**About.** **Help → About HybridSlicer** shows the version, links to the [website](https://hybridslicer.de) and the source code, and the graphics card, processor threads and settings folder, which help in a bug report. **Contributors** lists everyone who has worked on HybridSlicer, by GitHub username (or by the name they chose, if they added one), as a bag of names or as a table you can sort. **Models** lists the AI models that helped write the code.

# Command line

Run `hybridslicer --help` for every option. Useful ones:

- `hybridslicer model.stl --printer "Snapmaker U1" --export out.gcode` slices and saves without opening the window.
- `--resin` starts in resin mode; `--slice` slices at start; `--supports`, `--hollow` and `--cut-view` set up a resin model.
- `--bench-fdm model.stl` and `--bench-resin model.stl` time the slicers.
- `--mcp` runs the program as an MCP server for AI agents, with no window (see [Use with AI agents](#use-with-ai-agents-mcp)).
- `--no-plugins` starts without any plugins; `--plugins <folder>` also loads the plugins in a folder for this run; `--plugin-check <file.wasm>` checks a plugin and prints a report; `--plugin-run <file.wasm> --plugin-params '{"height": 12}'` uses a plugin for one run without installing it (see [Plugins](#plugins)).
- `HYBRIDSLICER_TITLEBAR=system` (or `=app`) chooses who draws the title bar for one run, whatever the setting says.
- `--screenshot file.png` saves a picture of the window; with `--tool`, `--tab`, `--window` (also `preferences`, `preferences:agent` and `agent`), `--fold`, `--scheme`, `--demo-paint` and `--demo-mixes` it can open the tool, tab or window you want and fold cards, which is how the pictures in this manual were made.
