//! `rules_check` and `rules_add`: the design held against rules the person wrote once, in a JSON
//! file beside the design (`<design>.rules.json`) or at a path. A rule names a check the existing
//! commands answer (a body's size, where a named selection's items are, the distance between two
//! bodies, a parameter's value); after a change the tool says which rule fails and where, so nobody
//! repeats "never wider than 120 mm" or "keep these four holes where they are" on every request.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use cad_geom::det::DetMath;
use solidcraft_engine::io::vfs;

use crate::backend::Backend;
use crate::options::Options;
use crate::tools::{RULES_BYTES, exec, text_result};

/// The most rules one file holds, and the most items one rule looks at.
const MAX_RULES: usize = 200;
const MAX_ITEMS: usize = 256;
const KINDS: &[&str] = &["extent", "positions", "count", "clearance", "volume", "parameter", "expression"];
const AXES: [&str; 3] = ["x", "y", "z"];

/// Where the rules of the open design are: `path`, or beside its file (`lamp.sc` → `lamp.rules.json`).
fn rules_path(b: &dyn Backend, args: &serde_json::Map<String, Value>) -> Result<String, String> {
    if let Some(p) = args.get("path").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()) {
        return Ok(p.to_string());
    }
    let design =
        b.design_path().filter(|p| !p.trim().is_empty()).ok_or("the design has no file yet, so its rules have no place: save it, or give `path`")?;
    let stem = [".sc", ".solidcraft", ".json"].iter().find_map(|ext| design.strip_suffix(ext)).unwrap_or(design.as_str());
    Ok(format!("{stem}.rules.json"))
}

/// The rules a file holds: `{version: 1, rules: [{id, what, check: {type, …}}]}`; none when the
/// file is not there yet.
fn read_rules(path: &str) -> Result<Vec<Value>, String> {
    let text = match vfs::read_to_string(path, RULES_BYTES) {
        Ok(text) => text,
        Err(e) => {
            let e = e.to_string();
            if e.to_ascii_lowercase().contains("no such file") || e.to_ascii_lowercase().contains("not found") {
                return Ok(Vec::new());
            }
            return Err(format!("rules file `{path}`: {e}"));
        }
    };
    let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("rules file `{path}` is not JSON: {e}"))?;
    let rules = value.get("rules").and_then(Value::as_array).cloned().unwrap_or_default();
    if rules.len() > MAX_RULES {
        return Err(format!("rules file `{path}`: {MAX_RULES} rules at most"));
    }
    for (i, rule) in rules.iter().enumerate() {
        let id = rule.get("id").and_then(Value::as_str).unwrap_or("");
        let kind = rule.pointer("/check/type").and_then(Value::as_str).unwrap_or("");
        if id.trim().is_empty() || !rule.get("check").is_some_and(Value::is_object) {
            return Err(format!("rules file `{path}`: rule {} needs `id`, `what` and `check`", i + 1));
        }
        if !KINDS.contains(&kind) {
            return Err(format!("rules file `{path}`: rule `{id}` has a check of unknown type `{kind}` ({})", KINDS.join(", ")));
        }
    }
    Ok(rules)
}

/// The file written back, whole and pretty.
fn write_rules(path: &str, rules: &[Value]) -> Result<(), String> {
    let mut text = serde_json::to_string_pretty(&json!({"version": 1, "rules": rules})).map_err(|e| e.to_string())?;
    text.push('\n');
    vfs::write(path, text.as_bytes()).map_err(|e| format!("rules file `{path}`: {e}"))
}

/// The named selections there are, with the bodies each holds (a selection of faces and edges has
/// none here: `selection_items` reads its items).
fn selections(b: &mut dyn Backend) -> BTreeMap<String, Vec<Value>> {
    let mut out = BTreeMap::new();
    if let Ok(listed) = exec(b, "named_selection.list", json!({})) {
        for s in listed.get("selections").and_then(Value::as_array).into_iter().flatten() {
            if let Some(name) = s.get("name").and_then(Value::as_str) {
                out.insert(name.to_string(), s.get("items").and_then(Value::as_array).cloned().unwrap_or_default());
            }
        }
    }
    out
}

