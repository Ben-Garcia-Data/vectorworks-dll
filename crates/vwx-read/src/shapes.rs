//! The geometry in the payload of drawn objects (`docs/FORMAT.md` § Objects).
//!
//! Lengths are millimetres. 2D points are stored as (y, x) and returned here as [x, y]; 3D
//! points are stored and returned as (x, y, z).

use vwx_core::container::Record;
use vwx_core::le;

use crate::raw::kind;

pub type P2 = [f64; 2];
pub type P3 = [f64; 3];

/// Segments a full circle is drawn with.
const CIRCLE_SEGMENTS: usize = 48;
/// Segments a Bezier piece of a polyline is drawn with.
const BEZIER_SEGMENTS: usize = 12;

/// A placement: `world = x·rows[0] + y·rows[1] + z·rows[2] + offset`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine {
    pub rows: [P3; 3],
    pub offset: P3,
}

impl Affine {
    pub const IDENTITY: Affine = Affine { rows: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], offset: [0.0; 3] };

    pub fn translation(offset: P3) -> Affine {
        Affine { offset, ..Affine::IDENTITY }
    }

    fn linear(&self, p: P3) -> P3 {
        std::array::from_fn(|k| p[0] * self.rows[0][k] + p[1] * self.rows[1][k] + p[2] * self.rows[2][k])
    }

    /// The direction `d` placed (without the offset).
    pub fn direction(&self, d: P3) -> P3 {
        self.linear(d)
    }

    pub fn apply(&self, p: P3) -> P3 {
        let q = self.linear(p);
        [q[0] + self.offset[0], q[1] + self.offset[1], q[2] + self.offset[2]]
    }

    /// This placement, then `outer`.
    pub fn then(&self, outer: &Affine) -> Affine {
        Affine { rows: self.rows.map(|r| outer.linear(r)), offset: outer.apply(self.offset) }
    }

    /// True when the matrix is a rotation, possibly mirrored: rows of unit length at right
    /// angles (what an unscaled placement holds; bytes at the wrong place almost never are).
    pub fn is_rotation(&self) -> bool {
        let dot = |a: P3, b: P3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let [a, b, c] = self.rows;
        let near = |v: f64, w: f64| (v - w).abs() < 1e-6;
        near(dot(a, a), 1.0) && near(dot(b, b), 1.0) && near(dot(c, c), 1.0) && near(dot(a, b), 0.0) && near(dot(a, c), 0.0) && near(dot(b, c), 0.0)
    }

    /// True when the placement mirrors (turns a counter-clockwise outline clockwise).
    pub fn mirrors(&self) -> bool {
        let [a, b, c] = self.rows;
        a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0]) < 0.0
    }
}

/// A finite `f64` at `at`.
fn real(r: &Record, at: usize) -> Option<f64> {
    le::f64(r.bytes, at).filter(|v| v.is_finite())
}

/// A 2D point stored as (y, x) at `at`.
fn yx(r: &Record, at: usize) -> Option<P2> {
    Some([real(r, at + 8)?, real(r, at)?])
}

fn xyz(r: &Record, at: usize) -> Option<P3> {
    Some([real(r, at)?, real(r, at + 8)?, real(r, at + 16)?])
}

/// Rows of a 3×3 matrix and the offset after it, at `at`.
fn placement(r: &Record, at: usize) -> Option<Affine> {
    Some(Affine { rows: [xyz(r, at)?, xyz(r, at + 24)?, xyz(r, at + 48)?], offset: xyz(r, at + 72)? })
}

/// Where a plug-in object (type 86: a door, a window, a column, a label) is put: what it holds
/// is drawn in its own coordinates, placed by the matrix at 0xf0 and the offset at 0x138. (Of
/// the 40 such objects with extrudes in `Residential New Construction.sta` the extrudes of 38
/// lie inside the box of their object once placed so, and those of 9 without.)
///
/// Files saved by Vectorworks 2020 and 2021 (plug-in records of 356 and 360 bytes) keep the
/// same placement 4 bytes earlier, at 0xec and 0x134: the place whose matrix is a rotation is
/// taken.
pub fn plug_in_placement(r: &Record) -> Option<Affine> {
    [0xf0, 0xec].into_iter().filter_map(|at| placement(r, at)).find(Affine::is_rotation).or_else(|| placement(r, 0xf0))
}

/// A viewport (type 122) as it lies on its sheet layer.
#[derive(Debug, Clone, PartialEq)]
pub struct Viewport {
    /// The box it takes on the sheet: its lower left and upper right corner (millimetres).
    pub min: P2,
    pub max: P2,
    /// 1 : `scale`.
    pub scale: f64,
    /// Where the origin of the model lies on the sheet (millimetres).
    pub origin: P2,
    /// Right on the sheet, up on the sheet and towards the eye, as directions in the model.
    pub axes: [P3; 3],
    /// What it says of layers and of classes: the reference number of each it names with its
    /// visibility there (0 visible, -1 invisible, 2 greyed).
    pub layers: Vec<(u32, i16)>,
    pub classes: Vec<(u32, i16)>,
    /// True when its list of layers was read whole: both counts there, not zero layers, and
    /// every entry read. Otherwise `layers` says nothing of what it hides.
    pub layers_read: bool,
}

/// Where the fields of a viewport record lie: they move with the version that saved the file,
/// and not all by the same amount.
struct ViewportLayout {
    /// The box on the sheet: top, left, bottom, right.
    bounds: usize,
    /// The offset of the placement: where the origin of the model lies.
    origin: usize,
    /// Nine `f64`: where the x, y and z of the model point in the view.
    axes: usize,
    scale: usize,
    /// The counts of layers and of classes, after which the record ends with 8 bytes for each.
    counts: usize,
}

/// The layouts of the viewport record by the version that saved it, newest first (see
/// `docs/FORMAT.md` § Viewports): 2026, 2025, 2024, 2021-2022, 2020, 2019 (no file of 2018 or
/// 2023 with a viewport was at hand). A record takes the layout whose counts are followed by
/// exactly as many entries as the record has bytes left.
static VIEWPORT_LAYOUTS: [ViewportLayout; 6] = [
    ViewportLayout { bounds: 0x68, origin: 0xd4, axes: 0x23e, scale: 0x2e4, counts: 0x356 },
    ViewportLayout { bounds: 0x68, origin: 0xd4, axes: 0x238, scale: 0x2de, counts: 0x350 },
    ViewportLayout { bounds: 0x68, origin: 0xd4, axes: 0x238, scale: 0x2cc, counts: 0x33e },
    ViewportLayout { bounds: 0x68, origin: 0xd4, axes: 0x238, scale: 0x2cc, counts: 0x33a },
    ViewportLayout { bounds: 0x68, origin: 0xd0, axes: 0x234, scale: 0x2c8, counts: 0x336 },
    ViewportLayout { bounds: 0x60, origin: 0xc8, axes: 0x22c, scale: 0x2c0, counts: 0x32e },
];

/// The layout of a viewport record: the one whose list of layers and classes ends the record
/// exactly and whose axes are square (the entries of a list can pass for the counts of another
/// layout); otherwise that of 2026.
fn viewport_layout(r: &Record) -> &'static ViewportLayout {
    let ends_at = |l: &&ViewportLayout| {
        let (layers, classes) = (le::u16(r.bytes, l.counts), le::u16(r.bytes, l.counts + 2));
        layers.zip(classes).is_some_and(|(a, b)| l.counts + 4 + 8 * (a as usize + b as usize) == r.bytes.len())
    };
    let square = |l: &&ViewportLayout| placement(r, l.axes).is_some_and(|p| axes_of(&p).is_some());
    let mut ending = VIEWPORT_LAYOUTS.iter().filter(ends_at);
    ending.clone().find(square).or_else(|| ending.next()).unwrap_or(&VIEWPORT_LAYOUTS[0])
}

/// The axes of a view from the rows of its matrix: its columns (what right, up and towards the
/// eye are in the model), when they are of length 1 and square to each other.
fn axes_of(p: &Affine) -> Option<[P3; 3]> {
    let m = p.rows;
    let axes = [0, 1, 2].map(|k| [m[0][k], m[1][k], m[2][k]]);
    let dot = |a: P3, b: P3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let square = (0..3).all(|i| (dot(axes[i], axes[i]) - 1.0).abs() < 1e-6 && dot(axes[i], axes[(i + 1) % 3]).abs() < 1e-6);
    square.then_some(axes)
}

