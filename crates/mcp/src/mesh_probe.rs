//! `mesh_probe`: what a mesh body is, in numbers a person can rebuild from. An imported mesh (a
//! downloaded part, a scan) has no features to read; rays one by one say little. This measures the
//! triangles: closed or not, volume, box, centre, the directions its faces lie in (a slope shows as
//! a normal 40° from vertical), how wide it is along each axis station by station, and the outlines
//! of sections where they are asked for. Read-only; any body of the design, or of another open tab.

use std::collections::HashMap;

use serde_json::{Value, json};

use crate::backend::Backend;
use crate::options::Options;
use crate::tools::{exec, text_result};
use cad_geom::det::DetMath;

/// The most stations along an axis and sections in one call.
const MAX_STATIONS: usize = 24;
const MAX_SECTIONS: usize = 12;

type V3 = [f64; 3];
const AXES: [&str; 3] = ["x", "y", "z"];
type V2 = [f64; 2];
/// The directions a section's rays take.
const RAYS: usize = 24;

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// A mesh beyond what `model.mesh` transfers (16,384 triangles): what the engine measures anyway,
/// and the way to a probe of a lighter copy.
fn beyond_transfer(b: &mut dyn Backend, body: &str, why: String, opts: Options) -> Value {
    let measured = exec(b, "inspect.measure", json!({"bodies": [body], "summary": true})).unwrap_or(Value::Null);
    let out = json!({
        "body": body, "partial": true, "why": why, "measured": measured,
        "how_to_go_on": format!(
            "`mesh.reduce {{\"body\": \"{body}\", \"triangle_count\": 16000}}` makes a lighter copy (a feature of the timeline; `body.remove` deletes it afterwards): `mesh_probe` on the copy gives the planes, the reach and the sections. `mesh.convert` has the same limit, so the copy is the one to convert as well."
        ),
    });
    text_result(&out, false, opts)
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn vec(p: &Value) -> Option<V3> {
    let a = p.as_array()?;
    Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
}

fn points_of(v: &Value) -> Option<Vec<V3>> {
    v.as_array().map(|a| a.iter().filter_map(vec).collect())
}

/// `mesh_probe {body?, stations?, sections?}`.
pub(crate) fn mesh_probe(b: &mut dyn Backend, args: &serde_json::Map<String, Value>, opts: Options) -> Value {
    let body = match body_arg(b, args) {
        Ok(body) => body,
        Err(e) => return text_result(&Value::String(e), true, opts),
    };
    let mesh = match exec(b, "model.mesh", json!({"body": body, "tolerance": 0.2})) {
        Ok(mesh) => mesh,
        Err(e) if e.contains("transfer budget") => return beyond_transfer(b, &body, e, opts),
        Err(e) => {
            return text_result(&Value::String(format!("mesh_probe: {e} (it reads a mesh body: one imported or scanned, not a solid)")), true, opts);
        }
    };
    let (Some(positions), Some(triangles)) = (
        points_of(mesh.get("positions").unwrap_or(&Value::Null)),
        mesh.get("triangles").and_then(Value::as_array).map(|a| {
            a.iter()
                .filter_map(|t| t.as_array())
                .filter_map(|t| Some([t.first()?.as_u64()? as usize, t.get(1)?.as_u64()? as usize, t.get(2)?.as_u64()? as usize]))
                .collect::<Vec<_>>()
        }),
    ) else {
        return text_result(&Value::String("mesh_probe: model.mesh gave no triangles".into()), true, opts);
    };
    if positions.is_empty() || triangles.is_empty() {
        return text_result(&Value::String(format!("mesh_probe: `{body}` has no triangles")), true, opts);
    };
    // Box, area, volume, closedness.
    let mut lo = [f64::MAX; 3];
    let mut hi = [f64::MIN; 3];
    for p in &positions {
        for i in 0..3 {
            lo[i] = lo[i].min(p[i]);
            hi[i] = hi[i].max(p[i]);
        }
    }
    let mut edges: HashMap<(usize, usize), u32> = HashMap::new();
    let mut area = 0.0;
    let mut volume = 0.0;
    let mut normals: HashMap<(i64, i64, i64), (V3, f64)> = HashMap::new();
    let mut sharp = 0;
    let mut sharp_box: Option<(V3, V3)> = None;
    for t in &triangles {
        let (a, b_, c) = (positions[t[0]], positions[t[1]], positions[t[2]]);
        let n = cross(sub(b_, a), sub(c, a));
        let triangle_area = (dot(n, n).sqrt()) / 2.0;
        area += triangle_area;
        volume += dot(a, cross(b_, c)) / 6.0;
        for &(i, j) in &[(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            *edges.entry((i.min(j), i.max(j))).or_insert(0) += 1;
        }
        if triangle_area > 1e-9 {
            let len = dot(n, n).sqrt();
            let unit = [n[0] / len, n[1] / len, n[2] / len];
            // Directions within about 6° of each other are one.
            let key = ((unit[0] * 10.0).round() as i64, (unit[1] * 10.0).round() as i64, (unit[2] * 10.0).round() as i64);
            let entry = normals.entry(key).or_insert(([0.0; 3], 0.0));
            entry.0[0] += unit[0] * triangle_area;
            entry.0[1] += unit[1] * triangle_area;
            entry.0[2] += unit[2] * triangle_area;
            entry.1 += triangle_area;
        }
    }
    let open_edges = edges.values().filter(|&&c| c != 2).count();
    let closed = open_edges == 0;
    // The sharp edges: an edge whose two faces meet at more than 30°.
    let mut of_edge: HashMap<(usize, usize), Vec<V3>> = HashMap::new();
    for t in &triangles {
        let (a, b_, c) = (positions[t[0]], positions[t[1]], positions[t[2]]);
        let n = cross(sub(b_, a), sub(c, a));
        let len = dot(n, n).sqrt();
        if len <= 1e-9 {
            continue;
        }
        let unit = [n[0] / len, n[1] / len, n[2] / len];
        for &(i, j) in &[(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            of_edge.entry((i.min(j), i.max(j))).or_default().push(unit);
        }
    }
    for ((i, j), ns) in &of_edge {
        if ns.len() == 2 && dot(ns[0], ns[1]) < 30f64.to_radians().det_cos() {
            sharp += 1;
            for &p in &[positions[*i], positions[*j]] {
                sharp_box = Some(match sharp_box {
                    Some((l, h)) => ([l[0].min(p[0]), l[1].min(p[1]), l[2].min(p[2])], [h[0].max(p[0]), h[1].max(p[1]), h[2].max(p[2])]),
                    None => (p, p),
                });
            }
        }
    }
    let mut directions: Vec<(V3, f64)> = normals.into_values().collect();
    directions.sort_by(|x, y| y.1.total_cmp(&x.1));
    let main_directions: Vec<Value> = directions
        .iter()
        .take(8)
        .map(|(n, a)| {
            let len = dot(*n, *n).sqrt();
            let u = [n[0] / len, n[1] / len, n[2] / len];
            // The angle a person reads: the face's slope from horizontal (a flat top 0, a wall 90).
            let slope = u[2].abs().det_acos().to_degrees();
            json!({"normal": u.iter().map(|x| json!(round2(*x))).collect::<Vec<_>>(), "area_percent": round2(100.0 * a / area), "tilt_from_horizontal_deg": round2(slope)})
        })
        .collect();
    // Stations along each axis: how far the body reaches in the other two.
    let stations = args.get("stations").and_then(Value::as_u64).unwrap_or(8).clamp(2, MAX_STATIONS as u64) as usize;
    let size = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let mut along: Vec<Value> = Vec::new();
    for axis in 0..3 {
        let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
        let mut rows: Vec<Value> = Vec::new();
        for k in 0..stations {
            let from = lo[axis] + size[axis] * k as f64 / stations as f64;
            let to = lo[axis] + size[axis] * (k + 1) as f64 / stations as f64;
            let (mut ul, mut uh, mut vl, mut vh) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
            let mut n = 0;
            for t in &triangles {
                // The triangle's part inside the slab gives the reach: a wall that crosses the slab
                // without a corner in it still counts.
                let mut poly: Vec<V3> = [positions[t[0]], positions[t[1]], positions[t[2]]].to_vec();
                for (bound, keep_above) in [(from, true), (to, false)] {
                    let mut kept: Vec<V3> = Vec::with_capacity(4);
                    for i in 0..poly.len() {
                        let (a, c) = (poly[i], poly[(i + 1) % poly.len()]);
                        let a_in = if keep_above { a[axis] >= bound } else { a[axis] <= bound };
                        let c_in = if keep_above { c[axis] >= bound } else { c[axis] <= bound };
                        if a_in {
                            kept.push(a);
                        }
                        if a_in != c_in {
                            let k = (bound - a[axis]) / (c[axis] - a[axis]);
                            kept.push([a[0] + k * (c[0] - a[0]), a[1] + k * (c[1] - a[1]), a[2] + k * (c[2] - a[2])]);
                        }
                    }
                    poly = kept;
                    if poly.is_empty() {
                        break;
                    }
                }
                if !poly.is_empty() {
                    n += 1;
                    for p in &poly {
                        ul = ul.min(p[u]);
                        uh = uh.max(p[u]);
                        vl = vl.min(p[v]);
                        vh = vh.max(p[v]);
                    }
                }
            }
            let mut row = serde_json::Map::new();
            row.insert("from".into(), json!(round2(from)));
            row.insert("to".into(), json!(round2(to)));
            if n == 0 {
                row.insert("empty".into(), json!(true));
            } else {
                row.insert(AXES[u].into(), json!([round2(ul), round2(uh)]));
                row.insert(AXES[v].into(), json!([round2(vl), round2(vh)]));
            }
            rows.push(Value::Object(row));
        }
        along.push(json!({"axis": AXES[axis], "size": round2(size[axis]), "stations": rows}));
    }
    // Sections where asked: the outline of the cross-section, as a box, loops and a radial profile.
    let mut sections: Vec<Value> = Vec::new();
    if let Some(asked) = args.get("sections").and_then(Value::as_array) {
        for section in asked.iter().take(MAX_SECTIONS) {
            let axis = match section.get("axis").and_then(Value::as_str).and_then(|a| AXES.iter().position(|&x| x == a)) {
                Some(axis) => axis,
                None => {
                    sections.push(json!({"error": "a section needs axis x, y or z and at (mm)"}));
                    continue;
                }
            };
            let Some(at) = section.get("at").and_then(Value::as_f64) else {
                sections.push(json!({"error": "a section needs axis x, y or z and at (mm)"}));
                continue;
            };
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            // The cut: the piece of each triangle that meets the plane, as a segment in the plane.
            let mut segments: Vec<(V2, V2)> = Vec::new();
            for t in &triangles {
                let tri = [positions[t[0]], positions[t[1]], positions[t[2]]];
                let mut crossings: Vec<V2> = Vec::new();
                for i in 0..3 {
                    let (a, c) = (tri[i], tri[(i + 1) % 3]);
                    // One-sided rule: a corner exactly on the plane counts once, and an edge lying
                    // in the plane (a 0/0 below) never enters.
                    if (a[axis] < at) != (c[axis] < at) {
                        let k = (at - a[axis]) / (c[axis] - a[axis]);
                        crossings.push([a[u] + k * (c[u] - a[u]), a[v] + k * (c[v] - a[v])]);
                    }
                }
                if crossings.len() == 2 && crossings[0] != crossings[1] {
                    segments.push((crossings[0], crossings[1]));
                }
            }
            if segments.is_empty() {
                sections.push(json!({"axis": AXES[axis], "at": at, "empty": true}));
                continue;
            };
            let (mut ul, mut uh, mut vl, mut vh) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
            for p in segments.iter().flat_map(|s| [s.0, s.1]) {
                ul = ul.min(p[0]);
                uh = uh.max(p[0]);
                vl = vl.min(p[1]);
                vh = vh.max(p[1]);
            }
            // Loops: the segments joined corner to corner (corners a hair apart are one; the cut
            // of a tessellated wall gives many pieces of one straight side).
            let hair = ((ul - uh).abs().max((vl - vh).abs()) * 1e-5).clamp(1e-4, 1e-2);
            let cell = |p: V2| (p[0].div_euclid(hair) as i64, p[1].div_euclid(hair) as i64);
            let mut corners: Vec<V2> = Vec::new();
            let mut corner_of: Vec<[usize; 2]> = Vec::with_capacity(segments.len());
            let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
            for (p, q) in &segments {
                let mut ids = [0; 2];
                for (i, p) in [p, q].into_iter().enumerate() {
                    let (cx, cy) = cell(*p);
                    let mut found = None;
                    'cells: for dx in -1..=1 {
                        for dy in -1..=1 {
                            let near = grid
                                .get(&(cx + dx, cy + dy))
                                .into_iter()
                                .flatten()
                                .rev()
                                .find(|&&id| (corners[id][0] - p[0]).abs() <= hair && (corners[id][1] - p[1]).abs() <= hair);
                            if let Some(&id) = near {
                                found = Some(id);
                                break 'cells;
                            }
                        }
                    }
                    let id = found.unwrap_or_else(|| {
                        corners.push(*p);
                        grid.entry((cx, cy)).or_default().push(corners.len() - 1);
                        corners.len() - 1
                    });
                    ids[i] = id;
                }
                corner_of.push(ids);
            }
            let mut parent: Vec<usize> = (0..segments.len()).collect();
            let find = |parent: &mut Vec<usize>, mut i: usize| -> usize {
                while parent[i] != i {
                    parent[i] = parent[parent[i]];
                    i = parent[i];
                }
                i
            };
            let mut by_corner: HashMap<usize, usize> = HashMap::new();
            for (i, ids) in corner_of.iter().enumerate() {
                for &c in ids {
                    match by_corner.get(&c) {
                        Some(&j) => {
                            let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                            if a != b {
                                parent[a] = b;
                            }
                        }
                        None => {
                            by_corner.insert(c, i);
                        }
                    }
                }
            }
            let loops = (0..segments.len()).filter(|&i| find(&mut parent, i) == i).count();
            // Rays from the section's centre, one per 15°: where along each the material lies (a
            // hole at the centre shows as a span that starts away from 0).
            let (cu, cv) = ((ul + uh) / 2.0, (vl + vh) / 2.0);
            let mut rays: Vec<Value> = Vec::with_capacity(RAYS);
            for k in 0..RAYS {
                let angle = -std::f64::consts::PI + 2.0 * std::f64::consts::PI * k as f64 / RAYS as f64;
                let d = (angle.det_cos(), angle.det_sin());
                let mut hits: Vec<f64> = Vec::new();
                for (p, q) in &segments {
                    let (rx, ry) = (q[0] - p[0], q[1] - p[1]);
                    let (ex, ey) = (p[0] - cu, p[1] - cv);
                    let den = d.0 * ry - d.1 * rx;
                    if den.abs() < 1e-12 {
                        continue;
                    }
                    let along = (ex * ry - ey * rx) / den;
                    // Half-open along the segment: a corner where two pieces meet is met once.
                    let across = (ex * d.1 - ey * d.0) / den;
                    if along >= 0.0 && (0.0..1.0).contains(&across) {
                        hits.push(along);
                    }
                }
                hits.sort_by(f64::total_cmp);
                hits.dedup_by(|a, b| (*a - *b).abs() < hair);
                // From outside, material between the first and second hit, the third and fourth, …
                let spans: Vec<Value> = hits.chunks(2).filter(|c| c.len() == 2).map(|c| json!([round2(c[0]), round2(c[1])])).collect();
                rays.push(Value::Array(spans));
            }
            let mut section = serde_json::Map::new();
            section.insert("axis".into(), json!(AXES[axis]));
            section.insert("at".into(), json!(at));
            section.insert(AXES[u].into(), json!([round2(ul), round2(uh)]));
            section.insert(AXES[v].into(), json!([round2(vl), round2(vh)]));
            section.insert("loops".into(), json!(loops));
            // Per direction from the centre (-180°, then 15° steps; the angle is of the section's
            // first axis): the lengths along the ray where there is material, as [from, to].
            section.insert("rays_mm".into(), Value::Array(rays));
            sections.push(Value::Object(section));
        }
    }
    let out = json!({
        "body": body, "frame": mesh.get("frame"), "triangles": triangles.len(), "vertices": positions.len(),
        "closed": closed, "open_edges": open_edges,
        "bbox": {"min": lo.iter().map(|x| json!(round2(*x))).collect::<Vec<_>>(), "max": hi.iter().map(|x| json!(round2(*x))).collect::<Vec<_>>(), "size": size.iter().map(|x| json!(round2(*x))).collect::<Vec<_>>()},
        "area_mm2": round2(area),
        "volume_mm3": if closed { json!(round2(volume.abs())) } else { Value::Null },
        "note_volume": if closed { Value::Null } else { json!("not closed: no volume; mesh_probe says how many edges are open") },
        "face_directions": main_directions,
        "sharp_edges": {"count": sharp, "at": sharp_box.map(|(l, h)| json!({"min": l.iter().map(|x| json!(round2(*x))).collect::<Vec<_>>(), "max": h.iter().map(|x| json!(round2(*x))).collect::<Vec<_>>()}))},
        "along_axes": along,
        "sections": sections,
        "how_to_read": "bbox and size in mm (component frame); face_directions: the planes the faces lie in, with their share of the area and tilt from horizontal (a 40° slope shows as tilt 40); along_axes: station by station, how far the body reaches in the two other axes; sections: where asked, the cross-section's box, its loops (a hole is a loop) and rays_mm, the lengths along 24 rays from its centre where there is material ([[5, 20]] is a hole of radius 5 at the centre).",
    });
    text_result(&out, false, opts)
}

/// The body to probe: the one named, else the design's only body.
fn body_arg(b: &mut dyn Backend, args: &serde_json::Map<String, Value>) -> Result<String, String> {
    if let Some(name) = args.get("body").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()) {
        return Ok(name.to_string());
    }
    let d = b.call("document.inspect", json!({"measure": false, "sketches": false, "timeline": false, "joints": false, "bodies": true}))?;
    let names: Vec<String> = d
        .get("bodies")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| x.get("name").and_then(Value::as_str).map(str::to_string)).collect())
        .unwrap_or_default();
    match names.as_slice() {
        [one] => Ok(one.clone()),
        _ => Err(format!("mesh_probe: give `body` (bodies: {})", names.join(", "))),
    }
}
