//! Reads a Vectorworks `.vwx` file (or `.sta` template) into the neutral model
//! ([`vwx_model::Document`]) and into meshes for a viewer ([`vwx_model::Scene`]).
//!
//! ```no_run
//! let bytes = std::fs::read("house.vwx")?;
//! let scene = vwx_read::read(&bytes)?;
//! for mesh in &scene.meshes {
//!     println!("{}: {} triangles", mesh.name, mesh.indices.len() / 3);
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! Everything works on bytes, so the reader also runs in the browser.
//!
//! **Status:** every object of a file is listed with its type, name, layer, class and parent
//! ([`open`]); [`read`] draws extrudes, 3D polygons, meshes, flat 2D shapes, placed symbols and
//! the solids kept as Parasolid bodies (walls, CSG solids, sweeps, multiple extrudes, NURBS
//! surfaces). See `docs/ARCHITECTURE.md` for what is open.

pub mod coverage;
pub mod dmdt;
pub mod docinfo;
pub mod entities;
pub mod kinds;
pub mod mesh;
pub mod objects;
pub mod palette;
pub mod plan;
pub mod raw;
pub mod records;
pub mod resources;
pub mod shapes;
pub mod styles;
pub mod textures;
pub mod tri;
pub mod worksheet;

pub use vwx_core::{Error, Result};
pub use vwx_model as model;
use vwx_model::{Class, Document, Info, Layer, Object, Scene};

use raw::{kind, Raw};

/// True when `data` starts like a Vectorworks file (also the old versions the reader refuses).
pub fn sniff(data: &[u8]) -> bool {
    vwx_core::Header::parse(data).is_some()
}

/// Facts about a file that need no decoding of its content.
pub fn info(data: &[u8]) -> Info {
    let header = vwx_core::Header::parse(data);
    Info { size: data.len() as u64, version: header.map(|h| h.product()), ..Info::default() }
}

fn unpack(data: &[u8]) -> Result<vwx_core::container::Unpacked> {
    if data.is_empty() {
        return Err(Error::NotVwx("the file is empty".into()));
    }
    vwx_core::container::unpack(data)
}

fn info_of(unpacked: &vwx_core::container::Unpacked, size: usize, objects: usize) -> Info {
    let header = &unpacked.header;
    Info {
        version: Some(header.product()),
        application: Some(format!("Vectorworks {}.{}.{} build {}", header.saved.major, header.saved.minor, header.saved.patch, header.build)),
        size: size as u64,
        objects,
    }
}

fn document(raw: &Raw, info: Info) -> Document {
    let mut doc = Document { info, ..Document::default() };
    for (i, r) in raw.records.iter().enumerate() {
        match r.kind() {
            kind::END | kind::USER_DATA => continue,
            kind::LAYER => doc.layers.push(Layer {
                id: i as u64,
                name: raw::layer_name(r.bytes).unwrap_or_default(),
                elevation: raw::layer_elevation(r.bytes) / 1000.0,
                visible: !raw::layer_hidden(r.bytes),
                sheet: raw::layer_is_sheet(r.bytes),
                ..Layer::default()
            }),
            kind::CLASS => doc.classes.push(Class { id: r.ref_id() as u64, name: raw.names.get(&r.ref_id()).cloned().unwrap_or_default(), visible: !raw::class_hidden(r.bytes), fill: None }),
            _ => {}
        }
        doc.objects.push(Object {
            id: i as u64,
            kind: match kinds::name(r.kind()) {
                "?" => format!("unknown:{}", r.kind()),
                name => name.to_string(),
            },
            name: match r.kind() {
                kind::LAYER => raw::layer_name(r.bytes),
                _ => raw.name(i).map(str::to_string),
            },
            layer: raw.layer_of(i).filter(|&l| l != i).map(|l| l as u64),
            class: (r.class_id() != 0).then_some(r.class_id() as u64),
            parent: raw.parents[i].map(|p| p as u64),
            fields: Vec::new(),
        });
    }
    doc.info.objects = doc.objects.len();
    styles::add_to(raw, &mut doc);
    doc.resources = resources::read(raw);
    doc
}

/// Reads a document: every object with its type, name, layer, class and parent.
pub fn open(data: &[u8]) -> Result<Document> {
    let unpacked = unpack(data)?;
    let raw = Raw::new(&unpacked)?;
    let mut doc = document(&raw, info_of(&unpacked, data.len(), 0));
    doc.settings = docinfo::settings(&unpacked, &raw);
    link_layers(&mut doc.layers, &doc.settings.stories);
    Ok(doc)
}

