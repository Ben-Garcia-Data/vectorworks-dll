//! Entities: every plug-in object, symbol instance, symbol definition and group of a file, and
//! the loose shapes placed straight on a design layer (kind "geometry"), with what an importer
//! needs to rebuild it as an object of its own: its plug-in, its placement, the symbol it
//! places, where it sits in the tree and every record attached to it, decoded or not.
//!
//! Unlike [`crate::read`] this does not depend on an object being drawn: a 2D-only plug-in
//! object or a symbol without a 3D form is listed all the same.
//!
//! Lengths are metres; placements are the object's own (in the coordinates of its parent: a
//! layer, a group, a symbol definition or a plug-in object), as a 3×3 matrix by rows and an
//! offset.
//!
//! A loose shape is one drawn on a layer, straight or inside groups only (a group has no
//! placement of its own, so its shapes are in the coordinates of the layer). Its `geometry`
//! gives the 2D shape (`type`, the `points` it is drawn with, `closed`, and for a rectangle,
//! oval or arc the frame or circle it was drawn as) with its pen and fill colour ("#rrggbb", or
//! null when it has none), its class's where it takes them from there.
//!
//! A plug-in object drawn along a path (a lighting pipe, soft goods) also gives that `path`:
//! the points in its own coordinates and whether the path is closed.

use serde_json::{json, Map, Value};

use crate::raw::{kind, Raw};
use crate::records::{self, Kind};
use crate::shapes::{self, Affine};

/// Millimetres to metres.
const SCALE: f64 = 0.001;

fn affine(a: &Affine) -> Value {
    json!({"rows": a.rows, "offset": a.offset.map(|v| v * SCALE)})
}

fn value(v: &records::Value) -> Value {
    match v {
        records::Value::Integer(v) => json!(v),
        records::Value::Boolean(v) => json!(v),
        records::Value::Number(v) => json!(v),
        records::Value::Date(v) => json!({"date": v}),
        records::Value::Reference(v) => json!({"ref": v}),
        records::Value::Colour(v) => json!({"palette": v}),
        records::Value::Text(v) => json!(v),
    }
}

/// The records attached to object `i`, each with every field of its format: decoded fields
/// with their value, the others with the number of their kind so nothing is lost silently.
fn records_of(raw: &Raw, i: usize) -> Vec<Value> {
    let mut out = Vec::new();
    for &c in &raw.children[i] {
        let r = &raw.records[c];
        if r.kind() != kind::RECORD {
            continue;
        }
        let Some(number) = records::format_of(r) else { continue };
        let format = raw.names.get(&number).cloned().unwrap_or_else(|| format!("Record {number}"));
        let Some(fields) = raw.by_ref.get(&number).map(|&f| &raw.records[f]).filter(|f| f.kind() == kind::RECORD_FORMAT).and_then(records::format) else {
            out.push(json!({"format": format, "error": "format not found"}));
            continue;
        };
        let values = records::values(r, &fields);
        let mut map = Map::new();
        let mut undecoded = Vec::new();
        for f in &fields {
            match values.iter().find(|v| v.0 == f.name) {
                Some((_, v)) => {
                    map.insert(f.name.clone(), value(v));
                }
                None if f.kind == Kind::Other => undecoded.push(json!({"field": f.name, "kind": f.number})),
                None => undecoded.push(json!({"field": f.name, "missing": true})),
            }
        }
        out.push(json!({"format": format, "fields": map, "undecoded": undecoded}));
    }
    out
}

/// How many objects of each kind object `i` holds, all the way down (its generated geometry).
fn contents(raw: &Raw, i: usize) -> Map<String, Value> {
    let mut counts: std::collections::BTreeMap<&str, u64> = Default::default();
    let mut stack: Vec<usize> = raw.children[i].clone();
    let mut seen = 0usize;
    while let Some(c) = stack.pop() {
        seen += 1;
        if seen > 1_000_000 {
            break;
        }
        let k = raw.records[c].kind();
        if matches!(k, kind::END | kind::RECORD | kind::USER_DATA) {
            continue;
        }
        *counts.entry(crate::kinds::name(k)).or_default() += 1;
        stack.extend(raw.children[c].iter().copied());
    }
    counts.into_iter().map(|(k, n)| (k.to_string(), json!(n))).collect()
}

