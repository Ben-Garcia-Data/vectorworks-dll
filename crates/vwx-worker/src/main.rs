//! Import worker: `vwx_import_worker <file>` reads one file and writes one JSON object to
//! standard output for a host application that runs it as a separate process:
//!
//! ```text
//! {"format": "vwx-entities", "version": 1,
//!  "info": {...}, "settings": {...}, "layers": [...], "classes": [...],
//!  "entities": [...]}
//! ```
//!
//! `entities` is [`vwx_read::entities`]; the rest is the document of [`vwx_read::open`]
//! without its object list. Lengths are metres.
//!
//! Exit codes: 0 done; 1 the file could not be read (message on standard error); 2 bad
//! arguments; 3 the reader failed unexpectedly (a panic, message on standard error); 4 the
//! host process went away (Unix: the worker does not outlive the process that started it).

use std::io::Write;
use std::process::ExitCode;

use serde_json::{json, Value};

/// Version of the output; raised when a field changes meaning or goes away.
const VERSION: u32 = 1;

fn output(path: &str) -> Result<Value, String> {
    let data = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let (doc, entities) = vwx_read::open_with_entities(&data).map_err(|e| format!("{path}: {e}"))?;
    let to = |v: Result<Value, serde_json::Error>| v.map_err(|e| e.to_string());
    Ok(json!({
        "format": "vwx-entities",
        "version": VERSION,
        "info": to(serde_json::to_value(&doc.info))?,
        "settings": to(serde_json::to_value(&doc.settings))?,
        "layers": to(serde_json::to_value(&doc.layers))?,
        "classes": to(serde_json::to_value(&doc.classes))?,
        "entities": Value::Array(entities),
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
