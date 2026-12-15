//! Import worker: `vwx_import_worker <file>` reads one file and writes one JSON object to
//! standard output for a host application that runs it as a separate process:
//!
//! ```text
//! {"format": "vwx-entities", "version": 2,
//!  "info": {...}, "settings": {...}, "layers": [...], "classes": [...],
//!  "entities": [...], "definitions": [...]}
//! ```
//!
//! `entities` is [`vwx_read::entities`]; `info` to `classes` are the document of
//! [`vwx_read::open`] without its object list. Lengths are metres.
//!
//! `definitions` (since version 2): each symbol definition placed in the model, drawn on its
//! own in its own coordinates (Z up), once, whatever it holds included
//! ([`vwx_read::mesh::definitions`]):
//!
//! ```text
//! {"id": <definition record>, "name": "...", "color": "#rrggbb",
//!  "vertices": <n>, "triangles": <m>, "min": [x, y, z], "max": [x, y, z],
//!  "positions": "<base64: n x 3 little-endian f32>",
//!  "indices": "<base64: m x 3 little-endian u32>",
//!  "plan": [{"points": [x, y, x, y, ...], "closed": true, "fill": "#rrggbb" | null,
//!            "pen": "#rrggbb" | null}, ...]}
//! ```
//!
//! `name` is what the symbols' `definition_name` holds. `min`/`max` are absent without
//! triangles; `plan` is the definition's plan view (its 2D shapes).
//!
//! Exit codes: 0 done; 1 the file could not be read (message on standard error); 2 bad
//! arguments; 3 the reader failed unexpectedly (a panic, message on standard error); 4 the
//! host process went away (Unix: the worker does not outlive the process that started it).

use std::io::Write;
use std::process::ExitCode;

use serde_json::{json, Value};

/// Version of the output; raised when a field changes meaning or goes away.
const VERSION: u32 = 2;

fn output(path: &str) -> Result<Value, String> {
    let data = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let (doc, entities, forms) = vwx_read::open_for_import(&data).map_err(|e| format!("{path}: {e}"))?;
    let to = |v: Result<Value, serde_json::Error>| v.map_err(|e| e.to_string());
    Ok(json!({
        "format": "vwx-entities",
        "version": VERSION,
        "info": to(serde_json::to_value(&doc.info))?,
        "settings": to(serde_json::to_value(&doc.settings))?,
        "layers": to(serde_json::to_value(&doc.layers))?,
        "classes": to(serde_json::to_value(&doc.classes))?,
        "entities": Value::Array(entities),
        "definitions": Value::Array(forms.iter().map(definition).collect()),
    }))
}

/// A definition drawn on its own, as the output holds it.
fn definition(form: &vwx_read::mesh::DefinitionForm) -> Value {
    let hex = |c: [u8; 3]| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
    let mut out = json!({
        "id": form.record,
        "name": form.name,
        "color": hex(form.color),
        "vertices": form.positions.len() / 3,
        "triangles": form.indices.len() / 3,
        "positions": base64(&form.positions.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()),
        "indices": base64(&form.indices.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()),
        "plan": form.plan.iter().map(|s| json!({
            "points": s.points.iter().flat_map(|p| [p[0] as f32, p[1] as f32]).collect::<Vec<f32>>(),
            "closed": s.closed,
            "fill": s.fill.map(hex),
            "pen": s.pen.map(hex),
        })).collect::<Vec<Value>>(),
    });
    if let Some((lo, hi)) = bounds(&form.positions) {
        out["min"] = json!(lo);
        out["max"] = json!(hi);
    }
    out
}

/// The lowest and highest corner of points (x, y, z), none without points.
fn bounds(positions: &[f32]) -> Option<([f32; 3], [f32; 3])> {
    let mut points = positions.chunks_exact(3);
    let first = points.next()?;
    let (mut lo, mut hi) = ([first[0], first[1], first[2]], [first[0], first[1], first[2]]);
    for p in points {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    Some((lo, hi))
}

/// Standard base64 (RFC 4648, padded).
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for k in 0..4 {
            if k <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * k)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Ends the worker when the process that started it goes away (it is then adopted by
/// another), so a host that is killed leaves no worker behind.
#[cfg(unix)]
fn watch_parent() {
    let parent = std::os::unix::process::parent_id();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if std::os::unix::process::parent_id() != parent {
            std::process::exit(4);
        }
    });
}

#[cfg(not(unix))]
fn watch_parent() {}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [path] = args.as_slice() else {
        eprintln!("usage: vwx_import_worker <file>");
        return ExitCode::from(2);
    };
    watch_parent();
    // A panic in the reader is a bug or a file it does not expect: report it, never hang.
    std::panic::set_hook(Box::new(|info| eprintln!("error: the reader failed: {info}")));
    match std::panic::catch_unwind(|| output(path)) {
        Ok(Ok(value)) => {
            let mut out = std::io::BufWriter::new(std::io::stdout().lock());
            if serde_json::to_writer(&mut out, &value).and_then(|_| out.flush().map_err(serde_json::Error::io)).is_err() {
                return ExitCode::from(1);
            }
            ExitCode::SUCCESS
        }
        Ok(Err(e)) => {
            eprintln!("error: {e}");
            ExitCode::from(1)
        }
        Err(_) => ExitCode::from(3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_is_the_standard_one() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xff, 0xfe, 0x00, 0x01]), "//4AAQ==");
    }

    #[test]
    fn a_definition_carries_its_triangles_bounds_and_plan() {
        let form = vwx_read::mesh::DefinitionForm {
            record: 7,
            name: "Box".into(),
            positions: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 2.0, 0.5],
            indices: vec![0, 1, 2],
            color: [255, 0, 16],
            plan: vec![vwx_read::mesh::PlanShape { points: vec![[0.0, 0.0, 0.0], [1.0, 0.5, 0.0]], closed: false, fill: None, pen: Some([0, 0, 0]) }],
        };
        let v = definition(&form);
        assert_eq!(v["id"], 7);
        assert_eq!(v["name"], "Box");
        assert_eq!(v["color"], "#ff0010");
        assert_eq!((v["vertices"].as_u64(), v["triangles"].as_u64()), (Some(3), Some(1)));
        assert_eq!(v["min"], json!([0.0, 0.0, 0.0]));
        assert_eq!(v["max"], json!([1.0, 2.0, 0.5]));
        // 3 points x 3 floats x 4 bytes = 36 bytes = 48 characters
        assert_eq!(v["positions"].as_str().map(str::len), Some(48));
        assert_eq!(v["indices"], base64(&[0, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0]));
        assert_eq!(v["plan"][0]["points"], json!([0.0, 0.0, 1.0, 0.5]));
        assert_eq!(v["plan"][0]["fill"], Value::Null);
        assert_eq!(v["plan"][0]["pen"], "#000000");
    }
}
