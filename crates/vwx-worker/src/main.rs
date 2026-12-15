//! Import worker: `vwx_import_worker <file>` reads one file and writes one JSON object to
//! standard output for a host application that runs it as a separate process:
//!
//! ```text
//! {"format": "vwx-entities", "version": 3,
//!  "info": {...}, "settings": {...}, "layers": [...], "classes": [...],
//!  "entities": [...], "sheets": [...]}
//! ```
//!
//! `entities` is [`vwx_read::entities`]; `sheets` the sheet layers (see [`sheets`]); the rest
//! is the document of [`vwx_read::open`] without its object list. Lengths are metres.
//!
//! Exit codes: 0 done; 1 the file could not be read (message on standard error); 2 bad
//! arguments; 3 the reader failed unexpectedly (a panic, message on standard error); 4 the
//! host process went away (Unix: the worker does not outlive the process that started it).

use std::io::Write;
use std::process::ExitCode;

use serde_json::{json, Value};
use vwx_model::{Cell, Sheet, Worksheet};

/// Version of the output; raised when a field changes meaning or goes away.
const VERSION: u32 = 3;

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
/// replaced by the rows it computed; trailing empty rows left out.
fn grid(w: &Worksheet) -> Vec<Vec<String>> {
    let columns = w.columns.min(MAX_GRID_COLUMNS) as usize;
    let mut rows = Vec::new();
    for y in 1..=w.rows.min(MAX_GRID_ROWS) {
        match w.database_rows.iter().find(|d| d.row == y).filter(|d| !d.subrows.is_empty()) {
            Some(d) => rows.extend(d.subrows.iter().map(|s| row_of(s.iter(), columns))),
            None => rows.push(row_of(w.cells.iter().filter(|c| c.row == y), columns)),
        }
    }
    rows.truncate(MAX_GRID_ROWS as usize);
    while rows.last().is_some_and(|r| r.iter().all(String::is_empty)) {
        rows.pop();
    }
    rows
}

/// The sheet layers for the host: each with its paper, its viewports, the objects drawn on it
/// and the worksheets placed on it. Points are metres on paper, x right and y up, the centre of
/// the paper at the origin. An object is its line segments (`[x1, y1, x2, y2]` each) and its
/// texts; what a viewport keeps of the drawing it shows is left out (the host draws the model).
fn sheets(sheets: &[Sheet], worksheets: &[Worksheet]) -> Value {
    let mut out = Vec::new();
    for s in sheets {
        let (mut line, mut text) = (0usize, 0usize);
        let mut objects = Vec::new();
        for p in &s.pieces {
            let lines = s.lines.get(line..line + p.lines as usize).unwrap_or_default();
            let texts = s.texts.get(text..text + p.texts as usize).unwrap_or_default();
            line += p.lines as usize;
            text += p.texts as usize;
            if p.kind == "kept drawing" {
                continue;
            }
            objects.push(json!({
                "id": p.id,
                "kind": p.kind,
                "plugin": p.plugin,
                "viewport": p.viewport,
                "lines": lines.iter().map(|l| [l[0][0], l[0][1], l[1][0], l[1][1]]).collect::<Vec<_>>(),
                "texts": texts.iter().map(|t| json!({"text": t.text, "at": [t.at[0], t.at[1]], "width": t.width, "height": t.height, "size": t.size})).collect::<Vec<_>>(),
            }));
        }
        let placed: Vec<Value> = worksheets
            .iter()
            .flat_map(|w| w.placements.iter().filter(|p| p.layer_id == Some(s.id)).map(move |p| (w, p)))
            .map(|(w, p)| json!({"id": p.id, "name": w.name, "x": p.x, "y": p.y, "width": p.width, "height": p.height, "rows": grid(w)}))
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
    let (doc, entities) = vwx_read::open_with_entities(&data).map_err(|e| format!("{path}: {e}"))?;
    let (sheet_layers, worksheets) = vwx_read::sheets(&data).map_err(|e| format!("{path}: {e}"))?;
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
    }))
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
    use vwx_model::{DatabaseRow, Paper, SheetPiece, Text, Viewport, WorksheetPlacement};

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
            lines: vec![[[0.0, 0.0], [0.5, 0.0]], [[0.0, 0.0], [0.0, 0.5]], [[0.25, 0.25], [0.75, 0.25]], [[9.0, 9.0], [9.5, 9.0]]],
            texts: vec![Text { text: "Notes".into(), at: [0.01, 0.02, 0.0], width: 0.05, height: 0.01, size: 10.0, ..Text::default() }],
            viewports: vec![Viewport { id: 9, name: "1".into(), scale: 50.0, crop: vec![[0.0, 0.0], [0.1, 0.0], [0.0, 0.1]], ..Viewport::default() }],
            paper: Some(Paper { width: 0.42, height: 0.297, columns: 1, rows: 1 }),
            pieces: vec![
                piece(10, "line", None, None, 2, 0),
                piece(11, "text", None, None, 0, 1),
                piece(12, "plug-in object", Some("Drawing Label2"), Some(9), 1, 0),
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
        assert_eq!(objects.len(), 3, "the kept drawing is left out");
        assert_eq!(objects[0]["lines"], json!([[0.0, 0.0, 0.5, 0.0], [0.0, 0.0, 0.0, 0.5]]));
        assert_eq!(objects[1]["texts"][0]["text"], "Notes");
        assert_eq!(objects[2]["plugin"], "Drawing Label2");
        assert_eq!(objects[2]["viewport"], 9);
        assert_eq!(objects[2]["lines"], json!([[0.25, 0.25, 0.75, 0.25]]));
        // only the worksheet placed on this sheet
        let placed = s["worksheets"].as_array().unwrap();
        assert_eq!(placed.len(), 1);
        assert_eq!(placed[0]["name"], "Hookup");
        assert_eq!(placed[0]["rows"], json!([["Channel", "Unit"]]));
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
        assert_eq!(grid(&w), [vec!["Type", "Count"], vec!["Wash", "4"], vec!["Spot", ""]]);
    }
}