/// The items of a named selection.
fn selection_items(all: &BTreeMap<String, Vec<Value>>, name: &str) -> Result<Vec<Value>, String> {
    all.get(name).cloned().ok_or_else(|| format!("no named selection `{name}` (named_selection.save keeps one)"))
}

/// Each item's position: a face's centroid (`model.faces`), an edge's midpoint (`model.edges`), a
/// body's centre of mass (`inspect.measure`).
fn positions(b: &mut dyn Backend, items: &[Value]) -> Result<Vec<(Value, [f64; 3])>, String> {
    let mut faces: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut edges: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut centres: BTreeMap<String, [f64; 3]> = BTreeMap::new();
    let mut out = Vec::new();
    for item in items.iter().take(MAX_ITEMS) {
        let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
        let body = item.get("body").or_else(|| item.get("name")).and_then(Value::as_str).unwrap_or("").to_string();
        if body.is_empty() {
            continue;
        }
        let index = item.get("index").and_then(Value::as_u64);
        let position = match kind {
            "face" => {
                let list = faces.entry(body.clone()).or_default();
                if list.is_empty() {
                    *list = exec(b, "model.faces", json!({"body": body}))?.get("faces").and_then(Value::as_array).cloned().unwrap_or_default();
                }
                list.iter().find(|f| f.get("index").and_then(Value::as_u64) == index).and_then(|f| point(f.get("centroid")))
            }
            "edge" => {
                let list = edges.entry(body.clone()).or_default();
                if list.is_empty() {
                    *list = exec(b, "model.edges", json!({"body": body}))?.get("edges").and_then(Value::as_array).cloned().unwrap_or_default();
                }
                list.iter().find(|e| e.get("index").and_then(Value::as_u64) == index).and_then(|e| point(e.get("mid")))
            }
            "body" => {
                if !centres.contains_key(&body) {
                    let m = exec(b, "inspect.measure", json!({"bodies": [body], "summary": true}))?;
                    let found =
                        m.get("bodies").and_then(Value::as_array).and_then(|a| a.first()).ok_or_else(|| format!("body `{body}` is not there"))?;
                    centres.insert(body.clone(), point(found.get("center_of_mass")).unwrap_or([0.0; 3]));
                }
                centres.get(&body).copied()
            }
            _ => None,
        };
        if let Some(position) = position {
            out.push((item.clone(), position));
        }
    }
    Ok(out)
}

/// A body's name, or the bodies a named selection of bodies holds.
fn bodies_of(v: &Value, all: &BTreeMap<String, Vec<Value>>) -> Vec<String> {
    let names: Vec<String> = match v {
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect(),
        _ => Vec::new(),
    };
    names
        .into_iter()
        .flat_map(|n| match all.get(&n) {
            Some(items) if items.iter().any(|i| i.get("type").and_then(Value::as_str) == Some("body")) => items
                .iter()
                .filter(|i| i.get("type").and_then(Value::as_str) == Some("body"))
                .filter_map(|i| i.get("name").and_then(Value::as_str).map(str::to_string))
                .collect::<Vec<_>>(),
            _ => vec![n],
        })
        .collect()
}

fn point(v: Option<&Value>) -> Option<[f64; 3]> {
    let a = v?.as_array()?;
    Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?])
}

fn round3(x: f64) -> f64 {
    (x * 1e3).round() / 1e3
}

fn dist(a: &[f64; 3], b: &[f64; 3]) -> f64 {
    ((a[0] - b[0]).det_powi(2) + (a[1] - b[1]).det_powi(2) + (a[2] - b[2]).det_powi(2)).sqrt()
}

/// What a rule found: the measured value(s), what was expected, where, and what to select to show it.
struct Found {
    ok: bool,
    found: Value,
    expected: Value,
    where_: Value,
    picks: Vec<Value>,
}