/// A drawn shape of its own (2D or 3D), as opposed to a container, attribute or bookkeeping
/// record.
fn is_shape(k: u8) -> bool {
    matches!(
        k,
        kind::LINE | kind::TEXT | kind::RECTANGLE | kind::OVAL | kind::POLYGON | kind::ARC
            | kind::ROUNDED_RECTANGLE | kind::POLYLINE | kind::EXTRUDE | kind::POLYGON_3D | kind::MESH
            | kind::SWEEP | kind::MULTIPLE_EXTRUDE | kind::DIMENSION | kind::WALL | kind::CSG_SOLID
            | kind::NURBS_CURVE | kind::NURBS_SURFACE | kind::SOLID | kind::LOCUS | kind::LOCUS_3D
    )
}

/// True when record `i` sits on a layer, straight or inside groups only.
fn on_layer_through_groups(raw: &Raw, i: usize) -> bool {
    let mut up = raw.parents[i];
    for _ in 0..64 {
        let Some(p) = up else { return false };
        match raw.records[p].kind() {
            kind::LAYER => return true,
            kind::GROUP => up = raw.parents[p],
            _ => return false,
        }
    }
    false
}

fn metres(p: shapes::P2) -> Value {
    json!([p[0] * SCALE, p[1] * SCALE])
}

fn colour(raw: &Raw, index: Option<u16>) -> Value {
    match index.and_then(|i| raw.palette.color(i)) {
        Some([r, g, b]) => json!(format!("#{r:02x}{g:02x}{b:02x}")),
        None => Value::Null,
    }
}

/// The 2D shape of a loose shape `i` with its pen and fill, or `None` for a shape that is no
/// flat outline or line (an extrude, a text, a solid).
pub fn geometry(raw: &Raw, i: usize) -> Option<Value> {
    let r = &raw.records[i];
    let mut g = Map::new();
    let (name, points, closed): (&str, Vec<shapes::P2>, bool) = match r.kind() {
        kind::LINE => ("line", shapes::line(r)?.to_vec(), false),
        kind::RECTANGLE | kind::OVAL | kind::ROUNDED_RECTANGLE => {
            let (origin, d, w, h) = shapes::frame(r)?;
            let length = d[0].hypot(d[1]);
            if length <= 0.0 || !length.is_finite() {
                return None;
            }
            g.insert("origin".into(), metres(origin));
            g.insert("direction".into(), json!([d[0] / length, d[1] / length]));
            g.insert("width".into(), json!(w * SCALE));
            g.insert("height".into(), json!(h * SCALE));
            let name = match r.kind() {
                kind::RECTANGLE => "rectangle",
                kind::OVAL => "oval",
                _ => "rounded rectangle",
            };
            (name, shapes::outline(r)?, true)
        }
        kind::POLYGON | kind::POLYLINE => {
            let points = match r.kind() {
                kind::POLYGON => shapes::polygon_points(r)?,
                _ => shapes::polyline_outline(&shapes::polyline(r)?),
            };
            if points.len() < 2 {
                return None;
            }
            let closed = points.len() >= 3 && shapes::closed(r);
            (if r.kind() == kind::POLYGON { "polygon" } else { "polyline" }, points, closed)
        }
        kind::ARC => {
            let (centre, radius, start, sweep) = shapes::arc_circle(r)?;
            g.insert("centre".into(), metres(centre));
            g.insert("radius".into(), json!(radius * SCALE));
            g.insert("start".into(), json!(start));
            g.insert("sweep".into(), json!(sweep));
            let full = sweep >= 360.0;
            (if full { "circle" } else { "arc" }, if full { shapes::outline(r)? } else { shapes::arc(r)? }, full)
        }
        _ => return None,
    };
    g.insert("type".into(), json!(name));
    g.insert("points".into(), Value::Array(points.into_iter().map(metres).collect()));
    g.insert("closed".into(), json!(closed));
    let class = raw.by_ref.get(&r.class_id()).map(|&c| &raw.records[c]).filter(|c| c.kind() == kind::CLASS);
    g.insert("pen".into(), if shapes::stroked(r, class) { colour(raw, shapes::pen_index(r, class)) } else { Value::Null });
    g.insert("fill".into(), if closed && shapes::filled(r, class) { colour(raw, shapes::fill_index(r, class)) } else { Value::Null });
    Some(Value::Object(g))
}

