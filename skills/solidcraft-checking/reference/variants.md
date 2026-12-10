# Variants and previews (SolidCraft 0.57)

How to try a change without committing to it, show alternatives side by side, see what a change adds
and removes, keep rules the person states once, read a failure, and save a variant. Facts checked
with `solidcraft-cli` on 0.57.0.

## 1. Try without committing

- **`inspect.parameter_variants {variants: [{name, set: {"W": "120 mm", "H": "15 mm"}}]}`** evaluates
  each set from the open design and changes nothing: it returns, per variant, the metrics (volume,
  mass, bodies) and the diagnostics (features that fail, sketches or joints that flip or are lost).
  The cheap first pass: three candidate sizes in one call.
- **Configuration rows** hold parameters, suppressions (of features, timeline folders and joints),
  materials and appearances:
  - `config.configure {params: ["W", "H"]}` (also `features`, `folders`, `joints`, `materials`,
    `appearances`) makes the table's columns; a "Default" row takes the design's current values.
  - `config.row {name: "B", values: {"param:W": "120 mm", "suppress:Rib": false}}` adds a row;
    `config.update_from_design {row: "B"}` takes what the design has now into a row.
  - `config.activate {row: "B"}` switches to a row: the design takes its values and rebuilds.
    `config.preview {row}` tries the row on a copy and returns the parameter values it would set,
    refusing (with nothing changed) a row whose features would fail: the design itself does not
    change, so a measure or a picture after it shows the design as it was. `config.table` reads
    everything.
  - A row does not hold *different features*. Two structural solutions ("two ways to mount the
    motor") go each in its own timeline folder, suppressed per row (a `folder` column).
- **`edit.checkpoint`** remembers the design; **`edit.restore_checkpoint {checkpoint: <id>}`** goes
  back (the last 16 are kept). The trial-and-return of last resort.

## 2. Side by side, same camera, same scale

**`variant_views {rows: ["Default", "B"], view: "iso"}`** (an MCP tool) switches to each row, captures
it from the same camera at the same scale, and returns **one picture** (left to right, in the order
given) with each row's total volume and body count; the design returns to the row it was on. `view`
takes a standard view or a saved one (`view.save {name, camera}` first, for a camera of your own),
`camera` takes a camera instead. Without `rows`, every row of the table.

Then the person chooses: **"keep B" = `config.activate {row: "B"}`**. The design *is* B, fully
parametric and editable, A stays as a row to go back to, and nothing is written until the person saves.

## 3. See a change before applying it: green added, red removed

`inspect.compare {a, b, color}` lays two bodies over each other and finds where only one has
material: exact volumes (cuts a − b and b − a), each region's centre, box and faces, the largest and
mean deviation each way. With `color: true` (or `color: {only_in_a: "#d93025", only_in_b: "#188038"}`)
the faces turn **red where only the old body has material and green where only the new one has**.
That colouring is one undo step; without `color` nothing changes.

To have both bodies at once (the design has only the new one after a change):

1. Keep the old one: `file.export {path: "<scratch>/before.step", format: "step", bodies: ["Part"]}`
   (the folder must exist), make the change, then `file.insert_step {path: "<scratch>/before.step"}`:
   the reply's `created_bodies` names the copy ("Part (2)") where it was.
2. `inspect.compare {a: "Part (2)", b: "Part", color: {…}}`, then `screenshot {view: "iso"}` to look.
   `inspect.section {plane: …}` and `inspect.section.show {section}` cut both when the change is
   internal.
3. Apply: delete the inserted component (`component.delete`) and undo the colouring; or revise and
   compare again. Checked: a plate 10 → 15 mm thick gives `only_in_b` 30 000 mm³, 0 removed, 2 faces
   coloured.

`batch {commands, dry_run: true}` gives what a batch would do (volumes, bodies, boxes) without applying
it; `check_parameters` checks parameter values and puts the design back.

## 4. Rules the person states once

"Never wider than 120 mm", "these four holes stay where they are", "keep the fit with that part":

- **a rule the design can obey** is an expression: `if(gt(W, 120 mm), 120 mm, W)`;
- **a rule to check after each change**: `named_selection.save {name: "Bolt holes", items: [...]}` keeps
  the things it names (a face, an edge, a hole: a point on it), `named_selection.apply` selects them
  again, `inspect.measure` and `inspect.clearance` give the value to compare with the rule;
- write the limit in the parameter's comment ("at most 120 mm") so the person reads it in the
  Parameters table.
- **kept once in a rules file and checked after every change**: `named_selection.save {name: "Bolt holes",
  items: […]}`, then `rules_add {rule: {id: "bolt", what: "The bolt holes stay where they are", check:
  {type: "positions", selection: "Bolt holes"}}}` (the positions are taken from the design as it is now), and
  `rules_add` for the others: `{type: "extent", axis: "x", max: 120}`, `{type: "clearance", a: "Bearing
  seat", b: "Shaft", min: 0, max: 0.1}`, `{type: "count", selection: "Bolt holes", expect: 4}`,
  `{type: "extent", max: [120, 80, 30]}` holds each axis of the whole design, `{type: "parameter", name: "W",
  max: 120}`, `{type: "expression", expression: "le(W, D)"}`. A rule written flat (`{id: "width", what: "…",
  check: "extent", max: 120}`) is read as the rule it means. The file is
  `<design>.rules.json`, beside the design; `rules_check {select: true}` after each change names every rule
  that fails, what it found and where, and selects what moved.

## 5. When an operation fails

The error says where and why ("the fillet is larger than the faces beside its edges allow; the
largest radius that fits is 1.99 mm", "where 3 edges meet", "no edge at …; the nearest edge is 5.8 mm
away"). Select what it names (`select.set {items}`), `screenshot`, and retry locally: the largest
radius that fits, or that edge alone, instead of rebuilding the part.

## 6. Save a variant

`file.copy {path, destination}` copies a saved design and replaces nothing; `file.save_as {path}`
writes a new file (it replaces the design's own file only with `overwrite: true`). A name nobody uses
yet, `<design>-<variant>-<n>.sc`, in the design's folder or one the person named.