fn check_rule(b: &mut dyn Backend, rule: &Value, all: &BTreeMap<String, Vec<Value>>) -> Result<Found, String> {
    let check = rule.get("check").cloned().ok_or("a rule needs `check`")?;
    let number = |k: &str| check.get(k).and_then(Value::as_f64);
    let within = |found: f64| number("min").is_none_or(|min| found >= min - 1e-6) && number("max").is_none_or(|max| found <= max + 1e-6);
    match check.get("type").and_then(Value::as_str).unwrap_or("") {
        "extent" => {
            let axis = check.get("axis").and_then(Value::as_str).unwrap_or("all");
            let given: Vec<String> = check
                .get("bodies")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            let m = exec(b, "inspect.measure", if given.is_empty() { json!({"summary": true}) } else { json!({"bodies": given, "summary": true}) })?;
            let mut lo = [f64::MAX; 3];
            let mut hi = [f64::MIN; 3];
            let names: Vec<Value> = m
                .get("bodies")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|body| body.get("name").cloned()).collect())
                .unwrap_or_default();
            for body in m.get("bodies").and_then(Value::as_array).into_iter().flatten() {
                if let (Some(min), Some(max)) = (point(body.pointer("/bbox/min")), point(body.pointer("/bbox/max"))) {
                    for i in 0..3 {
                        lo[i] = lo[i].min(min[i]);
                        hi[i] = hi[i].max(max[i]);
                    }
                }
            }
            if names.is_empty() || lo[0] > hi[0] {
                return Ok(Found {
                    ok: false,
                    found: json!(null),
                    expected: json!({"min": number("min"), "max": number("max")}),
                    where_: json!({"bodies": given}),
                    picks: Vec::new(),
                });
            }
            let size = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
            // `min` or `max` as three numbers holds each axis: the first axis out of range is named.
            let limit = |k: &str, i: usize| check.get(k).and_then(Value::as_array).and_then(|a| a.get(i)).and_then(Value::as_f64);
            if (0..3).any(|i| limit("min", i).is_some() || limit("max", i).is_some()) {
                let out: Vec<usize> = (0..3)
                    .filter(|&i| !(limit("min", i).is_none_or(|m| size[i] >= m - 1e-6) && limit("max", i).is_none_or(|m| size[i] <= m + 1e-6)))
                    .collect();
                let worst = out.first().copied().unwrap_or(0);
                return Ok(Found {
                    ok: out.is_empty(),
                    found: json!({"mm": round3(size[worst]), "axis": AXES[worst], "size": size.iter().map(|x| json!(round3(*x))).collect::<Vec<_>>(), "out_of_range": out.iter().map(|&i| json!(AXES[i])).collect::<Vec<_>>()}),
                    expected: json!({"min": check.get("min"), "max": check.get("max")}),
                    where_: json!({"bodies": names}),
                    picks: Vec::new(),
                });
            }
            let (found, worst) = match axis {
                "x" => (size[0], 0),
                "y" => (size[1], 1),
                "z" => (size[2], 2),
                _ => (size[0].max(size[1]).max(size[2]), (0..3).max_by(|&i, &j| size[i].total_cmp(&size[j])).unwrap_or(0)),
            };
            Ok(Found {
                ok: within(found),
                found: json!({"mm": round3(found), "axis": AXES[worst], "size": size.iter().map(|x| json!(round3(*x))).collect::<Vec<_>>()}),
                expected: json!({"min": number("min"), "max": number("max"), "axis": axis}),
                where_: json!({"bodies": names}),
                picks: Vec::new(),
            })
        }
        "positions" => {
            let name = check.get("selection").and_then(Value::as_str).ok_or("a positions rule needs `selection`: a named selection")?;
            let expect: Vec<[f64; 3]> =
                check.get("expect").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| point(Some(v))).collect()).unwrap_or_default();
            if expect.is_empty() {
                return Err(format!(
                    "rule `{}`: its positions were never recorded (rules_add with learn takes them from the design)",
                    rule["id"].as_str().unwrap_or("")
                ));
            }
            let tolerance = number("tolerance").filter(|t| *t >= 0.0).unwrap_or(0.1);
            let found_items = positions(b, &selection_items(all, name)?)?;
            // Each expected point takes the nearest item not taken yet.
            let mut free: Vec<usize> = (0..found_items.len()).collect();
            let (mut moved, mut missing) = (Vec::new(), Vec::new());
            let mut out_of_place = Vec::new();
            for e in &expect {
                let nearest = free.iter().copied().min_by(|&i, &j| dist(&found_items[i].1, e).total_cmp(&dist(&found_items[j].1, e)));
                match nearest {
                    Some(i) if dist(&found_items[i].1, e) <= tolerance => free.retain(|&x| x != i),
                    Some(i) => {
                        out_of_place.push(found_items[i].0.clone());
                        moved.push(json!({"item": found_items[i].0.get("name"), "at": found_items[i].1.iter().map(|x| json!(round3(*x))).collect::<Vec<_>>(), "expected": e.iter().map(|x| json!(round3(*x))).collect::<Vec<_>>()}));
                        free.retain(|&x| x != i);
                    }
                    None => missing.push(e.iter().map(|x| json!(round3(*x))).collect::<Vec<_>>()),
                }
            }
            let extra: Vec<Value> = free.iter().filter_map(|&i| found_items[i].0.get("name").cloned()).collect();
            out_of_place.extend(free.iter().map(|&i| found_items[i].0.clone()));
            let picks = out_of_place;
            Ok(Found {
                ok: moved.is_empty() && missing.is_empty() && extra.is_empty(),
                found: json!({"items": found_items.len(), "moved": moved, "missing": missing, "extra": extra}),
                expected: json!({"positions": expect.len(), "tolerance_mm": tolerance}),
                where_: json!({"selection": name}),
                picks,
            })
        }
        "count" => {
            let name = check.get("selection").and_then(Value::as_str).ok_or("a count rule needs `selection`: a named selection")?;
            let items = selection_items(all, name)?;
            let found = items.len() as f64;
            let ok = number("expect").is_none_or(|e| e == found) && within(found);
            Ok(Found { ok, found: json!(found), expected: check.clone(), where_: json!({"selection": name}), picks: items })
        }
        "clearance" => {
            let (a, side) = match (check.get("a"), check.get("b")) {
                (Some(a), Some(b_side)) => (bodies_of(a, all), bodies_of(b_side, all)),
                _ => return Err("a clearance rule needs `a` and `b`: a body's name, or a named selection of bodies".into()),
            };
            // Pairs exactly at the limit count as within it: ask for a hair more than `max`.
            let reach = number("max").map(|max| max.max(0.0) + 1e-3).unwrap_or(1000.0);
            let c = exec(b, "inspect.clearance", json!({"bodies": a, "against": side, "clearance": reach}))?;
            let overlap = c.get("overlaps").and_then(Value::as_array).is_some_and(|o| !o.is_empty());
            let nearest = c.get("near").and_then(Value::as_array).and_then(|n| {
                n.iter().filter_map(|p| p.get("distance_mm").and_then(Value::as_f64)).fold(None::<f64>, |acc, d| Some(acc.map_or(d, |x| x.min(d))))
            });
            let found = if overlap { 0.0 } else { nearest.ok_or("inspect.clearance gave no distance and no overlap")? };
            Ok(Found {
                ok: within(found),
                found: json!({"distance_mm": round3(found), "overlap": overlap}),
                expected: json!({"min": number("min"), "max": number("max")}),
                where_: json!({"a": check.get("a"), "b": check.get("b"), "pairs": c.get("near")}),
                picks: Vec::new(),
            })
        }
        "volume" => {
            let body = check.get("body").and_then(Value::as_str).ok_or("a volume rule needs `body`")?;
            let m = exec(b, "inspect.measure", json!({"bodies": [body], "summary": true}))?;
            let found =
                m.pointer("/bodies/0/volume_mm3").and_then(Value::as_f64).ok_or_else(|| format!("body `{body}` is not there or is not closed"))?;
            Ok(Found {
                ok: within(found),
                found: json!({"volume_mm3": round3(found)}),
                expected: json!({"min": number("min"), "max": number("max")}),
                where_: json!({"body": body}),
                picks: vec![json!({"type": "body", "name": body})],
            })
        }
        "parameter" => {
            let name = check.get("name").and_then(Value::as_str).ok_or("a parameter rule needs `name`")?;
            let v = exec(b, "expr.evaluate", json!({"expression": name}))?;
            let found = v
                .get("value")
                .and_then(Value::as_f64)
                .ok_or_else(|| format!("parameter `{name}` has no value ({})", v.get("error").and_then(Value::as_str).unwrap_or("not a number")))?;
            Ok(Found {
                ok: within(found),
                found: json!({"value": found, "unit": v.get("unit")}),
                expected: json!({"min": number("min"), "max": number("max")}),
                where_: json!({"parameter": name}),
                picks: Vec::new(),
            })
        }
        "expression" => {
            let expression = check.get("expression").and_then(Value::as_str).ok_or("an expression rule needs `expression`: true when it gives 1")?;
            let v = exec(b, "expr.evaluate", json!({"expression": expression, "unit": ""}))?;
            let found =
                v.get("value").and_then(Value::as_f64).filter(|x| x.is_finite()).ok_or_else(|| {
                    format!("expression `{expression}` gives no number ({})", v.get("error").and_then(Value::as_str).unwrap_or("?"))
                })?;
            Ok(Found { ok: found != 0.0, found: json!(found), expected: json!(1), where_: json!({"expression": expression}), picks: Vec::new() })
        }
        other => Err(format!("a check of unknown type `{other}`")),
    }
}

