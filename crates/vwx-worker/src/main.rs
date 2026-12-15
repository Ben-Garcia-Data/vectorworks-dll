//! Import worker: `vwx_import_worker <file>` reads one file and writes one JSON object to
//! standard output for a host application that runs it as a separate process:
//!
//! ```text
//! {"format": "vwx-entities", "version": 4,
//!  "info": {...}, "settings": {...}, "layers": [...], "classes": [...],
//!  "entities": [...], "definitions": [...], "sheets": [...]}
//! ```
//!
//! `entities` is [`vwx_read::entities`] (since version 4 with the `geometry` of loose shapes
//! and the `path` of pipes and soft goods); `info` to `classes` are the document of
//! [`vwx_read::open`] without its object list; `sheets` the sheet layers
//! (since version 3, see [`sheets`]), with `sheets_failed` true when reading them failed and
//! the model was read without them. Lengths are metres.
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
use vwx_model::{Cell, Sheet, Worksheet};

/// Version of the output; raised when a field changes meaning or goes away.
const VERSION: u32 = 4;

/// At most this many rows and columns of a placed worksheet are written.
const MAX_GRID_ROWS: u32 = 2000;
const MAX_GRID_COLUMNS: u32 = 256;

/// One row of a worksheet: the texts of `cells` by column, `columns` of them.
fn row_of<'a>(cells: impl Iterator<Item = &'a Cell>, columns: usize) -> Vec<String> {
    let mut row = vec![String::new(); columns];
    for c in cells {
        if let Some(slot) = (c.column as usize).checked_sub(1).and_then(|k| row.get_mut(k)) {
            slot.clone_from(&c.text);
        }
    }
    row
}

/// The cells of a worksheet as it shows them: one list of texts per row, a database row
/// replaced by the rows it computed; trailing empty rows and columns left out. True with them
/// when rows or columns past [`MAX_GRID_ROWS`] or [`MAX_GRID_COLUMNS`] were left out.
fn grid(w: &Worksheet) -> (Vec<Vec<String>>, bool) {
    let columns = w.columns.min(MAX_GRID_COLUMNS) as usize;
    let mut truncated = w.columns > MAX_GRID_COLUMNS;
    // the cells by row, once (a worksheet can hold many)
    let mut by_row: std::collections::HashMap<u32, Vec<&Cell>> = std::collections::HashMap::new();
    for c in &w.cells {
        by_row.entry(c.row).or_default().push(c);
    }
    let mut rows = Vec::new();
    for y in 1..=w.rows {
        if rows.len() >= MAX_GRID_ROWS as usize {
            truncated = true;
            break;
        }
        match w.database_rows.iter().find(|d| d.row == y).filter(|d| !d.subrows.is_empty()) {
            Some(d) => rows.extend(d.subrows.iter().map(|s| row_of(s.iter(), columns))),
            None => rows.push(row_of(by_row.get(&y).into_iter().flatten().copied(), columns)),
        }
    }
    if rows.len() > MAX_GRID_ROWS as usize {
        rows.truncate(MAX_GRID_ROWS as usize);
        truncated = true;
    }
    while rows.last().is_some_and(|r| r.iter().all(String::is_empty)) {
        rows.pop();
    }
    let used = rows.iter().map(|r| r.iter().rposition(|t| !t.is_empty()).map_or(0, |k| k + 1)).max().unwrap_or(0);
    for r in &mut rows {
        r.truncate(used);
    }
    (rows, truncated)
}