/// Every plug-in object, symbol instance and group with its placement, symbol and records
/// (see [`entities`]), drawn or not.
pub fn entities(data: &[u8]) -> Result<Vec<serde_json::Value>> {
    let unpacked = unpack(data)?;
    let raw = Raw::new(&unpacked)?;
    Ok(entities::entities(&raw))
}

/// Reads a document and its entities from one unpacking of the file: [`open`] and
/// [`entities`] together, for an importer that needs both.
pub fn open_with_entities(data: &[u8]) -> Result<(Document, Vec<serde_json::Value>)> {
    let unpacked = unpack(data)?;
    let raw = Raw::new(&unpacked)?;
    let mut doc = document(&raw, info_of(&unpacked, data.len(), 0));
    doc.settings = docinfo::settings(&unpacked, &raw);
    link_layers(&mut doc.layers, &doc.settings.stories);
    let entities = entities::entities(&raw);
    Ok((doc, entities))
}

/// What an importer needs from one unpacking of the file (see [`open_for_import`]).
pub struct ForImport {
    pub doc: Document,
    pub entities: Vec<serde_json::Value>,
    /// The symbol definitions placed in the model, each drawn on its own once.
    pub forms: Vec<mesh::DefinitionForm>,
    /// The sheet layers object by object (see [`vwx_model::Sheet::pieces`]) and the
    /// worksheets with where they are placed; `None` when reading them failed (a panic,
    /// caught), which leaves the rest of the import whole.
    pub sheets: Option<(Vec<vwx_model::Sheet>, Vec<vwx_model::Worksheet>)>,
}

/// What an importer needs from one unpacking of the file: [`open_with_entities`], the symbol
/// definitions placed in the model drawn on their own ([`mesh::definitions`] of
/// [`mesh::placed_definitions`]), so each is turned into the importer's form once, and the
/// sheet layers with the worksheets placed on them, without drawing the model.
pub fn open_for_import(data: &[u8]) -> Result<ForImport> {
    let unpacked = unpack(data)?;
    let raw = Raw::new(&unpacked)?;
    let mut doc = document(&raw, info_of(&unpacked, data.len(), 0));
    doc.settings = docinfo::settings(&unpacked, &raw);
    link_layers(&mut doc.layers, &doc.settings.stories);
    let entities = entities::entities(&raw);
    let forms = mesh::definitions(&raw, &mesh::placed_definitions(&raw));
    let sheets = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (mesh::sheets(&raw), worksheet::read(&raw)))).ok();
    Ok(ForImport { doc, entities, forms, sheets })
}

/// Gives each layer the story it belongs to: the story that has a level on it.
fn link_layers(layers: &mut [Layer], stories: &[vwx_model::Story]) {
    for layer in layers.iter_mut() {
        layer.story = stories.iter().find(|s| s.layers.contains(&layer.name)).map(|s| s.name.clone());
    }
}

/// Reads a document and makes the meshes a viewer draws.
pub fn read(data: &[u8]) -> Result<Scene> {
    let unpacked = unpack(data)?;
    let raw = Raw::new(&unpacked)?;
    let objects = raw.records.iter().filter(|r| !matches!(r.kind(), kind::END | kind::USER_DATA)).count();
    let mut scene = mesh::scene(&raw, info_of(&unpacked, data.len(), objects));
    scene.plans = plan::plans(&raw);
    let settings = docinfo::settings(&unpacked, &raw);
    scene.units = settings.units;
    scene.origin = settings.origin;
    scene.georeference = settings.georeference;
    scene.stories = settings.stories;
    scene.level_types = settings.level_types;
    scene.level_templates = settings.level_templates;
    scene.project = settings.project;
    scene.page = settings.page;
    scene.worksheets = worksheet::read(&raw);
    Ok(scene)
}

#[cfg(test)]
mod tests {
    #[test]
    fn empty_file_is_not_vectorworks() {
        assert!(matches!(super::read(&[]), Err(super::Error::NotVwx(_))));
    }

    #[test]
    fn info_names_the_version_and_old_files_are_refused() {
        let mut d = vec![0, 0, 8, 0x58, 0, 0, 0, 0, 0, 0, 0, 0x94, 0, 0x20];
        d.extend(b"VW14.0 VW14.0 VectorWorks");
        d.resize(0x94 + 0x858 + 64, 0);
        assert!(super::sniff(&d));
        assert_eq!(super::info(&d).version.as_deref(), Some("Vectorworks 2009"));
        let e = super::read(&d).unwrap_err().to_string();
        assert!(e.contains("Vectorworks 2009"), "{e}");
    }
}