/// `rules_check {path?, select?}`: every rule of the file against the design as it is.
pub(crate) fn rules_check(b: &mut dyn Backend, args: &serde_json::Map<String, Value>, opts: Options) -> Value {
    let path = match rules_path(b, args) {
        Ok(path) => path,
        Err(e) => return text_result(&Value::String(e), true, opts),
    };
    let rules = match read_rules(&path) {
        Ok(rules) => rules,
        Err(e) => return text_result(&Value::String(e), true, opts),
    };
    if rules.is_empty() {
        return text_result(&json!({"ok": true, "file": path, "checked": 0, "note": "no rules in this file: rules_add writes one"}), false, opts);
    }
    let all = selections(b);
    let (mut violated, mut checked, mut not_checked, mut picks) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for rule in &rules {
        let id = rule.get("id").cloned().unwrap_or(Value::Null);
        match check_rule(b, rule, &all) {
            Ok(found) if found.ok => checked.push(id),
            Ok(found) => {
                picks.extend(found.picks.iter().cloned());
                violated.push(json!({"id": id, "what": rule.get("what"), "found": found.found, "expected": found.expected, "where": found.where_}));
            }
            Err(e) => not_checked.push(json!({"id": id, "error": e})),
        }
    }
    if args.get("select").and_then(Value::as_bool).unwrap_or(false) && !picks.is_empty() {
        // `select.set` takes {type, body, index} or {type: "body", name}: nothing else of a selection's item.
        let items: Vec<Value> = picks
            .iter()
            .map(|item| match item.get("type").and_then(Value::as_str) {
                Some("body") => json!({"type": "body", "name": item.get("name")}),
                Some(kind) if item.get("index").is_some() => {
                    json!({"type": kind, "body": item.get("body").or_else(|| item.get("name")), "index": item.get("index")})
                }
                Some(kind) if item.get("point").is_some() => {
                    json!({"type": kind, "body": item.get("body").or_else(|| item.get("name")), "point": item.get("point")})
                }
                _ => Value::Null,
            })
            .filter(|v| !v.is_null())
            .collect();
        let _ = exec(b, "select.set", json!({"items": items}));
    }
    // A rule that could not be checked is not a rule that holds.
    let ok = violated.is_empty() && not_checked.is_empty();
    text_result(&json!({"ok": ok, "file": path, "checked": checked, "violated": violated, "not_checked": not_checked}), !ok, opts)
}

