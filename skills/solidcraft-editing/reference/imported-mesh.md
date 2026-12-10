# An imported mesh to rebuild as a parametric model

A downloaded or scanned part comes in as a **mesh body** (`file.insert_mesh`: STL, OBJ, 3MF, glTF):
triangles, no features. To rebuild it parametrically (to change one dimension, seat the real
MagSafe puck, print it again), measure it first, then let the kernel find the faces, and verify the
rebuild against the mesh. Facts checked with `solidcraft-cli` on 0.57.0.

## 1. What the mesh is, in numbers

- **`mesh_probe {body?, stations?, sections?}`** (MCP tool, read-only): closed or not (open edges),
  volume, box, the planes the faces lie in with their share of the area and tilt from horizontal
  (a 40° slope shows as `tilt_from_horizontal_deg: 40`), the sharp edges and where, how far the body
  reaches along each axis station by station, and — where `sections: [{axis, at}]` asks — a
  cross-section's box, its loops (a hole is a loop) and, along 24 rays from its centre, the lengths
  where there is material (`[[5, 20]]`: a Ø10 hole at the centre, then material out to 20). One call
  replaces dozens of rays through the viewport (which need the design's tab on screen).
- **`inspect.measure {bodies: [name]}`** gives a mesh body's box, area and volume too.
- **`model.mesh {body, tolerance}`** is the raw triangle list (positions, triangles): for a program,
  not to read.
- A screenshot of the active tab shows the arrangement; it does not give dimensions.

The body is named after the file (`plate.stl` → `plate`) and lives in a component of that name;
`model.mesh` reports it in that component's frame (component-local mm).

## 2. Let the kernel find the faces

- **`mesh.convert {body, tolerance?, method?, repair?}`** rebuilds a closed mesh as an **editable
  solid** with a feature in the timeline: a run of facets within the tolerance (default 0.05 mm) of
  an arc becomes a cylinder, a plane stays a plane; `repair` closes small gaps without moving
  anything. For a printed part made of flat and round faces this alone is often the parametric model;
  check with `inspect_design` (one feature, the faces as cylinders and planes) and `measure`.
- **`mesh.section_stack {body, plane, from?, to?, spacing, max_sections?, extrude?}`** cuts the mesh
  with parallel planes and puts a sketch on each, with the lines, arcs and circles fitted to the
  section; with `extrude: true` each section becomes a slab (a quick stand-in for printing).
- **`sketch.fit_curves_to_section {body}`** fits lines and arcs to the section of the mesh with the
  **active sketch's plane**: the way to take a profile at exactly the plane you want, then extrude,
  revolve or loft it.
- **`mesh.reduce`** makes a lighter copy when a mesh is only in the way.

## 3. The order that works

1. `mesh_probe` with sections at the changes of shape (where the reach table jumps): the box, the
   slopes, the holes.
2. Try `mesh.convert` (tolerance 0.05): if the result has a few features and the same volume, you are
   nearly done — add the parameters (`set_parameter`, or edit the features' dimensions).
3. Otherwise take profiles: a sketch on the plane of symmetry, `sketch.fit_curves_to_section`, then
   `solid.revolve` (round parts), `solid.extrude` (prismatic parts) or `solid.loft` across two or
   three fitted sections (a changing section). For a long part with a constant section, one section
   and the length is the model.
4. Verify: the rebuild's volume against the mesh's (`inspect.measure`, a few percent at the
   tolerance), its silhouettes against the mesh's from the same views (`screenshot {view}` of each,
   `inspect.compare_picture`), and for the part that must fit something real (a puck, a phone): the
   real object's published drawing (`pdf_to_images` to read it) rather than the mesh's own pocket.

## Traps

- `mesh.convert` needs a **closed** mesh: `mesh_probe`'s `closed` and `open_edges` say so first;
  `repair: true` fixes small gaps.
- A tolerance too large merges facets that were meant flat into arcs; start at 0.05 mm and compare
  the volume.
- `mesh_probe` reads a mesh: on a solid it answers that `model.mesh` has no triangles — measure a
  solid with `inspect.measure`.
- More than 16,384 triangles (a detailed scan, an exported IKEA model): `model.mesh` does not
  transfer it, and `mesh.convert` has the same limit. `mesh_probe` then gives the engine's own
  measures and the `mesh.reduce` to run (`triangle_count: 16000` makes a lighter copy, a feature of
  the timeline); probe and convert the copy, and `body.remove` it afterwards.
- The imported mesh is the reference: keep it (hidden or in its own component) until the rebuild is
  verified, then `body.remove` it.