/// A viewport (type 122): the box it takes on its sheet (top, left, bottom, right); a placement
/// whose offset is where the origin of the model lies, in the millimetres of the model; nine
/// `f64`, where the x, y and z of the model point in the view (x right, y up, z towards the
/// eye); the scale as an `f64`. In a file saved by 2026: the box at 0x68, the offset at 0xd4,
/// the axes at 0x23e and the scale at 0x2e4 (pair 200/201: 50 and 100; views 203, 204; the eight
/// viewports of `Residential New Construction.sta`, all 1 : 50, whose two plans have the origin
/// of the model at the same x on their sheet). Older versions keep them elsewhere (see
/// `VIEWPORT_LAYOUTS`).
///
/// The record ends with what the viewport shows: `u16` counts of layers and of classes (0x356 and
/// 0x358 in 2026), then 8 bytes for each, the layers first: `u32` reference number, `i16`
/// visibility (0 visible, -1 invisible, 2 greyed), a `u16` (pairs 240 to 245). A viewport shows
/// the layers it names as visible only: a new one names none.
pub fn viewport(r: &Record) -> Option<Viewport> {
    let l = viewport_layout(r);
    let b = l.bounds;
    let (top, left, bottom, right) = (real(r, b)?, real(r, b + 8)?, real(r, b + 16)?, real(r, b + 24)?);
    // a viewport that was never drawn has a box without a size
    if [top, left, bottom, right].iter().any(|v| v.abs() > 1e7) || right <= left || top <= bottom {
        return None;
    }
    let scale = real(r, l.scale).filter(|s| *s > 0.0).unwrap_or(1.0);
    let at = xyz(r, l.origin)?;
    let axes = axes_of(&placement(r, l.axes)?)?;
    let counts = le::u16(r.bytes, l.counts).zip(le::u16(r.bytes, l.counts + 2));
    let (layer_count, class_count) = counts.map_or((0, 0), |(a, b)| (a as usize, b as usize));
    let entry = |k: usize| Some((le::u32(r.bytes, l.counts + 4 + 8 * k)?, le::u16(r.bytes, l.counts + 8 + 8 * k)? as i16));
    let layers: Vec<(u32, i16)> = (0..layer_count).map_while(entry).collect();
    let classes: Vec<(u32, i16)> = (layer_count..layer_count + class_count).map_while(entry).collect();
    // a viewport shows some layer: no layers named is a list that was not read
    let layers_read = counts.is_some() && layer_count > 0 && layers.len() == layer_count;
    Some(Viewport { min: [left, bottom], max: [right, top], scale, origin: [at[0] / scale, at[1] / scale], axes, layers, classes, layers_read })
}

/// The way a view looks at the model (type 43, a child of a saved view or of a layer): at 0x9c
/// nine `f64`, the directions in the document of right on the screen, up on the screen and
/// towards the eye (sample 140: a view set to 60 and 45 degrees). Returned: right, up, towards
/// the eye.
pub fn view_axes(r: &Record) -> Option<[P3; 3]> {
    let axes = placement(r, 0x9c)?.rows;
    // three directions square to each other, or it is not a view
    let dot = |a: P3, b: P3| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let square = (0..3).all(|i| (dot(axes[i], axes[i]) - 1.0).abs() < 1e-6 && dot(axes[i], axes[(i + 1) % 3]).abs() < 1e-6);
    square.then_some(axes)
}

/// The ends of a line (type 2): (y1, x1, y2, x2) at 0x68.
pub fn line(r: &Record) -> Option<[P2; 2]> {
    Some([yx(r, 0x68)?, yx(r, 0x78)?])
}

/// The corners of a rectangle or the frame of an oval (types 3 and 4): origin (y, x) at 0x8c,
/// direction (y, x) at 0x9c, width along the direction at 0xac, height to its left at 0xb4.
pub fn frame(r: &Record) -> Option<(P2, P2, f64, f64)> {
    Some((yx(r, 0x8c)?, yx(r, 0x9c)?, real(r, 0xac)?, real(r, 0xb4)?))
}

/// A vertex of a polyline: where it is, what kind it is (0 a corner, 1 the control point of a
/// Bezier curve, 3 a corner rounded by an arc; 2, a point a cubic curve goes through, is drawn
/// as a corner) and the radius of its arc (0: as large as fits).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vertex {
    pub at: P2,
    pub kind: u8,
    pub radius: f64,
    /// True when the side from this vertex to the next is drawn. A polyline with a hole runs
    /// to the hole and back along sides that are not.
    pub visible: bool,
}

/// The vertices of a polyline (type 21): `u16` count at 0x8e, then 36 bytes each from 0x90:
/// the point (y, x), a `u32` whose first byte is 0x80 when the side to the next vertex is
/// drawn and whose second byte is the kind, the radius, 8 bytes.
pub fn polyline(r: &Record) -> Option<Vec<Vertex>> {
    let count = le::u16(r.bytes, 0x8e)? as usize;
    (0..count)
        .map(|k| {
            let at = 0x90 + 36 * k;
            // (a vertex that is no curve may keep no radius: not a number)
            let radius = le::f64(r.bytes, at + 20).map(|v| if v.is_finite() { v } else { 0.0 })?;
            Some(Vertex { at: yx(r, at)?, kind: *r.bytes.get(at + 17)?, radius, visible: r.bytes.get(at + 16)? & 0x80 != 0 })
        })
        .collect()
}

/// The points a polyline is drawn with at each of its vertices: the vertex itself, or the
/// curve there.
///
/// A curve at a vertex runs between its two neighbours: from and to a neighbour that is a
/// corner, and half way to a neighbour that is a curve itself. A Bezier vertex is the control
/// point of a quadratic curve between those two points; an arc vertex is rounded by a circle
/// that touches both sides (sample 113: Vectorworks' own points of such a profile).
fn polyline_parts(vertices: &[Vertex]) -> Vec<Vec<P2>> {
    const BEZIER: u8 = 1;
    const ARC: u8 = 3;
    let n = vertices.len();
    let mut parts: Vec<Vec<P2>> = Vec::new();
    for i in 0..n {
        let mut out: Vec<P2> = Vec::new();
        let (previous, v, next) = (vertices[(i + n - 1) % n], vertices[i], vertices[(i + 1) % n]);
        let towards = |other: Vertex| if matches!(other.kind, BEZIER | ARC) { [(v.at[0] + other.at[0]) / 2.0, (v.at[1] + other.at[1]) / 2.0] } else { other.at };
        let (a, b) = (towards(previous), towards(next));
        match v.kind {
            BEZIER => out.extend((0..=BEZIER_SEGMENTS).map(|k| {
                let t = k as f64 / BEZIER_SEGMENTS as f64;
                let (wa, wv, wb) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t);
                [wa * a[0] + wv * v.at[0] + wb * b[0], wa * a[1] + wv * v.at[1] + wb * b[1]]
            })),
            ARC => {
                let (da, db) = ([a[0] - v.at[0], a[1] - v.at[1]], [b[0] - v.at[0], b[1] - v.at[1]]);
                let (la, lb) = (da[0].hypot(da[1]), db[0].hypot(db[1]));
                let cos = if la > 0.0 && lb > 0.0 { ((da[0] * db[0] + da[1] * db[1]) / (la * lb)).clamp(-1.0, 1.0) } else { 1.0 };
                // half the angle between the two sides; no arc in a corner that is no corner
                let half = cos.acos() / 2.0;
                if half < 1e-6 || half > std::f64::consts::FRAC_PI_2 - 1e-6 {
                    parts.push(vec![v.at]);
                    continue;
                }
                // the arc touches the sides at `reach` from the corner
                let fits = la.min(lb);
                let reach = if v.radius > 0.0 { (v.radius / half.tan()).min(fits) } else { fits };
                let (ua, ub) = ([da[0] / la, da[1] / la], [db[0] / lb, db[1] / lb]);
                let (from, to) = ([v.at[0] + ua[0] * reach, v.at[1] + ua[1] * reach], [v.at[0] + ub[0] * reach, v.at[1] + ub[1] * reach]);
                let bisector = [ua[0] + ub[0], ua[1] + ub[1]];
                let scale = reach / half.cos() / bisector[0].hypot(bisector[1]);
                let centre = [v.at[0] + bisector[0] * scale, v.at[1] + bisector[1] * scale];
                let (start, end) = ((from[1] - centre[1]).atan2(from[0] - centre[0]), (to[1] - centre[1]).atan2(to[0] - centre[0]));
                // the short way round
                let turn = (end - start + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
                let radius = reach * half.tan();
                let steps = ((turn.abs() / std::f64::consts::TAU * CIRCLE_SEGMENTS as f64).ceil() as usize).max(1);
                out.push(from);
                out.extend((1..steps).map(|k| {
                    let angle = start + turn * k as f64 / steps as f64;
                    [centre[0] + radius * angle.cos(), centre[1] + radius * angle.sin()]
                }));
                out.push(to);
            }
            _ => out.push(v.at),
        }
        parts.push(out);
    }
    parts
}