/// `rules_add {rule | rules, path?, learn?}`: rules appended, or replacing those of the same id. A
/// rule that gives no `expect` of its own takes it from the design as it is now (`learn`).
pub(crate) fn rules_add(b: &mut dyn Backend, args: &serde_json::Map<String, Value>, opts: Options) -> Value {
    let path = match rules_path(b, args) {
        Ok(path) => path,
        Err(e) => return text_result(&Value::String(e), true, opts),
    };
    let given: Vec<Value> = match (args.get("rules").and_then(Value::as_array), args.get("rule")) {
        (Some(rules), None) if !rules.is_empty() => rules.clone(),
        (None, Some(rule)) => vec![rule.clone()],
        _ => return text_result(&Value::String("rules_add: give `rule` (one rule) or `rules` (a list of them)".into()), true, opts),
    };
    let mut rules = match read_rules(&path) {
        Ok(rules) => rules,
        Err(e) => return text_result(&Value::String(e), true, opts),
    };
    let all = selections(b);
    let mut learned = Vec::new();
    for mut rule in given {
        // A rule written flat (`{"id": "width", "check": "extent", "max": 120}`) is read as the
        // rule it means: `{"id": "width", "check": {"type": "extent", "max": 120}}`.
        if let Some(kind) = rule.get("check").and_then(Value::as_str).map(str::to_owned) {
            let mut whole = serde_json::Map::new();
            let mut check = serde_json::Map::new();
            check.insert("type".into(), json!(kind));
            for (key, value) in rule.as_object().cloned().unwrap_or_default() {
                if matches!(key.as_str(), "id" | "what") {
                    whole.insert(key, value);
                } else if key != "check" {
                    check.insert(key, value);
                }
            }
            whole.insert("check".into(), Value::Object(check));
            rule = Value::Object(whole);
        }
        let id = rule
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or("rules_add: each rule needs `id`, a short name")
            .map_err(|e| e.to_string());
        let id = match id {
            Ok(id) => id.to_string(),
            Err(e) => return text_result(&Value::String(e), true, opts),
        };
        if !rule.get("check").is_some_and(Value::is_object) {
            return text_result(
                &Value::String(format!(
                    "rules_add: rule `{id}` needs `check`, an object: {{\"type\": \"extent\", \"max\": [120, 80, 30]}} (types: {})",
                    KINDS.join(", ")
                )),
                true,
                opts,
            );
        }
        let kind = rule.pointer("/check/type").and_then(Value::as_str).unwrap_or("").to_string();
        if !KINDS.contains(&kind.as_str()) {
            return text_result(
                &Value::String(format!("rules_add: rule `{id}` has a check of unknown type `{kind}` ({})", KINDS.join(", "))),
                true,
                opts,
            );
        }
        if kind == "positions" && rule.pointer("/check/expect").and_then(Value::as_array).is_none_or(|a| a.is_empty()) {
            let name = rule.pointer("/check/selection").and_then(Value::as_str).unwrap_or("").to_string();
            match selection_items(&all, &name).and_then(|items| positions(b, &items)) {
                Ok(found) if !found.is_empty() => {
                    rule["check"]["expect"] =
                        Value::Array(found.iter().map(|(_, p)| json!(p.iter().map(|x| round3(*x)).collect::<Vec<_>>())).collect());
                    if rule.pointer("/check/tolerance").is_none() {
                        rule["check"]["tolerance"] = json!(0.1);
                    }
                    learned.push(format!("`{id}`: {} positions taken from the design as it is now", found.len()));
                }
                Ok(_) => {
                    return text_result(
                        &Value::String(format!("rules_add: the selection `{name}` has no item with a position (a face, an edge or a body)")),
                        true,
                        opts,
                    );
                }
                Err(e) => return text_result(&Value::String(format!("rules_add: {e}")), true, opts),
            }
        }
        match rules.iter().position(|r| r.get("id").and_then(Value::as_str) == Some(id.as_str())) {
            Some(at) => rules[at] = rule,
            None => rules.push(rule),
        }
    }
    if rules.len() > MAX_RULES {
        return text_result(&Value::String(format!("rules_add: {MAX_RULES} rules at most in one file")), true, opts);
    }
    if let Err(e) = write_rules(&path, &rules) {
        return text_result(&Value::String(e), true, opts);
    }
    text_result(
        &json!({"ok": true, "file": path, "rules": rules.len(), "learned": learned, "rule_ids": rules.iter().map(|r| r["id"].clone()).collect::<Vec<_>>()}),
        false,
        opts,
    )
}
