//! A file as records with their tree, and the document-wide tables: names, classes, layers.

use std::collections::HashMap;

use vwx_core::container::{self, Record, Unpacked};
use vwx_core::{le, Result};

/// Object types the reader names (scripting API numbering).
pub mod kind {
    pub const END: u8 = 0;
    pub const LINE: u8 = 2;
    pub const TEXT: u8 = 10;
    pub const RECTANGLE: u8 = 3;
    pub const OVAL: u8 = 4;
    pub const POLYGON: u8 = 5;
    pub const ARC: u8 = 6;
    pub const GROUP: u8 = 11;
    pub const ROUNDED_RECTANGLE: u8 = 13;
    pub const POLYLINE: u8 = 21;
    pub const SYMBOL: u8 = 15;
    pub const SYMBOL_DEFINITION: u8 = 16;
    pub const EXTRUDE: u8 = 24;
    pub const POLYGON_3D: u8 = 25;
    pub const LAYER: u8 = 31;
    pub const MESH: u8 = 40;
    pub const MESH_FACE: u8 = 41;
    /// The points Vectorworks worked out for a profile inside a 3D object.
    pub const PROFILE_GRID: u8 = 42;
    pub const VIEW: u8 = 43;
    pub const RECORD_FORMAT: u8 = 47;
    pub const RECORD: u8 = 48;
    pub const SAVED_VIEW: u8 = 49;
    pub const NAMES: u8 = 55;
    pub const USER_DATA: u8 = 76;
    pub const SWEEP: u8 = 34;
    pub const MULTIPLE_EXTRUDE: u8 = 38;
    pub const DIMENSION: u8 = 63;
    pub const WALL: u8 = 68;
    pub const CSG_SOLID: u8 = 84;
    pub const NURBS_CURVE: u8 = 111;
    pub const NURBS_SURFACE: u8 = 113;
    /// The cached solid body of its parent: wire frame and Parasolid data.
    pub const BODY: u8 = 114;
    /// The mesh of a primitive solid, a child of it.
    pub const POLY_MESH: u8 = 85;
    pub const PLUG_IN_OBJECT: u8 = 86;
    pub const CLASS: u8 = 94;
    pub const VIEWPORT: u8 = 122;
    /// A primitive solid: sphere, hemisphere, cone.
    pub const SOLID: u8 = 95;
    pub const LOCUS: u8 = 17;
    pub const LOCUS_3D: u8 = 9;
}

/// The records of a file with their tree.
pub struct Raw<'a> {
    pub records: Vec<Record<'a>>,
    pub parents: Vec<Option<usize>>,
    /// The children of each record, in file order.
    pub children: Vec<Vec<usize>>,
    /// Names by reference number (classes, symbol definitions, record formats, named objects).
    pub names: HashMap<u32, String>,
    /// The record of each reference number that a record carries.
    pub by_ref: HashMap<u32, usize>,
    /// The colours of the document.
    pub palette: crate::palette::Palette,
}

impl<'a> Raw<'a> {
    pub fn new(unpacked: &'a Unpacked) -> Result<Raw<'a>> {
        let records = container::records(&unpacked.body)?;
        let parents = container::parents(&records);
        let mut children = vec![Vec::new(); records.len()];
        let mut by_ref = HashMap::new();
        let mut names = HashMap::new();
        let mut palette = None;
        for (i, r) in records.iter().enumerate() {
            if let Some(p) = parents[i] {
                children[p].push(i);
            }
            match r.kind() {
                kind::NAMES => names.extend(name_list(r.bytes)),
                kind::USER_DATA => {
                    // the palette is user data of the document itself
                    if palette.is_none() && parents[i].is_none() {
                        palette = crate::dmdt::Data::parse(r).filter(|d| &d.key == b"DCDN").and_then(|d| crate::palette::Palette::from_data(&d));
                    }
                }
                kind::END => {}
                _ if r.ref_id() != 0 => {
                    by_ref.entry(r.ref_id()).or_insert(i);
                }
                _ => {}
            }
        }
        Ok(Raw { records, parents, children, names, by_ref, palette: palette.unwrap_or_default() })
    }

    /// The layer a record is on: its nearest ancestor that is a layer.
    pub fn layer_of(&self, mut i: usize) -> Option<usize> {
        loop {
            if self.records[i].kind() == kind::LAYER {
                return Some(i);
            }
            i = self.parents[i]?;
        }
    }

    /// The name of the object of a record, when it has one.
    pub fn name(&self, i: usize) -> Option<&str> {
        let r = &self.records[i];
        match r.kind() {
            kind::LAYER => None,
            _ => self.names.get(&r.ref_id()).map(String::as_str),
        }
    }
}

/// The name list (type 55): a 12-byte head with the number of entries as its third `u32`, then
/// entries of `u32` reference number, `u32` length in bytes and that many bytes of UTF-16LE.
/// (A list may start with an entry for number 0 without a name, as those of new documents do.)
fn name_list(record: &[u8]) -> Vec<(u32, String)> {
    let mut out = Vec::new();
    let count = le::u32(record, container::RECORD_HEADER + 8).unwrap_or(0);
    let mut at = container::RECORD_HEADER + 12;
    for _ in 0..count {
        let (Some(id), Some(len)) = (le::u32(record, at), le::u32(record, at + 4)) else { break };
        let Some(text) = record.get(at + 8..at + 8 + len as usize) else {
            break;
        };
        out.push((id, utf16(text)));
        at += 8 + len as usize;
    }
    out
}

pub fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    String::from_utf16_lossy(&units)
}