/// The closed outline through the vertices of a polyline, curves stepped.
pub fn polyline_outline(vertices: &[Vertex]) -> Vec<P2> {
    let mut out: Vec<P2> = polyline_parts(vertices).into_iter().flatten().collect();
    let near = |p: &P2, q: &P2| (p[0] - q[0]).abs() < 1e-9 && (p[1] - q[1]).abs() < 1e-9;
    out.dedup_by(|p, q| near(p, q));
    while out.len() > 1 && near(&out[0], &out[out.len() - 1]) {
        out.pop();
    }
    out
}

/// The line segments a polyline is drawn with: its sides that are drawn, curves stepped, and
/// with `closed` the side from its last vertex back to its first.
pub fn polyline_segments(vertices: &[Vertex], closed: bool) -> Vec<[P2; 2]> {
    let parts = polyline_parts(vertices);
    let n = parts.len();
    let mut out = Vec::new();
    for i in 0..n {
        let before = vertices[(i + n - 1) % n].visible;
        // the curve at a vertex belongs to the two sides it rounds
        if before && vertices[i].visible {
            out.extend(parts[i].windows(2).map(|w| [w[0], w[1]]));
        }
        // the straight piece on to the next vertex
        if vertices[i].visible && (i + 1 < n || closed) {
            if let (Some(from), Some(to)) = (parts[i].last(), parts[(i + 1) % n].first()) {
                out.push([*from, *to]);
            }
        }
    }
    out.retain(|[a, b]| (a[0] - b[0]).abs() > 1e-9 || (a[1] - b[1]).abs() > 1e-9);
    out
}

/// The closed outline of a 2D object, counter-clockwise or clockwise as drawn: a rectangle, an
/// oval, a polygon or polyline of three or more points, a full circle. `None` for anything else.
pub fn outline(r: &Record) -> Option<Vec<P2>> {
    match r.kind() {
        kind::POLYLINE => Some(polyline_outline(&polyline(r)?)).filter(|p| p.len() >= 3),
        kind::ROUNDED_RECTANGLE => {
            // a rectangle, and the width and height of the ellipse its corners are quarters
            // of at 0xbc and 0xc4
            let (o, d, w, h) = frame(r)?;
            let n = [-d[1], d[0]];
            let (rx, ry) = ((real(r, 0xbc)? / 2.0).clamp(0.0, w.abs() / 2.0), (real(r, 0xc4)? / 2.0).clamp(0.0, h.abs() / 2.0));
            let (su, sv) = (w.signum(), h.signum());
            let quarter = CIRCLE_SEGMENTS / 4;
            let mut out = Vec::with_capacity(4 * (quarter + 1));
            // the corners in turn, each from where the side before it ends
            for (k, (cu, cv)) in [(w - su * rx, sv * ry), (w - su * rx, h - sv * ry), (su * rx, h - sv * ry), (su * rx, sv * ry)].into_iter().enumerate() {
                for step in 0..=quarter {
                    let a = (k as f64 - 1.0 + step as f64 / quarter as f64) * std::f64::consts::FRAC_PI_2;
                    let (u, v) = (cu + su * rx * a.cos(), cv + sv * ry * a.sin());
                    out.push([o[0] + u * d[0] + v * n[0], o[1] + u * d[1] + v * n[1]]);
                }
            }
            out.dedup_by(|p, q| (p[0] - q[0]).abs() < 1e-9 && (p[1] - q[1]).abs() < 1e-9);
            Some(out).filter(|p| p.len() >= 3)
        }
        kind::RECTANGLE => {
            let (o, d, w, h) = frame(r)?;
            let n = [-d[1], d[0]];
            Some(vec![o, [o[0] + w * d[0], o[1] + w * d[1]], [o[0] + w * d[0] + h * n[0], o[1] + w * d[1] + h * n[1]], [o[0] + h * n[0], o[1] + h * n[1]]])
        }
        kind::OVAL => {
            let (o, d, w, h) = frame(r)?;
            let n = [-d[1], d[0]];
            let c = [o[0] + (w * d[0] + h * n[0]) / 2.0, o[1] + (w * d[1] + h * n[1]) / 2.0];
            Some(
                (0..CIRCLE_SEGMENTS)
                    .map(|k| {
                        let a = k as f64 / CIRCLE_SEGMENTS as f64 * std::f64::consts::TAU;
                        let (u, v) = (a.cos() * w / 2.0, a.sin() * h / 2.0);
                        [c[0] + u * d[0] + v * n[0], c[1] + u * d[1] + v * n[1]]
                    })
                    .collect(),
            )
        }
        kind::POLYGON => {
            // u16 count at 0x8e, points (y, x) from 0x90
            polygon_points(r).filter(|p| p.len() >= 3)
        }
        kind::ARC => {
            // start point at 0x90, centre at 0xb0 (both y, x), sweep in degrees at 0xc8
            let (start, centre, sweep) = (yx(r, 0x90)?, yx(r, 0xb0)?, real(r, 0xc8)?);
            if sweep.abs() < 360.0 {
                return None;
            }
            let radius = ((start[0] - centre[0]).powi(2) + (start[1] - centre[1]).powi(2)).sqrt();
            Some(
                (0..CIRCLE_SEGMENTS)
                    .map(|k| {
                        let a = k as f64 / CIRCLE_SEGMENTS as f64 * std::f64::consts::TAU;
                        [centre[0] + radius * a.cos(), centre[1] + radius * a.sin()]
                    })
                    .collect(),
            )
        }
        _ => None,
    }
}

/// An extrude (type 24): its children are the profile, drawn in the local xy plane and extruded
/// from `bottom` to `top` along local z. Placement at 0xcc, bottom at 0x130, top at 0x138.
pub struct Extrude {
    pub placement: Affine,
    pub bottom: f64,
    pub top: f64,
}

pub fn extrude(r: &Record) -> Option<Extrude> {
    Some(Extrude { placement: placement(r, 0xcc)?, bottom: real(r, 0x130)?, top: real(r, 0x138)? })
}

/// A placed symbol (type 15): reference number of its definition at 0x8e, placement at 0x96,
/// scale factors along the local axes at 0x100.
pub struct Instance {
    pub definition: u32,
    pub placement: Affine,
}

///
/// Files saved by Vectorworks 2020 (symbol records of 276 bytes) keep the placement 4 bytes
/// earlier: the place whose matrix is a rotation is taken.
pub fn instance(r: &Record) -> Option<Instance> {
    let at = [0x96, 0x92].into_iter().find(|&at| placement(r, at).is_some_and(|p| p.is_rotation())).unwrap_or(0x96);
    let mut placement = placement(r, at)?;
    for (k, row) in placement.rows.iter_mut().enumerate() {
        // a scale of 0 is "not scaled" in files that do not use the field
        let s = real(r, at + 0x6a + 8 * k).filter(|s| *s != 0.0).unwrap_or(1.0);
        *row = row.map(|c| c * s);
    }
    Some(Instance { definition: le::u32(r.bytes, 0x8e)?, placement })
}

/// The points of a 3D polygon (type 25): `u16` count at 0xd0, points from 0xd2.
pub fn polygon_3d(r: &Record) -> Option<Vec<P3>> {
    let count = le::u16(r.bytes, 0xd0)? as usize;
    (0..count).map(|k| xyz(r, 0xd2 + 24 * k)).collect()
}

/// The points of a profile as Vectorworks worked them out (type 42, a child of the profile or of
/// a multiple extrude): `u16` points per ring at 0x6c, `u16` rings at 0x6e, `u16` total at 0x70,
/// then x, y, z from 0x72, for each point of the profile one per ring. Returned by ring.
///
/// An extrude has two rings (bottom and top), a multiple extrude one per profile; curves are
/// already stepped. For a sweep every ring is the profile where it was drawn.
pub fn grid(r: &Record) -> Option<Vec<Vec<P3>>> {
    let (points, rings, total) = (le::u16(r.bytes, 0x6c)? as usize, le::u16(r.bytes, 0x6e)? as usize, le::u16(r.bytes, 0x70)? as usize);
    if points == 0 || rings == 0 || points * rings != total {
        return None;
    }
    (0..rings).map(|ring| (0..points).map(|point| xyz(r, 0x72 + 24 * (point * rings + ring))).collect()).collect()
}

/// A sweep (type 34): its profile, drawn in the local xy plane, turned about the line through
/// the smallest x of the profile along local y. Placement at 0xcc; pitch (the rise along the
/// axis in one turn) at 0x140, step, start and arc in degrees at 0x148, 0x150, 0x158.
pub struct Sweep {
    pub placement: Affine,
    pub pitch: f64,
    pub step: f64,
    pub start: f64,
    pub arc: f64,
}