/// The sheet layers for the host: each with its paper, its viewports, the objects drawn on it
/// and the worksheets placed on it. Points are metres on paper, x right and y up, the centre of
/// the paper at the origin. An object is its line segments (`[x1, y1, x2, y2]` each) and its
/// texts; what a viewport keeps of the drawing it shows is left out (the host draws the model),
/// and so is what the image of a placed worksheet draws (the host rebuilds it as a table).
/// A fill is a closed outline (`[x, y, x, y, ...]`) and its colour; a text's `rotation` is
/// counterclockwise degrees. A worksheet has `truncated` when rows or columns were left out.
fn sheets(sheets: &[Sheet], worksheets: &[Worksheet]) -> Value {
    let hex = |c: [u8; 3]| format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
    let mut out = Vec::new();
    for s in sheets {
        let placed_here: Vec<(&Worksheet, &vwx_model::WorksheetPlacement)> =
            worksheets.iter().flat_map(|w| w.placements.iter().filter(|p| p.layer_id == Some(s.id)).map(move |p| (w, p))).collect();
        let (mut line, mut fill, mut text) = (0usize, 0usize, 0usize);
        let mut objects = Vec::new();
        for p in &s.pieces {
            let lines = s.lines.get(line..line + p.lines as usize).unwrap_or_default();
            let fills = s.fills.get(fill..fill + p.fills as usize).unwrap_or_default();
            let texts = s.texts.get(text..text + p.texts as usize).unwrap_or_default();
            line += p.lines as usize;
            fill += p.fills as usize;
            text += p.texts as usize;
            if p.kind == "kept drawing" || placed_here.iter().any(|(_, w)| w.id == p.id) {
                continue;
            }
            objects.push(json!({
                "id": p.id,
                "kind": p.kind,
                "plugin": p.plugin,
                "viewport": p.viewport,
                "lines": lines.iter().map(|l| [l[0][0], l[0][1], l[1][0], l[1][1]]).collect::<Vec<_>>(),
                "fills": fills.iter().map(|f| json!({"outline": f.outline.iter().flatten().collect::<Vec<_>>(), "color": hex(f.color)})).collect::<Vec<_>>(),
                "texts": texts.iter().map(|t| json!({"text": t.text, "at": [t.at[0], t.at[1]], "width": t.width, "height": t.height, "size": t.size, "rotation": t.rotation})).collect::<Vec<_>>(),
            }));
        }
        let placed: Vec<Value> = placed_here
            .iter()
            .map(|(w, p)| {
                let (rows, truncated) = grid(w);
                json!({"id": p.id, "name": w.name, "x": p.x, "y": p.y, "width": p.width, "height": p.height, "rows": rows, "truncated": truncated})
            })
            .collect();
        out.push(json!({
            "id": s.id,
            "number": s.number,
            "title": s.title,
            "paper": s.paper,
            "viewports": s.viewports,
            "objects": objects,
            "worksheets": placed,
        }));
    }
    Value::Array(out)
}

