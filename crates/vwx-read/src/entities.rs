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

/// The entities of a document, as JSON.
pub fn entities(raw: &Raw) -> Vec<Value> {
    let mut out = Vec::new();
    for (i, r) in raw.records.iter().enumerate() {
        let k = r.kind();
        let on_layer = raw.parents[i].is_some_and(|p| raw.records[p].kind() == kind::LAYER);
        let loose = on_layer && is_shape(k);
        if !loose && !matches!(k, kind::PLUG_IN_OBJECT | kind::SYMBOL | kind::GROUP | kind::SYMBOL_DEFINITION) {
            continue;
        }
        let mut e = Map::new();
        e.insert("id".into(), json!(i));
        if loose {
            // a symbol tilted in 3D is stored as its loose shapes, like a shape drawn on the layer
            e.insert("kind".into(), json!("geometry"));
            e.insert("shape".into(), json!(crate::kinds::name(k)));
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
                e.insert("plugin".into(), json!(records::plug_in(raw, i)));
                if let Some(p) = shapes::plug_in_placement(r) {
                    e.insert("placement".into(), affine(&p));
                }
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