pub fn sweep(r: &Record) -> Option<Sweep> {
    Some(Sweep { placement: placement(r, 0xcc)?, pitch: real(r, 0x140)?, step: real(r, 0x148)?, start: real(r, 0x150)?, arc: real(r, 0x158)? })
}

impl Sweep {
    /// The rings the profile goes through, and whether the last ring is the first again (a full
    /// turn without pitch). At angle a the point (x, y) is at
    /// (axis + (x - axis) sin a, y + pitch (a - start) / 360, (x - axis) cos a).
    pub fn rings(&self, profile: &[P2]) -> (Vec<Vec<P3>>, bool) {
        let axis = profile.iter().map(|p| p[0]).fold(f64::MAX, f64::min);
        let closed = self.arc.abs() >= 360.0 - 1e-9 && self.pitch == 0.0;
        let step = if self.step.abs() < 0.5 { 15.0 } else { self.step.abs() };
        let steps = ((self.arc.abs() / step).ceil() as usize).clamp(1, 2880);
        let rings = (0..=steps)
            .take(steps + usize::from(!closed))
            .map(|k| {
                let turned = self.arc * k as f64 / steps as f64;
                let (sin, cos) = (self.start + turned).to_radians().sin_cos();
                profile.iter().map(|p| [axis + (p[0] - axis) * sin, p[1] + self.pitch * turned / 360.0, (p[0] - axis) * cos]).collect()
            })
            .collect();
        (rings, closed)
    }
}

/// The placement of a 3D object that has one at 0xcc (extrude, sweep, multiple extrude, CSG
/// solid), and its box in its own coordinates at 0x9c (largest then smallest x, y, z).
pub fn solid_frame(r: &Record) -> Option<(Affine, [P3; 2])> {
    Some((placement(r, 0xcc)?, [xyz(r, 0x9c + 24)?, xyz(r, 0x9c)?]))
}

/// Millimetres per unit of the Parasolid bodies in a file (sample 60: a wall of 5000 mm is 0.5).
pub const BODY_UNIT: f64 = 10_000.0;

/// The solid in a type 114 record: the triangles of its Parasolid body, in millimetres.
pub fn body(r: &Record) -> Option<vwx_xt::Mesh> {
    let at = *vwx_xt::find(r.bytes).first()?;
    let file = vwx_xt::parse(&r.bytes[at..]).ok()?;
    let mut mesh = vwx_xt::tessellate(&file);
    if mesh.triangles.is_empty() {
        return None;
    }
    for p in &mut mesh.positions {
        *p = p.map(|c| c * BODY_UNIT);
    }
    Some(mesh)
}

/// Most pieces of one boundary of a NURBS surface.
const MAX_PIECES: usize = 100_000;

/// A NURBS surface (type 113): at 0x98 six `u32`: the control points along u and along v, the
/// knots of u and of v, the degree along u and along v. From 0xb0 the control points, four
/// `f64` each (x·w, y·w, z·w, w), u running slowest; then the knots of u and those of v, all
/// written out. In millimetres, in the coordinates the object is placed in.
pub fn nurbs_surface(r: &Record) -> Option<vwx_xt::nurbs::NurbsSurface> {
    let n = |k: usize| le::u32(r.bytes, 0x98 + 4 * k).map(|v| v as usize);
    let (nu, nv, ku, kv, du, dv) = (n(0)?, n(1)?, n(2)?, n(3)?, n(4)?, n(5)?);
    let points = nu.checked_mul(nv)?;
    let knots_at = points.checked_mul(32)?.checked_add(0xb0)?;
    if knots_at.checked_add(ku.checked_add(kv)?.checked_mul(8)?)? > r.bytes.len() {
        return None;
    }
    let reals = |at: usize, count: usize| -> Option<Vec<f64>> { (0..count).map(|k| le::f64(r.bytes, at + 8 * k)).collect() };
    vwx_xt::nurbs::NurbsSurface::new([du, dv], [nu, nv], 4, reals(0xb0, points * 4)?, [reals(knots_at, ku)?, reals(knots_at + 8 * ku, kv)?], [false, false], false)
}

/// A NURBS curve (type 111): a `u32` count of pieces at 0x8c, then from 0x90 piece after
/// piece. A piece: `u32` counts of control points and of knots, `u32` degree and a `u32`; its
/// control points, four `f64` each (x·w, y·w, z·w, w); its knots. Returned: the points the curve
/// is drawn with, piece after piece. On its own the curve is in millimetres in the coordinates
/// it is placed in; as a boundary of a NURBS surface (a child of it) its x and y are the
/// parameters (u, v) of the surface and z is 0.
pub fn nurbs_curve(r: &Record) -> Option<Vec<P3>> {
    let pieces = le::u32(r.bytes, 0x8c)? as usize;
    let mut at = 0x90usize;
    let mut points: Vec<P3> = Vec::new();
    for _ in 0..pieces.min(MAX_PIECES) {
        let count = |k: usize| le::u32(r.bytes, at + 4 * k).map(|v| v as usize);
        let (vertices, knots, degree) = (count(0)?, count(1)?, count(2)?);
        let knots_at = vertices.checked_mul(32)?.checked_add(at + 16)?;
        let end = knots.checked_mul(8)?.checked_add(knots_at)?;
        if end > r.bytes.len() {
            return None;
        }
        let reals = |at: usize, count: usize| -> Option<Vec<f64>> { (0..count).map(|k| le::f64(r.bytes, at + 8 * k)).collect() };
        let curve = vwx_xt::curve::Nurbs { degree, dim: 4, vertices: reals(at + 16, vertices * 4)?, knots: reals(knots_at, knots)?, rational: true };
        curve.range()?;
        for t in curve.parameters() {
            let p = curve.eval(t);
            let p = [p[0], p[1], p[2]];
            if !p.iter().all(|c| c.is_finite()) {
                return None;
            }
            if points.last() != Some(&p) {
                points.push(p);
            }
        }
        at = end;
    }
    (points.len() >= 2).then_some(points)
}

/// A boundary of a NURBS surface (type 111 as a child of the surface), in the parameters
/// (u, v) of the surface: the ring of (u, v) the boundary is drawn with (see `nurbs_curve`).
pub fn trim_loop(r: &Record) -> Option<Vec<P2>> {
    let mut ring: Vec<P2> = nurbs_curve(r)?.iter().map(|p| [p[0], p[1]]).collect();
    ring.dedup();
    if ring.len() > 1 && ring.first() == ring.last() {
        ring.pop();
    }
    (ring.len() >= 3).then_some(ring)
}

/// The points of a polygon (type 5): a `u16` count at 0x8e, points (y, x) from 0x90. A polygon
/// of two points is a line.
pub fn polygon_points(r: &Record) -> Option<Vec<P2>> {
    let count = le::u16(r.bytes, 0x8e)? as usize;
    (0..count).map(|k| yx(r, 0x90 + 16 * k)).collect()
}

/// The line a polygon or polyline of two points is drawn as (it has no outline, having no area).
pub fn two_points(r: &Record) -> Option<Vec<P2>> {
    let points = match r.kind() {
        kind::POLYGON => polygon_points(r)?,
        kind::POLYLINE => polyline_outline(&polyline(r)?),
        _ => return None,
    };
    (points.len() == 2).then_some(points)
}

/// The points of a mesh (type 40): `u32` count at 0xd0, then 28 bytes each from 0xd4 (x, y, z
/// and a `u32`).
pub fn mesh_points(r: &Record) -> Option<Vec<P3>> {
    let count = le::u32(r.bytes, 0xd0)? as usize;
    (0..count).map(|k| xyz(r, 0xd4 + 28 * k)).collect()
}

/// A face of a mesh (type 41, a child of the mesh): `u16` count at 0xcc, then the numbers of
/// its points from 0xce as `u32`, counted from 1. Returned counted from 0.
pub fn mesh_face(r: &Record) -> Option<Vec<usize>> {
    let count = le::u16(r.bytes, 0xcc)? as usize;
    (0..count).map(|k| (le::u32(r.bytes, 0xce + 4 * k)? as usize).checked_sub(1)).collect()
}