/// The texts of a layer record (type 31): each a `u32` length in bytes and UTF-16LE, its name,
/// its title (a sheet layer: `001`, `House plans`) and the level it belongs to (a design layer:
/// `Top of Slab`). They close the record, but where they start moves with the version that saved
/// the file (0x28e by 2020, 0x292 by 2021-2024, 0x2a4 by 2025, 0x2a2 by 2026), so they are found
/// as the run of two to four texts, the first a non-empty name, that ends exactly at the end of
/// the record. The fixed fields before them move with them (see [`layer_texts_at`]).
pub fn layer_texts(record: &[u8]) -> Vec<String> {
    layer_texts_at(record).map(|(_, t)| t).unwrap_or_default()
}

/// The texts of a layer record (see [`layer_texts`]) and the offset they start at.
pub fn layer_texts_at(record: &[u8]) -> Option<(usize, Vec<String>)> {
    fn run(record: &[u8], start: usize) -> Option<Vec<String>> {
        let mut out = Vec::new();
        let mut at = start;
        while at < record.len() && out.len() < 4 {
            let len = le::u32(record, at).map(|l| l as usize).filter(|l| l.is_multiple_of(2) && *l <= 2048)?;
            let text = record.get(at + 4..at + 4 + len)?;
            out.push(utf16(text));
            at += 4 + len;
        }
        let named = out.first().is_some_and(|n| !n.is_empty() && !n.chars().any(char::is_control));
        (at == record.len() && out.len() >= 2 && named).then_some(out)
    }
    (0x280..=0x2c0).step_by(2).find_map(|start| run(record, start).map(|t| (start, t)))
}

/// How far the fixed fields of a layer record sit from where they are in a file saved by 2026
/// (texts at 0x2a2), the layout the offsets below are given in.
fn layer_shift(record: &[u8]) -> isize {
    layer_texts_at(record).map_or(0, |(start, _)| start as isize - 0x2a2)
}

fn layer_at(record: &[u8], at_2026: usize) -> Option<usize> {
    usize::try_from(at_2026 as isize + layer_shift(record)).ok()
}

/// The name of a layer (see [`layer_texts`]); its elevation is an `f64` at 0x20e (2026 layout).
pub fn layer_name(record: &[u8]) -> Option<String> {
    layer_texts(record).into_iter().next()
}

/// True for a class (type 94) that is set invisible: the byte at 0xb6 is 0 for a visible class,
/// 0xff for an invisible one and 2 for a greyed one (samples 130, 131, 132), the values the
/// scripting interface gives for the visibility of a class (0, -1, 2).
pub fn class_hidden(record: &[u8]) -> bool {
    record.get(0x19) == Some(&kind::CLASS) && record.get(0xb6) == Some(&0xff)
}

/// True for a sheet layer (a drawing sheet with viewports) rather than a design layer: the byte
/// at 0x24c of a layer record (2026 layout, see [`layer_texts`]) is 1 for a design layer and 2 for a sheet layer (the five sheets
/// of `Residential New Construction.sta`; the numbers the scripting interface gives).
pub fn layer_is_sheet(record: &[u8]) -> bool {
    layer_at(record, 0x24c).and_then(|at| record.get(at)) == Some(&2)
}