fn output(path: &str) -> Result<Value, String> {
    let data = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let read = vwx_read::open_for_import(&data).map_err(|e| format!("{path}: {e}"))?;
    let (doc, entities, forms) = (read.doc, read.entities, read.forms);
    // reading the sheets can fail on its own: the model is imported without them
    let sheets_failed = read.sheets.is_none();
    let (sheet_layers, worksheets) = read.sheets.unwrap_or_default();
    let to = |v: Result<Value, serde_json::Error>| v.map_err(|e| e.to_string());
    Ok(json!({
        "format": "vwx-entities",
        "version": VERSION,
        "info": to(serde_json::to_value(&doc.info))?,
        "settings": to(serde_json::to_value(&doc.settings))?,
        "layers": to(serde_json::to_value(&doc.layers))?,
        "classes": to(serde_json::to_value(&doc.classes))?,
        "entities": Value::Array(entities),
        "sheets": sheets(&sheet_layers, &worksheets),
        "sheets_failed": sheets_failed,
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
    use vwx_model::{DatabaseRow, Fill, Paper, SheetPiece, Text, Viewport, WorksheetPlacement};

    fn cell(row: u32, column: u32, text: &str) -> Cell {
        Cell { row, column, text: text.into(), ..Cell::default() }
    }

    #[test]
    fn a_sheet_lists_its_objects_and_leaves_the_kept_drawing_out() {
        let piece = |id: u64, kind: &str, plugin: Option<&str>, viewport: Option<u64>, lines: u32, texts: u32| SheetPiece {
            id,
            kind: kind.into(),
            plugin: plugin.map(str::to_string),
            viewport,
            lines,
            fills: 0,
            texts,
        };
        let sheet = Sheet {
            id: 7,
            number: "A1".into(),
            title: "Plans".into(),
            // (values f32 keeps exactly)
            lines: vec![[[0.0, 0.0], [0.5, 0.0]], [[0.0, 0.0], [0.0, 0.5]], [[0.25, 0.25], [0.75, 0.25]], [[1.0, 1.0], [1.5, 1.0]], [[9.0, 9.0], [9.5, 9.0]]],
            fills: vec![Fill { id: 10, outline: vec![[0.0, 0.0], [0.5, 0.0], [0.5, 0.5]], color: [255, 0, 16] }],
            texts: vec![Text { text: "Notes".into(), at: [0.01, 0.02, 0.0], width: 0.05, height: 0.01, size: 10.0, ..Text::default() }],
            viewports: vec![Viewport { id: 9, name: "1".into(), scale: 50.0, crop: vec![[0.0, 0.0], [0.1, 0.0], [0.0, 0.1]], ..Viewport::default() }],
            paper: Some(Paper { width: 0.42, height: 0.297, columns: 1, rows: 1 }),
            pieces: vec![
                SheetPiece { fills: 1, ..piece(10, "polygon", None, None, 2, 0) },
                piece(11, "text", None, None, 0, 1),
                piece(12, "plug-in object", Some("Drawing Label2"), Some(9), 1, 0),
                // the image of the worksheet placed here: rebuilt as a table, not drawn again
                piece(20, "worksheet image", None, None, 1, 0),
                piece(9, "kept drawing", None, Some(9), 1, 0),
            ],
            ..Sheet::default()
        };
        let worksheet = Worksheet {
            name: "Hookup".into(),
            rows: 2,
            columns: 2,
            cells: vec![cell(1, 1, "Channel"), cell(1, 2, "Unit")],
            placements: vec![
                WorksheetPlacement { id: 20, layer: "A1".into(), layer_id: Some(7), x: -0.1, y: 0.1, width: 0.05, height: 0.02 },
                WorksheetPlacement { id: 21, layer: "Other".into(), layer_id: Some(8), ..WorksheetPlacement::default() },
            ],
            ..Worksheet::default()
        };
        let out = sheets(&[sheet], &[worksheet]);
        let s = &out[0];
        assert_eq!((s["number"].as_str(), s["title"].as_str()), (Some("A1"), Some("Plans")));
        assert_eq!(s["paper"]["width"], 0.42);
        assert_eq!(s["viewports"][0]["id"], 9);
        assert_eq!(s["viewports"][0]["crop"].as_array().map(Vec::len), Some(3));
        let objects = s["objects"].as_array().unwrap();
        assert_eq!(objects.len(), 3, "the kept drawing and the worksheet image are left out");
        assert_eq!(objects[0]["lines"], json!([[0.0, 0.0, 0.5, 0.0], [0.0, 0.0, 0.0, 0.5]]));
        assert_eq!(objects[0]["fills"], json!([{"outline": [0.0, 0.0, 0.5, 0.0, 0.5, 0.5], "color": "#ff0010"}]));
        assert_eq!(objects[1]["texts"][0]["rotation"], 0.0);
        assert_eq!(objects[1]["texts"][0]["text"], "Notes");
        assert_eq!(objects[2]["plugin"], "Drawing Label2");
        assert_eq!(objects[2]["viewport"], 9);
        assert_eq!(objects[2]["lines"], json!([[0.25, 0.25, 0.75, 0.25]]));
        // only the worksheet placed on this sheet
        let placed = s["worksheets"].as_array().unwrap();
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0]["name"], "Hookup");
        assert_eq!(placed[0]["rows"], json!([["Channel", "Unit"]]));
        assert_eq!(placed[0]["truncated"], false);
    }

    #[test]
    fn a_worksheet_grid_shows_the_rows_a_database_row_computed() {
        let w = Worksheet {
            rows: 4,
            columns: 2,
            cells: vec![cell(1, 1, "Type"), cell(1, 2, "Count"), cell(2, 1, "=DATABASE"), cell(3, 2, "")],
            database_rows: vec![DatabaseRow { row: 2, criteria: None, subrows: vec![vec![cell(2, 1, "Wash"), cell(2, 2, "4")], vec![cell(2, 1, "Spot")]] }],
            ..Worksheet::default()
        };
        assert_eq!(grid(&w), (vec![vec!["Type".to_string(), "Count".into()], vec!["Wash".into(), "4".into()], vec!["Spot".into(), "".into()]], false));
    }

    #[test]
    fn a_worksheet_grid_leaves_out_empty_columns_and_says_when_it_was_cut() {
        // 40 columns of which only the first two hold text
        let w = Worksheet { rows: 2, columns: 40, cells: vec![cell(1, 1, "A"), cell(2, 2, "B"), cell(2, 30, "")], ..Worksheet::default() };
        assert_eq!(grid(&w), (vec![vec!["A".to_string(), "".into()], vec!["".into(), "B".into()]], false));
        // more rows than are written
        let w = Worksheet { rows: MAX_GRID_ROWS + 5, columns: 1, cells: (1..=MAX_GRID_ROWS + 5).map(|y| cell(y, 1, "x")).collect(), ..Worksheet::default() };
        let (rows, truncated) = grid(&w);
        assert_eq!((rows.len(), truncated), (MAX_GRID_ROWS as usize, true));
        // a database row that computes more rows than are written
        let many = vec![vec![cell(1, 1, "y")]; MAX_GRID_ROWS as usize + 1];
        let w = Worksheet { rows: 1, columns: 1, database_rows: vec![DatabaseRow { row: 1, criteria: None, subrows: many }], ..Worksheet::default() };
        let (rows, truncated) = grid(&w);
        assert_eq!((rows.len(), truncated), (MAX_GRID_ROWS as usize, true));
    }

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