/// The mesh a primitive solid keeps (type 85, a child of the type 95 solid), in the coordinates
/// the solid is placed in: `u32` counts of points, corner numbers, faces and edges at 0x8c; the
/// points (x, y, z) from 0x9c; the corner numbers as `u32`, counted from 1; per face a `u32`
/// count of corners and the `u32` position of its first in that list; per edge 16 bytes.
/// Returned: the points and, per face, its corners counted from 0.
pub fn poly_mesh(r: &Record) -> Option<(Vec<P3>, Vec<Vec<usize>>)> {
    let count = |at: usize| le::u32(r.bytes, at).map(|n| n as usize);
    let (points, corners, faces) = (count(0x8c)?, count(0x90)?, count(0x94)?);
    let corners_at = 0x9cusize.checked_add(points.checked_mul(24)?)?;
    let faces_at = corners_at.checked_add(corners.checked_mul(4)?)?;
    if faces_at.checked_add(faces.checked_mul(8)?)? > r.bytes.len() {
        return None;
    }
    let positions: Option<Vec<P3>> = (0..points).map(|k| xyz(r, 0x9c + 24 * k)).collect();
    let face = |k: usize| -> Option<Vec<usize>> {
        let (n, first) = (count(faces_at + 8 * k)?, count(faces_at + 8 * k + 4)?);
        if first.checked_add(n)? > corners {
            return None;
        }
        (0..n).map(|c| count(corners_at + 4 * (first + c))?.checked_sub(1).filter(|p| *p < points)).collect()
    };
    Some((positions?, (0..faces).map(face).collect::<Option<_>>()?))
}

/// True for a polygon or polyline (types 5 and 21) whose last point is joined to its first:
/// the byte at 0x8d (pair 190/191). Other shapes are closed by what they are.
pub fn closed(r: &Record) -> bool {
    !matches!(r.kind(), kind::POLYGON | kind::POLYLINE) || r.bytes.get(0x8d) != Some(&0)
}

/// A text (type 10) as it lies in the plane of its layer.
#[derive(Debug, Clone, PartialEq)]
pub struct Text {
    pub text: String,
    /// The box around it: its top left corner, its width and its height.
    pub at: P2,
    pub width: f64,
    pub height: f64,
    /// The size of its letters in points.
    pub size: f64,
    pub lines: u16,
}

/// A text (type 10): the box around it at 0x68 (top, left, bottom, right); a `u16` count of
/// characters at 0xa6; a `u16` count of lines at 0x100, two more `u16` and from 0x106 a `u16`
/// per line, the number of its first character; then the size of its letters in points as an
/// `f64`; its characters as UTF-16 at the end of the record, a carriage return between its
/// lines (samples 160 to 164).
pub fn text(r: &Record) -> Option<Text> {
    let (top, left, bottom, right) = (real(r, 0x68)?, real(r, 0x70)?, real(r, 0x78)?, real(r, 0x80)?);
    let count = le::u16(r.bytes, 0xa6)? as usize;
    let characters = r.bytes.get(r.bytes.len().checked_sub(2 * count)?..)?;
    let text = crate::raw::utf16(characters).replace('\r', "\n");
    let lines = le::u16(r.bytes, 0x100)?;
    Some(Text { text, at: [left, top], width: right - left, height: top - bottom, size: real(r, 0x106 + 2 * lines as usize)?, lines })
}

/// What an object takes from its class instead of having it of its own: bits of the byte at
/// 0x24 of its record (pairs 230 to 235).
pub mod by_class {
    pub const LINE_WEIGHT: u8 = 0x08;
    pub const PEN_COLOUR: u8 = 0x10;
    pub const PEN: u8 = 0x20;
    pub const FILL_COLOUR: u8 = 0x40;
    pub const FILL: u8 = 0x80;
}

/// True when the object takes `what` (one of [`by_class`]) from its class.
fn from_class(r: &Record, what: u8) -> bool {
    r.bytes.get(0x24).is_some_and(|flags| flags & what != 0)
}

/// The palette index of the fill colour of a drawn object: its own (`u16` at 0x58), or that of
/// its class (`u16` at 0x54 of the class record) when it takes it from there.
pub fn fill_index(r: &Record, class: Option<&Record>) -> Option<u16> {
    match class.filter(|_| from_class(r, by_class::FILL_COLOUR)) {
        Some(class) => le::u16(class.bytes, 0x54),
        None => le::u16(r.bytes, 0x58),
    }
}

/// The palette index of the pen colour of a drawn object: its own (`u16` at 0x5a), or that of
/// its class (`u16` at 0x56 of the class record).
pub fn pen_index(r: &Record, class: Option<&Record>) -> Option<u16> {
    match class.filter(|_| from_class(r, by_class::PEN_COLOUR)) {
        Some(class) => le::u16(class.bytes, 0x56),
        None => le::u16(r.bytes, 0x5a),
    }
}

/// True when a drawn object has a pen, so that its lines are drawn: the `i32` at 0x50 is 0 for
/// none, 2 for a solid line, and minus the reference number of a line type (type 96) for a
/// dashed one. An object that takes its pen from its class has 0 there, and the class says
/// (`i32` at 0x5a of the class record). Dashed lines are drawn solid.
pub fn stroked(r: &Record, class: Option<&Record>) -> bool {
    match class.filter(|_| from_class(r, by_class::PEN)) {
        Some(class) => le::u32(class.bytes, 0x5a) != Some(0),
        None => le::u32(r.bytes, 0x50) != Some(0),
    }
}

/// True when a drawn object has a fill: the `i32` at 0x64 is 0 for none (sample 102), 1 for a
/// solid fill, more for a pattern, and minus the reference number of a hatch (type 66), a
/// gradient or an image for those (sample 260). An object that takes its fill from its class
/// has 0 there, and the class says (`i32` at 0x60 of the class record). Every fill is drawn
/// solid, in the fill colour.
pub fn filled(r: &Record, class: Option<&Record>) -> bool {
    match class.filter(|_| from_class(r, by_class::FILL)) {
        Some(class) => le::u32(class.bytes, 0x60) != Some(0),
        None => le::u32(r.bytes, 0x64) != Some(0),
    }
}

/// The points of an arc (type 6) that is not a full circle: start point at 0x90, centre at
/// 0xb0, an angle `a` at 0xc0 and the sweep at 0xc8, in degrees: the arc runs from
/// 90 - (a + sweep) to 90 - a, counter-clockwise from the x axis.
pub fn arc(r: &Record) -> Option<Vec<P2>> {
    let (start, centre, a, sweep) = (yx(r, 0x90)?, yx(r, 0xb0)?, real(r, 0xc0)?, real(r, 0xc8)?);
    let radius = (start[0] - centre[0]).hypot(start[1] - centre[1]);
    if radius <= 0.0 || sweep == 0.0 || sweep.abs() >= 360.0 {
        return None;
    }
    let (from, to) = ((90.0 - (a + sweep)).to_radians(), (90.0 - a).to_radians());
    let steps = (((to - from).abs() / std::f64::consts::TAU * CIRCLE_SEGMENTS as f64).ceil() as usize).max(1);
    Some(
        (0..=steps)
            .map(|k| {
                let t = from + (to - from) * k as f64 / steps as f64;
                [centre[0] + radius * t.cos(), centre[1] + radius * t.sin()]
            })
            .collect(),
    )
}