/// The plug-in objects drawn along a path of their own.
const PATH_PLUG_INS: &[&str] = &["Lighting Pipe", "Soft Goods"];

/// The path of a plug-in object `i` drawn along one: the first polyline, polygon or 3D polygon
/// of its first group (where such an object keeps it), else its first polyline of its own. In
/// metres, in the object's own coordinates.
pub fn path(raw: &Raw, i: usize) -> Option<Value> {
    let is_path = |k: u8| matches!(k, kind::POLYLINE | kind::POLYGON | kind::POLYGON_3D);
    let group = raw.children[i].iter().copied().find(|&c| raw.records[c].kind() == kind::GROUP);
    let found = group
        .and_then(|g| raw.children[g].iter().copied().find(|&c| is_path(raw.records[c].kind())))
        .or_else(|| raw.children[i].iter().copied().find(|&c| raw.records[c].kind() == kind::POLYLINE))?;
    let r = &raw.records[found];
    let (points, closed): (Vec<shapes::P3>, bool) = match r.kind() {
        kind::POLYGON_3D => (shapes::polygon_3d(r)?, false),
        kind::POLYGON => (shapes::polygon_points(r)?.into_iter().map(|p| [p[0], p[1], 0.0]).collect(), shapes::closed(r)),
        _ => (shapes::polyline_outline(&shapes::polyline(r)?).into_iter().map(|p| [p[0], p[1], 0.0]).collect(), shapes::closed(r)),
    };
    if points.len() < 2 {
        return None;
    }
    Some(json!({"points": points.iter().map(|p| p.map(|v| v * SCALE)).collect::<Vec<_>>(), "closed": closed}))
}