/// The paper of a sheet layer: `u16` pages across and down at 0x252 and 0x254 (2026 layout, see
/// [`layer_texts`]), then the width and the height of its drawing area in inches, `f64` at 0x256
/// and 0x25e. That size is the whole sheet (what it is printed and exported at), not one page:
/// the pages are those of its printer it takes, rounded up. Returned: width and height in
/// millimetres, pages across and down; `None` for a design layer (zeros there).
///
/// Checked in files saved by 2019 to 2025, where the fields move with the texts as the sheet flag
/// does: sheets named A0 to A4 hold the sizes of those papers, two sheets exported as PDF have
/// the page size of their PDF (A2 and A4 landscape), and a sheet of 594 by 420 mm on a printer
/// of 7.93 by 11.33 inches takes 3 by 2 pages. No sheet saved by 2026 was at hand: 0x252 there
/// is where the bytes around it (the flag at 0x24c) put it.
pub fn sheet_paper(record: &[u8]) -> Option<(f64, f64, u16, u16)> {
    let at = layer_at(record, 0x252)?;
    let (across, down) = (le::u16(record, at)?, le::u16(record, at + 2)?);
    let inches = |at| le::f64(record, at).filter(|v| v.is_finite() && *v > 0.0 && *v < 10_000.0);
    let (width, height) = (inches(at + 4)?, inches(at + 12)?);
    (across > 0 && down > 0).then_some((width * 25.4, height * 25.4, across, down))
}

/// True for a layer Vectorworks keeps for itself: named `__NNA_PrivateLayer` (32 of them in a
/// garden design of 2027, holding the 3D symbols and images plug-in objects such as plants
/// draw with). Vectorworks lists none of them among the layers of the document and draws none.
pub fn layer_is_private(record: &[u8]) -> bool {
    layer_name(record).is_some_and(|n| n.starts_with("__NNA_"))
}

/// True for a design layer that is drawn: a layer record that is no sheet layer and not
/// private.
pub fn is_design_layer(r: &vwx_core::container::Record) -> bool {
    r.kind() == kind::LAYER && !layer_is_sheet(r.bytes) && !layer_is_private(r.bytes)
}

/// True for a layer that is set invisible: the `i16` at 0xd8 of a layer record is 0 for a
/// visible layer, -1 for an invisible one and 2 for a greyed one (samples 150, 151, 152).
pub fn layer_hidden(record: &[u8]) -> bool {
    le::u16(record, 0xd8) == Some(0xffff)
}

/// The elevation of a layer, in millimetres. Where it is kept depends on the saving version and
/// does not move with the texts by the same amount: 0x1fc when the texts start at 0x292 (2021 to
/// 2024), 0x20e when they start at 0x2a2 (2026). For a layout not checked yet it is 0.
pub fn layer_elevation(record: &[u8]) -> f64 {
    let at = match layer_texts_at(record).map(|(start, _)| start) {
        Some(0x292) => 0x1fc,
        Some(0x2a2) | None => 0x20e,
        Some(_) => return 0.0,
    };
    le::f64(record, at).filter(|z| z.is_finite() && (z.abs() < 1e9) && (*z == 0.0 || z.abs() > 1e-6)).unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A layer record whose name and title start at `texts` (0x292 by 2021-2024, 0x2a2 by 2026),
    /// with `fields` written at offsets of the 2026 layout.
    fn layer(texts: usize, fields: &[(usize, &[u8])]) -> Vec<u8> {
        let mut r = vec![0u8; texts];
        r[0x19] = kind::LAYER;
        let shift = 0x2a2 - texts;
        for (at, bytes) in fields {
            r[at - shift..at - shift + bytes.len()].copy_from_slice(bytes);
        }
        for text in ["A2", ""] {
            let units: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            r.extend((units.len() as u32).to_le_bytes());
            r.extend(units);
        }
        r
    }

    #[test]
    fn the_paper_of_a_sheet_moves_with_its_texts() {
        // a sheet of 594 x 420 mm taking 3 x 2 pages of its printer, as one saved by 2024
        let (width, height) = ((594.0f64 / 25.4).to_le_bytes(), (420.0f64 / 25.4).to_le_bytes());
        let fields: [(usize, &[u8]); 4] = [(0x24c, &[2u8][..]), (0x252, &[3u8, 0, 2, 0][..]), (0x256, &width[..]), (0x25e, &height[..])];
        for texts in [0x292, 0x2a2] {
            let r = layer(texts, &fields);
            assert!(layer_is_sheet(&r), "texts at {texts:#x}");
            let (w, h, across, down) = sheet_paper(&r).unwrap();
            assert!((w - 594.0).abs() < 1e-9 && (h - 420.0).abs() < 1e-9 && (across, down) == (3, 2), "texts at {texts:#x}");
        }
        // a design layer keeps zeros there
        assert_eq!(sheet_paper(&layer(0x292, &[(0x24c, &[1u8][..])])), None);
    }
}