/// An arc (type 6) as a circle and a part of it: its centre, its radius, the angle it starts at
/// and its sweep, counter-clockwise from the x axis in degrees (a full circle sweeps 360). The
/// stored angles run from 90 - (a + sweep) to 90 - a (see [`arc`]); a negative sweep is the
/// same arc walked the other way.
pub fn arc_circle(r: &Record) -> Option<(P2, f64, f64, f64)> {
    let (start, centre, a, sweep) = (yx(r, 0x90)?, yx(r, 0xb0)?, real(r, 0xc0)?, real(r, 0xc8)?);
    let radius = (start[0] - centre[0]).hypot(start[1] - centre[1]);
    if radius <= 0.0 || sweep == 0.0 {
        return None;
    }
    if sweep.abs() >= 360.0 {
        return Some((centre, radius, 0.0, 360.0));
    }
    let (from, to) = (90.0 - (a + sweep), 90.0 - a);
    Some((centre, radius, from.min(to).rem_euclid(360.0), sweep.abs()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use vwx_core::container::RECORD_HEADER;

    /// A record of `kind` of `len` bytes with `f64` values at the given offsets.
    pub(crate) fn record(kind: u8, len: usize, reals: &[(usize, f64)]) -> Vec<u8> {
        let mut r = vec![0u8; len.max(RECORD_HEADER)];
        let n = r.len() as u64;
        r[0..8].copy_from_slice(&n.to_le_bytes());
        r[0x19] = kind;
        for &(at, v) in reals {
            r[at..at + 8].copy_from_slice(&v.to_le_bytes());
        }
        r
    }

    fn rec(bytes: &[u8]) -> Record<'_> {
        Record { offset: 0, bytes }
    }

    #[test]
    fn polyline_as_sample_113_with_an_arc_and_a_bezier_vertex() {
        // corner, arc of radius 200, corner, Bezier control point, corner
        let vertices = [([0.0, 0.0], 0u8, 0.0), ([1000.0, 0.0], 3, 200.0), ([1000.0, 800.0], 0, 0.0), ([500.0, 1200.0], 1, 0.0), ([0.0, 800.0], 0, 0.0)];
        let mut b = record(kind::POLYLINE, 0x90 + 36 * vertices.len(), &[]);
        b[0x8e] = vertices.len() as u8;
        for (k, (at, kind, radius)) in vertices.iter().enumerate() {
            let o = 0x90 + 36 * k;
            b[o..o + 8].copy_from_slice(&f64::to_le_bytes(at[1]));
            b[o + 8..o + 16].copy_from_slice(&f64::to_le_bytes(at[0]));
            b[o + 16] = 0x80;
            b[o + 17] = *kind;
            b[o + 20..o + 28].copy_from_slice(&f64::to_le_bytes(*radius));
        }
        let o = outline(&rec(&b)).unwrap();
        let has = |x: f64, y: f64| o.iter().any(|p| (p[0] - x).abs() < 1e-6 && (p[1] - y).abs() < 1e-6);
        // the points Vectorworks has for it: the arc from (800, 0) to (1000, 200) about
        // (800, 200), the curve from (1000, 800) over (500, 1000) to (0, 800)
        assert!(has(0.0, 0.0) && has(800.0, 0.0) && has(1000.0, 200.0) && has(1000.0, 800.0) && has(500.0, 1000.0) && has(0.0, 800.0), "{o:?}");
        assert!(!has(1000.0, 0.0) && !has(500.0, 1200.0));
        let on_arc = o.iter().filter(|p| p[0] > 800.0 && p[1] < 200.0);
        assert!(on_arc.clone().count() >= 5 && on_arc.clone().all(|p| ((p[0] - 800.0).hypot(p[1] - 200.0) - 200.0).abs() < 1e-9));
        // an arc with radius 0 takes all the room there is: here the whole shorter side
        let corner = |x: f64, y: f64, kind: u8, visible: bool| Vertex { at: [x, y], kind, radius: 0.0, visible };
        let all = polyline_outline(&[corner(0.0, 0.0, 0, true), corner(1000.0, 0.0, 3, true), corner(1000.0, 800.0, 0, true)]);
        assert!(all.iter().any(|p| (p[0] - 200.0).abs() < 1e-6 && p[1].abs() < 1e-6) && all.iter().all(|p| (p[0] - 1000.0).abs() > 1e-6 || (p[1] - 800.0).abs() < 1e-6), "{all:?}");
    }

    #[test]
    fn arc_as_sample_16_and_fills() {
        // a quarter about the origin with radius 1000: a = 0, sweep 90: from 0 to 90 degrees
        let b = record(kind::ARC, 210, &[(0x98, 1000.0), (0xc8, 90.0)]);
        let points = arc(&rec(&b)).unwrap();
        let near = |p: P2, x: f64, y: f64| (p[0] - x).abs() < 1e-6 && (p[1] - y).abs() < 1e-6;
        assert!(near(points[0], 1000.0, 0.0) && near(points[points.len() - 1], 0.0, 1000.0), "{points:?}");
        assert!(points.len() >= 8 && points.iter().all(|p| (p[0].hypot(p[1]) - 1000.0).abs() < 1e-6));
        // a full circle is an outline, not an arc
        assert!(arc(&rec(&record(kind::ARC, 210, &[(0x98, 1000.0), (0xc8, 360.0)]))).is_none());
        let mut rect = record(kind::RECTANGLE, 188, &[]);
        assert!(!filled(&rec(&rect), None));
        rect[0x64] = 1;
        assert!(filled(&rec(&rect), None));
    }

    #[test]
    fn arc_circle_as_sample_16() {
        // a quarter about the origin with radius 1000: from 0 to 90 degrees
        let (c, r, start, sweep) = arc_circle(&rec(&record(kind::ARC, 210, &[(0x98, 1000.0), (0xc8, 90.0)]))).unwrap();
        assert!(c[0].abs() < 1e-9 && c[1].abs() < 1e-9 && (r - 1000.0).abs() < 1e-9 && start.abs() < 1e-9 && (sweep - 90.0).abs() < 1e-9);
        // the same quarter walked the other way
        let (_, _, start, sweep) = arc_circle(&rec(&record(kind::ARC, 210, &[(0x98, 1000.0), (0xc0, 90.0), (0xc8, -90.0)]))).unwrap();
        assert!(start.abs() < 1e-9 && (sweep - 90.0).abs() < 1e-9, "{start} {sweep}");
        // a full circle
        let (_, _, _, sweep) = arc_circle(&rec(&record(kind::ARC, 210, &[(0x98, 1000.0), (0xc8, 360.0)]))).unwrap();
        assert_eq!(sweep, 360.0);
    }

    #[test]
    fn attributes_by_class_as_samples_230_to_235() {
        // the class of the samples: fill 1237 (red), pen 1238 (blue), a solid fill
        let mut class = record(kind::CLASS, 188, &[]);
        class[0x54..0x58].copy_from_slice(&[0xd5, 0x04, 0xd6, 0x04]);
        class[0x60] = 1;
        // a rectangle with its own white fill (256), black pen (257) and no fill pattern
        let mut rect = record(kind::RECTANGLE, 188, &[]);
        rect[0x58..0x5c].copy_from_slice(&[0x00, 0x01, 0x01, 0x01]);
        let (c, own) = (rec(&class), rect.clone());
        assert_eq!((fill_index(&rec(&own), Some(&c)), pen_index(&rec(&own), Some(&c)), filled(&rec(&own), Some(&c))), (Some(256), Some(257), false));
        rect[0x24] = by_class::FILL_COLOUR;
        assert_eq!((fill_index(&rec(&rect), Some(&c)), pen_index(&rec(&rect), Some(&c))), (Some(1237), Some(257)));
        rect[0x24] = by_class::PEN_COLOUR | by_class::FILL;
        assert_eq!((fill_index(&rec(&rect), Some(&c)), pen_index(&rec(&rect), Some(&c)), filled(&rec(&rect), Some(&c))), (Some(256), Some(1238), true));
        // without its class at hand: its own
        assert_eq!(fill_index(&rec(&rect), None), Some(256));
        // the pen: none of its own, a solid one, one from its class (which has a solid pen)
        assert!(!stroked(&rec(&rect), Some(&c)));
        rect[0x50] = 2;
        assert!(stroked(&rec(&rect), Some(&c)));
        rect[0x50] = 0;
        rect[0x24] = by_class::PEN;
        assert!(!stroked(&rec(&rect), Some(&c)));
        class[0x5a] = 2;
        assert!(stroked(&rec(&rect), Some(&rec(&class))));
    }

    #[test]
    fn text_as_sample_161() {
        // "Hallo wereld" of 12 points with its top left corner at (1000, 500)
        let mut b = record(kind::TEXT, 0x19c, &[(0x68, 500.0), (0x70, 1000.0), (0x78, 402.63), (0x80, 1467.57), (0x108, 12.0)]);
        b[0xa6] = 12;
        b[0x100] = 1;
        b.extend("Hallo wereld".encode_utf16().flat_map(u16::to_le_bytes));
        let t = text(&rec(&b)).unwrap();
        assert_eq!((t.text.as_str(), t.at, t.size, t.lines), ("Hallo wereld", [1000.0, 500.0], 12.0, 1));
        assert!((t.width - 467.57).abs() < 1e-9 && (t.height - 97.37).abs() < 1e-9);
    }

    #[test]
    fn open_and_closed_polygons() {
        let mut b = record(kind::POLYGON, 208, &[]);
        assert!(!closed(&rec(&b)));
        b[0x8d] = 1;
        assert!(closed(&rec(&b)));
        assert!(closed(&rec(&record(kind::RECTANGLE, 188, &[]))));
    }

    #[test]
    fn viewport_as_the_front_elevation_of_the_corpus() {
        // on its sheet from (-477, -125) to (48, 106), 1 : 50, the model seen from the front:
        // its x to the right, its z up, its y away from the eye
        let reals = [(0x68, 106.0), (0x70, -477.0), (0x78, -125.0), (0x80, 48.0), (0xd4, -15846.1), (0xdc, -4853.2), (0x23e, 1.0), (0x266, -1.0), (0x276, 1.0), (0x2e4, 50.0)];
        let mut bytes = record(kind::VIEWPORT, 0x35a + 16, &reals);
        // one layer (number 47) shown, one class (number 130) not
        bytes[0x356] = 1;
        bytes[0x358] = 1;
        bytes[0x35a] = 47;
        bytes[0x362] = 130;
        bytes[0x366..0x368].copy_from_slice(&[0xff, 0xff]);
        let v = viewport(&rec(&bytes)).unwrap();
        assert_eq!((v.layers.as_slice(), v.classes.as_slice()), (&[(47, 0)][..], &[(130, -1)][..]));
        assert!(v.layers_read);
        assert_eq!((v.min, v.max, v.scale), ([-477.0, -125.0], [48.0, 106.0], 50.0));
        // a list cut short (two layers counted, one there) is not read
        let mut short = bytes.clone();
        short[0x356] = 2;
        short[0x358] = 0;
        short.truncate(0x35a + 8);
        assert!(!viewport(&rec(&short)).unwrap().layers_read);
        assert!((v.origin[0] + 316.922).abs() < 1e-9 && (v.origin[1] + 97.064).abs() < 1e-9);
        assert_eq!(v.axes, [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]]);
        // one that was never drawn (made by a script) has no box
        let never = [(0x68, 6.7e9), (0x70, -6.7e9), (0x78, -6.7e9), (0x80, 6.7e9), (0x23e, 1.0), (0x25e, 1.0), (0x27e, 1.0)];
        assert!(viewport(&rec(&record(kind::VIEWPORT, 866, &never))).is_none());
    }

    /// A viewport record laid out as `l`: on its sheet from (-100, -50) to (200, 150), 1 : 25,
    /// the origin of the model at (-20, 40) on the sheet, seen from the front; it names one
    /// layer (number 7, greyed) and two classes (20 visible, 21 invisible), which end the record.
    fn viewport_laid_out(l: &ViewportLayout) -> Vec<u8> {
        let (b, a) = (l.bounds, l.axes);
        let reals = [(b, 150.0), (b + 8, -100.0), (b + 16, -50.0), (b + 24, 200.0), (l.origin, -500.0), (l.origin + 8, 1000.0), (a, 1.0), (a + 0x28, -1.0), (a + 0x38, 1.0), (l.scale, 25.0)];
        let mut bytes = record(kind::VIEWPORT, l.counts + 4 + 3 * 8, &reals);
        bytes[l.counts] = 1;
        bytes[l.counts + 2] = 2;
        for (k, (number, visibility)) in [(7u32, 2i16), (20, 0), (21, -1)].into_iter().enumerate() {
            let at = l.counts + 4 + 8 * k;
            bytes[at..at + 4].copy_from_slice(&number.to_le_bytes());
            bytes[at + 4..at + 6].copy_from_slice(&visibility.to_le_bytes());
            bytes[at + 6] = 1;
        }
        bytes
    }

    #[test]
    fn viewports_of_each_version_are_read_where_that_version_keeps_them() {
        // 2026, 2025, 2024, 2021-2022, 2020, 2019: each is found by where its list ends the record
        for (k, l) in VIEWPORT_LAYOUTS.iter().enumerate() {
            let bytes = viewport_laid_out(l);
            // (in that of 2019 the second entry passes for the counts of 2024: its axes do not)
            assert!(std::ptr::eq(viewport_layout(&rec(&bytes)), l), "layout {k}");
            let v = viewport(&rec(&bytes)).unwrap_or_else(|| panic!("layout {k}"));
            assert_eq!((v.min, v.max, v.scale), ([-100.0, -50.0], [200.0, 150.0], 25.0), "layout {k}");
            assert_eq!(v.origin, [-20.0, 40.0], "layout {k}");
            assert_eq!(v.axes, [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]], "layout {k}");
            assert_eq!((v.layers.as_slice(), v.classes.as_slice()), (&[(7, 2)][..], &[(20, 0), (21, -1)][..]), "layout {k}");
        }
    }

    #[test]
    fn viewport_of_2024_and_2021_as_the_controlled_pair() {
        // the same viewport saved by 2024 (946 bytes) and by 2021 (942 bytes): the box, the
        // placement, the axes and the scale at the same places, the list 4 bytes earlier
        let reals = [(0x68, 22.2), (0x70, -58.0), (0x78, -51.025), (0x80, 22.2), (0x238, 1.0), (0x258, 1.0), (0x278, 1.0), (0x2cc, 50.0)];
        for (len, counts) in [(946, 0x33e), (942, 0x33a)] {
            let mut bytes = record(kind::VIEWPORT, len, &reals);
            // five layers and nine classes
            bytes[counts] = 5;
            bytes[counts + 2] = 9;
            let v = viewport(&rec(&bytes)).unwrap();
            assert_eq!((v.min, v.max, v.scale, v.origin), ([-58.0, -51.025], [22.2, 22.2], 50.0, [0.0, 0.0]));
            assert_eq!((v.layers.len(), v.classes.len()), (5, 9));
            assert_eq!(v.axes, [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
        }
    }

    #[test]
    fn rounded_rectangle_as_sample_220() {
        // 1000 x 500 with corners of diameter 200
        let b = record(kind::ROUNDED_RECTANGLE, 204, &[(0xa4, 1.0), (0xac, 1000.0), (0xb4, 500.0), (0xbc, 200.0), (0xc4, 200.0)]);
        let o = outline(&rec(&b)).unwrap();
        let has = |x: f64, y: f64| o.iter().any(|p| (p[0] - x).abs() < 1e-6 && (p[1] - y).abs() < 1e-6);
        // where Vectorworks' own points of it have the sides meet the corners
        assert!(has(900.0, 500.0) && has(1000.0, 400.0) && has(1000.0, 100.0) && has(900.0, 0.0) && has(100.0, 0.0) && has(0.0, 100.0), "{o:?}");
        assert!(!has(0.0, 0.0) && !has(1000.0, 500.0));
        assert!(o.iter().filter(|p| p[0] > 900.0 && p[1] > 400.0).all(|p| ((p[0] - 900.0).hypot(p[1] - 400.0) - 100.0).abs() < 1e-9));
        // without rounding it is the rectangle
        let plain = record(kind::ROUNDED_RECTANGLE, 204, &[(0xa4, 1.0), (0xac, 1000.0), (0xb4, 500.0)]);
        assert_eq!(outline(&rec(&plain)).unwrap().len(), 4);
    }

    #[test]
    fn polyline_sides_that_are_not_drawn() {
        // a square with a square hole, joined by a side there and back that is not drawn
        let v = |x: f64, y: f64, visible: bool| Vertex { at: [x, y], kind: 0, radius: 0.0, visible };
        let vertices = [
            v(0.0, 0.0, true),
            v(10.0, 0.0, true),
            v(10.0, 10.0, true),
            v(0.0, 10.0, true),
            v(0.0, 0.0, false),
            v(4.0, 4.0, true),
            v(4.0, 6.0, true),
            v(6.0, 6.0, true),
            v(6.0, 4.0, true),
            v(4.0, 4.0, false),
        ];
        let segments = polyline_segments(&vertices, true);
        assert_eq!(segments.len(), 8);
        assert!(!segments.iter().any(|[a, b]| (*a == [0.0, 0.0] && *b == [4.0, 4.0]) || (*a == [4.0, 4.0] && *b == [0.0, 0.0])));
        // an open one of two points is its one side
        assert_eq!(polyline_segments(&[v(0.0, 0.0, true), v(38.0, 0.0, false)], false), [[[0.0, 0.0], [38.0, 0.0]]]);
        assert_eq!(polyline_segments(&[v(0.0, 0.0, true), v(38.0, 0.0, true)], false).len(), 1);
    }

    #[test]
    fn rectangle_as_sample_12_rotated_30_degrees() {
        let (s, c) = 30f64.to_radians().sin_cos();
        let b = record(kind::RECTANGLE, 188, &[(0x9c, s), (0xa4, c), (0xac, 1000.0), (0xb4, 500.0)]);
        let o = outline(&rec(&b)).unwrap();
        let near = |p: P2, x: f64, y: f64| (p[0] - x).abs() < 1e-6 && (p[1] - y).abs() < 1e-6;
        assert!(near(o[0], 0.0, 0.0) && near(o[1], 866.0254037844386, 500.0), "{o:?}");
        assert!(near(o[2], 616.0254037844386, 933.0127018922193) && near(o[3], -250.0, 433.0127018922193), "{o:?}");
    }

    #[test]
    fn polygon_as_sample_13() {
        let pts = [(0.0, 0.0), (1000.0, 0.0), (1200.0, 600.0), (500.0, 900.0), (-200.0, 600.0)];
        let reals: Vec<(usize, f64)> = pts.iter().enumerate().flat_map(|(k, &(x, y))| [(0x90 + 16 * k, y), (0x98 + 16 * k, x)]).collect();
        let mut b = record(kind::POLYGON, 224, &reals);
        b[0x8e] = 5;
        assert_eq!(outline(&rec(&b)).unwrap(), pts.map(|(x, y)| [x, y]));
    }

    #[test]
    fn extrude_as_sample_23_rotated_about_z() {
        let (s, c) = 30f64.to_radians().sin_cos();
        let b = record(kind::EXTRUDE, 324, &[(0xcc, c), (0xd4, s), (0xe4, -s), (0xec, c), (0x10c, 1.0), (0x138, 3000.0)]);
        let e = extrude(&rec(&b)).unwrap();
        assert_eq!((e.bottom, e.top), (0.0, 3000.0));
        let p = e.placement.apply([1000.0, 0.0, 0.0]);
        assert!((p[0] - 866.0254037844386).abs() < 1e-9 && (p[1] - 500.0).abs() < 1e-9);
        assert!(!e.placement.mirrors());
    }

    #[test]
    fn mesh_as_sample_120() {
        let mut m = record(kind::MESH, 0xd4 + 2 * 28, &[(0xd4 + 16, 3000.0), (0xd4 + 28, 1000.0), (0xd4 + 28 + 16, 3000.0)]);
        m[0xd0] = 2;
        assert_eq!(mesh_points(&rec(&m)).unwrap(), [[0.0, 0.0, 3000.0], [1000.0, 0.0, 3000.0]]);
        let mut f = record(kind::MESH_FACE, 218, &[]);
        f[0xcc] = 3;
        for (k, n) in [2u32, 4, 3].iter().enumerate() {
            f[0xce + 4 * k..0xd2 + 4 * k].copy_from_slice(&n.to_le_bytes());
        }
        assert_eq!(mesh_face(&rec(&f)).unwrap(), [1, 3, 2]);
        // a point number of 0 is not a point
        f[0xce] = 0;
        assert!(mesh_face(&rec(&f)).is_none());
    }

    #[test]
    fn grid_as_sample_28_two_rings_of_four() {
        // (250, 750, 2000) on the first ring, (0, 1000, 0) on the second, for the first point
        let mut b = record(42, 0x72 + 8 * 24, &[]);
        b[0x6c] = 4;
        b[0x6e] = 2;
        b[0x70] = 8;
        for (k, v) in [250.0f64, 750.0, 2000.0, 0.0, 1000.0, 0.0].iter().enumerate() {
            b[0x72 + 8 * k..0x7a + 8 * k].copy_from_slice(&v.to_le_bytes());
        }
        let g = grid(&rec(&b)).unwrap();
        assert_eq!((g.len(), g[0].len()), (2, 4));
        assert_eq!((g[0][0], g[1][0]), ([250.0, 750.0, 2000.0], [0.0, 1000.0, 0.0]));
        // counts that do not multiply out are not a grid
        b[0x70] = 7;
        assert!(grid(&rec(&b)).is_none());
    }

    #[test]
    fn sweep_as_samples_200_201_203() {
        let profile = [[500.0, 0.0], [1000.0, 0.0], [1000.0, 300.0], [500.0, 300.0]];
        let bounds = |rings: &[Vec<P3>]| {
            let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
            for p in rings.iter().flatten() {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
            (lo.map(|v| (v * 10.0).round() / 10.0), hi.map(|v| (v * 10.0).round() / 10.0))
        };
        let sweep = |start, arc, step, pitch| Sweep { placement: Affine::IDENTITY, pitch, step, start, arc };
        // the bounds of Vectorworks' STL export of the samples
        let (quarter, closed) = sweep(0.0, 90.0, 15.0, 0.0).rings(&profile);
        assert_eq!((quarter.len(), closed), (7, false));
        assert_eq!(bounds(&quarter), ([500.0, 0.0, 0.0], [1000.0, 300.0, 500.0]));
        let (partial, _) = sweep(30.0, 200.0, 10.0, 0.0).rings(&profile);
        assert_eq!(bounds(&partial), ([117.0, 0.0, -500.0], [1000.0, 300.0, 433.0]));
        let (pitched, closed) = sweep(0.0, 720.0, 15.0, 400.0).rings(&profile);
        assert_eq!((bounds(&pitched), closed), (([0.0, 0.0, -500.0], [1000.0, 1100.0, 500.0]), false));
        let (full, closed) = sweep(0.0, 360.0, 15.0, 0.0).rings(&profile);
        assert_eq!((full.len(), closed), (24, true));
    }

    #[test]
    fn poly_mesh_of_one_triangle_and_one_quad() {
        let points: [P3; 4] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]];
        let mut b = record(85, 0x9c, &[]);
        for (at, n) in [(0x8c, 4u32), (0x90, 7), (0x94, 2), (0x98, 0)] {
            b[at..at + 4].copy_from_slice(&n.to_le_bytes());
        }
        b.extend(points.iter().flatten().flat_map(|c| c.to_le_bytes()));
        b.extend([1u32, 2, 3, 1, 2, 3, 4].iter().flat_map(|c| c.to_le_bytes()));
        b.extend([3u32, 0, 4, 3].iter().flat_map(|c| c.to_le_bytes()));
        let (positions, faces) = poly_mesh(&rec(&b)).unwrap();
        assert_eq!(positions, points);
        assert_eq!(faces, [vec![0, 1, 2], vec![0, 1, 2, 3]]);
        // a corner number past the points is not a mesh
        let at = 0x9c + 4 * 24;
        b[at..at + 4].copy_from_slice(&9u32.to_le_bytes());
        assert!(poly_mesh(&rec(&b)).is_none());
    }

    #[test]
    fn placements_compose() {
        let turn = Affine { rows: [[0.0, 1.0, 0.0], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]], offset: [0.0; 3] };
        let both = turn.then(&Affine::translation([10.0, 0.0, 5.0]));
        assert_eq!(both.apply([1.0, 0.0, 0.0]), [10.0, 1.0, 5.0]);
    }

    /// The curve the oracle drew (`CreateNurbsCurve` from (0, 0, 0) through (1000, 1000, 500)
    /// to (2000, 0, 1000), degree 2) as the file keeps it: one piece of three points.
    #[test]
    fn a_nurbs_curve_on_its_own_is_read_in_space() {
        let points = [[0.0, 0.0, 0.0], [1000.0, 1000.0, 500.0], [2000.0, 0.0, 1000.0]];
        let mut reals = Vec::new();
        for (k, p) in points.iter().enumerate() {
            for (c, v) in p.iter().chain([1.0].iter()).enumerate() {
                reals.push((0xa0 + 32 * k + 8 * c, *v));
            }
        }
        for (k, v) in [0.0, 0.0, 0.0, 1.0, 1.0, 1.0].iter().enumerate() {
            reals.push((0x100 + 8 * k, *v));
        }
        let mut bytes = record(111, 304, &reals);
        for (k, v) in [1u32, 3, 6, 2, 0].iter().enumerate() {
            bytes[0x8c + 4 * k..0x90 + 4 * k].copy_from_slice(&v.to_le_bytes());
        }
        let curve = nurbs_curve(&rec(&bytes)).unwrap();
        assert_eq!(curve.first(), Some(&[0.0, 0.0, 0.0]));
        assert_eq!(curve.last(), Some(&[2000.0, 0.0, 1000.0]));
        // halfway along a quadratic Bezier: a quarter of each end and half of the middle
        let middle = curve.iter().min_by(|a, b| (a[0] - 1000.0).abs().total_cmp(&(b[0] - 1000.0).abs())).unwrap();
        assert!((middle[1] - 500.0).abs() < 1e-6 && (middle[2] - 500.0).abs() < 1e-6, "{middle:?}");
    }

    /// A polyline whose corners keep no radius (not a number), as the plants of the library
    /// have them, still has its outline.
    #[test]
    fn a_corner_without_a_radius_is_still_a_corner() {
        let vertices = [[0.0, 0.0], [1000.0, 0.0], [1000.0, 800.0]];
        let mut b = record(kind::POLYLINE, 0x90 + 36 * vertices.len(), &[]);
        b[0x8e] = vertices.len() as u8;
        for (k, at) in vertices.iter().enumerate() {
            let o = 0x90 + 36 * k;
            b[o..o + 8].copy_from_slice(&f64::to_le_bytes(at[1]));
            b[o + 8..o + 16].copy_from_slice(&f64::to_le_bytes(at[0]));
            b[o + 16] = 0x80;
            b[o + 20..o + 28].copy_from_slice(&f64::to_le_bytes(f64::NAN));
        }
        assert_eq!(outline(&rec(&b)).map(|o| o.len()), Some(3));
    }

    /// A polygon of two points has no outline, and is drawn as the line between them.
    #[test]
    fn a_polygon_of_two_points_is_a_line() {
        let mut b = record(kind::POLYGON, 0x90 + 32, &[(0x90, 10.0), (0x98, 20.0), (0xa0, 30.0), (0xa8, 40.0)]);
        b[0x8e] = 2;
        let r = rec(&b);
        assert_eq!(outline(&r), None);
        assert_eq!(two_points(&r), Some(vec![[20.0, 10.0], [40.0, 30.0]]));
    }
}