/// The entities of a document, as JSON.
pub fn entities(raw: &Raw) -> Vec<Value> {
    let mut out = Vec::new();
    for (i, r) in raw.records.iter().enumerate() {
        let k = r.kind();
        let loose = is_shape(k) && on_layer_through_groups(raw, i);
        if !loose && !matches!(k, kind::PLUG_IN_OBJECT | kind::SYMBOL | kind::GROUP | kind::SYMBOL_DEFINITION) {
            continue;
        }
        let mut e = Map::new();
        e.insert("id".into(), json!(i));
        if loose {
            // a shape drawn straight on the layer, outside any symbol or plug-in object
            e.insert("kind".into(), json!("geometry"));
            e.insert("shape".into(), json!(crate::kinds::name(k)));
            if let Some(g) = geometry(raw, i) {
                e.insert("geometry".into(), g);
            }
        } else {
            e.insert("kind".into(), json!(crate::kinds::name(k)));
        }
        if let Some(name) = raw.name(i) {
            e.insert("name".into(), json!(name));
        }
        e.insert("parent".into(), json!(raw.parents[i]));
        if let Some(p) = raw.parents[i] {
            e.insert("parent_kind".into(), json!(crate::kinds::name(raw.records[p].kind())));
        }
        if let Some(layer) = raw.layer_of(i) {
            e.insert("layer".into(), json!(crate::raw::layer_name(raw.records[layer].bytes)));
        }
        if r.class_id() != 0 {
            e.insert("class".into(), json!(raw.names.get(&r.class_id())));
        }
        match k {
            kind::PLUG_IN_OBJECT => {
                let plugin = records::plug_in(raw, i);
                if let Some(p) = shapes::plug_in_placement(r) {
                    e.insert("placement".into(), affine(&p));
                }
                if plugin.is_some_and(|name| PATH_PLUG_INS.contains(&name.as_str())) {
                    if let Some(path) = path(raw, i) {
                        e.insert("path".into(), path);
                    }
                }
                e.insert("plugin".into(), json!(plugin));
            }
            kind::SYMBOL => {
                if let Some(s) = shapes::instance(r) {
                    e.insert("placement".into(), affine(&s.placement));
                    e.insert("definition".into(), json!(s.definition));
                    e.insert("definition_name".into(), json!(raw.names.get(&s.definition)));
                }
            }
            kind::EXTRUDE => {
                if let Some(x) = shapes::extrude(r) {
                    e.insert("placement".into(), affine(&x.placement));
                }
            }
            _ => {}
        }
        // inside a symbol definition: placed wherever the symbol is
        let mut up = raw.parents[i];
        while let Some(p) = up {
            if raw.records[p].kind() == kind::SYMBOL_DEFINITION {
                e.insert("in_definition".into(), json!(raw.names.get(&raw.records[p].ref_id())));
                break;
            }
            up = raw.parents[p];
        }
        e.insert("records".into(), json!(records_of(raw, i)));
        e.insert("contents".into(), Value::Object(contents(raw, i)));
        out.push(Value::Object(e));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shapes::tests::record;
    use std::collections::HashMap;
    use vwx_core::container::Record;

    /// A raw document of `bytes` with each record's parent.
    fn raw<'a>(bytes: &'a [Vec<u8>], parents: &[Option<usize>]) -> Raw<'a> {
        let records: Vec<Record<'a>> = bytes.iter().map(|b| Record { offset: 0, bytes: b }).collect();
        let mut children = vec![Vec::new(); records.len()];
        for (i, p) in parents.iter().enumerate() {
            if let Some(p) = p {
                children[*p].push(i);
            }
        }
        Raw { records, parents: parents.to_vec(), children, names: HashMap::new(), by_ref: HashMap::new(), palette: Default::default() }
    }

    /// A line from (x1, y1) to (x2, y2) in millimetres, drawn with pen colour `pen`.
    fn line(x1: f64, y1: f64, x2: f64, y2: f64, pen: u16) -> Vec<u8> {
        let mut b = record(kind::LINE, 0x90, &[(0x68, y1), (0x70, x1), (0x78, y2), (0x80, x2)]);
        b[0x50] = 2;
        b[0x5a..0x5c].copy_from_slice(&pen.to_le_bytes());
        b
    }

    /// A polyline of corners at `points` (millimetres), open.
    fn polyline(points: &[[f64; 2]]) -> Vec<u8> {
        let mut b = record(kind::POLYLINE, 0x90 + 36 * points.len(), &[]);
        b[0x8e] = points.len() as u8;
        for (k, p) in points.iter().enumerate() {
            let o = 0x90 + 36 * k;
            b[o..o + 8].copy_from_slice(&p[1].to_le_bytes());
            b[o + 8..o + 16].copy_from_slice(&p[0].to_le_bytes());
            b[o + 16] = 0x80;
        }
        b
    }

    #[test]
    fn shapes_on_a_layer_and_in_its_groups_are_loose_those_of_a_plug_in_are_not() {
        let bytes = vec![
            record(kind::LAYER, 0x40, &[]),          // 0
            line(0.0, 0.0, 1000.0, 0.0, 7),          // 1 on the layer
            record(kind::GROUP, 0x40, &[]),          // 2 a group on the layer
            record(kind::GROUP, 0x40, &[]),          // 3 a group in it
            line(0.0, 0.0, 0.0, 2000.0, 7),          // 4 in the inner group
            record(kind::PLUG_IN_OBJECT, 0x40, &[]), // 5 a plug-in object
            line(0.0, 0.0, 500.0, 0.0, 7),           // 6 drawn by it
        ];
        let parents = [None, Some(0), Some(0), Some(2), Some(3), Some(0), Some(5)];
        let raw = raw(&bytes, &parents);
        let all = entities(&raw);
        let loose: Vec<&Value> = all.iter().filter(|e| e["kind"] == "geometry").collect();
        let ids: Vec<u64> = loose.iter().map(|e| e["id"].as_u64().unwrap()).collect();
        assert_eq!(ids, vec![1, 4]);
        let g = &loose[1]["geometry"];
        assert_eq!(g["type"], "line");
        assert_eq!(g["closed"], false);
        let points = g["points"].as_array().unwrap();
        assert_eq!(points.len(), 2);
        assert!((points[1][1].as_f64().unwrap() - 2.0).abs() < 1e-9, "{g}");
        // palette index 7 of the fixed colours is red; a line has no fill
        assert_eq!(g["pen"], "#ff0000");
        assert_eq!(g["fill"], Value::Null);
    }

    #[test]
    fn a_filled_rectangle_keeps_its_frame_and_fill() {
        // origin (1000, 500), along +x, 2000 wide, 1000 high; fill index 0 (white), pen none
        let mut rect = record(kind::RECTANGLE, 0xc0, &[(0x8c, 500.0), (0x94, 1000.0), (0x9c, 0.0), (0xa4, 1.0), (0xac, 2000.0), (0xb4, 1000.0)]);
        rect[0x64] = 1;
        let bytes = vec![record(kind::LAYER, 0x40, &[]), rect];
        let raw = raw(&bytes, &[None, Some(0)]);
        let g = geometry(&raw, 1).unwrap();
        assert_eq!(g["type"], "rectangle");
        assert_eq!(g["closed"], true);
        assert!(near(&json!([g["origin"], g["direction"]]), &[&[1.0, 0.5], &[1.0, 0.0]]), "{g}");
        assert!((g["width"].as_f64().unwrap() - 2.0).abs() < 1e-9 && (g["height"].as_f64().unwrap() - 1.0).abs() < 1e-9);
        assert_eq!(g["points"].as_array().unwrap().len(), 4);
        assert_eq!(g["pen"], Value::Null);
        assert_eq!(g["fill"], "#ffffff");
    }

    #[test]
    fn the_path_of_a_plug_in_is_the_first_polyline_of_its_first_group() {
        let bytes = vec![
            record(kind::PLUG_IN_OBJECT, 0x40, &[]),        // 0
            record(kind::GROUP, 0x40, &[]),                 // 1 its first group
            polyline(&[[0.0, 0.0], [4000.0, 0.0], [4000.0, 3000.0]]), // 2 the path
            polyline(&[[0.0, 0.0], [10.0, 10.0]]),          // 3 something else in the group
            polyline(&[[0.0, 0.0], [1.0, 1.0]]),            // 4 a polyline of its own
        ];
        let raw = raw(&bytes, &[None, Some(0), Some(1), Some(1), Some(0)]);
        let p = path(&raw, 0).unwrap();
        assert!(near(&p["points"], &[&[0.0, 0.0, 0.0], &[4.0, 0.0, 0.0], &[4.0, 3.0, 0.0]]), "{p}");
        assert_eq!(p["closed"], false);
        // without a group it is its first polyline of its own
        let raw = raw_without_group(&bytes);
        assert!(near(&path(&raw, 0).unwrap()["points"], &[&[0.0, 0.0, 0.0], &[0.001, 0.001, 0.0]]));
    }

    /// True when `v` is an array of points within 1e-9 of `want`.
    fn near(v: &Value, want: &[&[f64]]) -> bool {
        let Some(points) = v.as_array() else { return false };
        points.len() == want.len()
            && points.iter().zip(want).all(|(p, w)| p.as_array().is_some_and(|p| p.len() == w.len() && p.iter().zip(w.iter()).all(|(a, b)| (a.as_f64().unwrap_or(f64::NAN) - b).abs() < 1e-9)))
    }

    fn raw_without_group(bytes: &[Vec<u8>]) -> Raw<'_> {
        // the group and its polylines hang off nothing; only record 4 is the object's
        raw(bytes, &[None, None, Some(1), Some(1), Some(0)])
    }
}
