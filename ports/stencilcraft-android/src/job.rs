//! Builds a `craft_machine::CutJob` from StencilCraft's current document and Send settings.
//!
//! Mirrors `crates/engine/src/hardware.rs`'s `HardwareCommand::Cut` job construction, minus the
//! desktop USB/Bluetooth transport dispatch: the resulting job goes through the upstream
//! `craft_machine::dry_run` / `MachineDriver::send` with this overlay's Android transports.

use stencilcraft_doc::Document;
use stencilcraft_machine as machine;

/// Cut settings handed to the job builder, seeded from the desktop Send tab.
#[derive(Clone, Debug)]
pub struct CutSettings {
    pub force: u32,
    pub speed: u32,
    pub mat: machine::Mat,
    pub depth: Option<u8>,
    pub tool: Option<machine::ToolKind>,
    pub draw: bool,
    pub holder: u8,
    pub passes: u8,
    pub mirror: bool,
    pub order: machine::CutOrder,
    pub interior_first: bool,
    pub overcut_mm: f64,
    pub weld: bool,
    pub track_enhancing: bool,
}

/// Flatten the visible document into millimetre polylines, closing closed contours.
pub fn source_paths(doc: &Document) -> Vec<Vec<(f64, f64)>> {
    let mut paths = Vec::new();
    for layer in doc.layers.iter().filter(|layer| layer.visible) {
        for shape in layer
            .members
            .iter()
            .filter_map(|id| doc.get_shape(*id))
            .filter(|shape| !shape.hidden)
        {
            for line in stencilcraft_geom::path_to_polylines(&shape.path, stencilcraft_geom::DEFAULT_FLATTEN_STEPS) {
                let mut points: Vec<(f64, f64)> = line.points.iter().map(|p| (p.x, p.y)).collect();
                if points.len() < 2 {
                    continue;
                }
                if line.closed {
                    if let Some(first) = points.first().copied() {
                        points.push(first);
                    }
                }
                paths.push(points);
            }
        }
    }
    paths
}

/// The vendor-neutral job for the current document and settings.
pub fn build_job(doc: &Document, settings: &CutSettings) -> Result<machine::CutJob, String> {
    let paths = source_paths(doc);
    if paths.is_empty() {
        return Err("No visible paths to cut in the current document".to_string());
    }
    let passes = settings.passes.clamp(1, machine::MAX_PASSES);
    let overcut = if settings.overcut_mm.is_finite() {
        settings.overcut_mm.clamp(0.0, machine::MAX_CLOSED_OVERCUT_MM)
    } else {
        0.0
    };
    Ok(machine::CutJob {
        mat: settings.mat,
        mirror: settings.mirror,
        media_size_mm: (settings.mat == machine::Mat::None).then_some((doc.board.width_mm, doc.board.height_mm)),
        operations: vec![machine::Operation {
            holder: settings.holder.max(1),
            kind: if settings.draw { machine::OpKind::Draw } else { machine::OpKind::Cut },
            tool: settings.tool,
            paths,
            settings: machine::OpSettings {
                force: Some(settings.force),
                speed: Some(settings.speed),
                depth: settings.depth,
                passes,
                ..Default::default()
            },
            ..Default::default()
        }],
        order: settings.order,
        interior_first: settings.interior_first,
        closed_overcut_mm: overcut,
        weld: settings.weld,
        track_enhancing: settings.track_enhancing,
        ..Default::default()
    })
}

/// Printable preview of an encoded program: control bytes escaped as `\xNN`, printable ASCII and
/// newlines kept, wrapped every 32 bytes.
pub fn preview_bytes(bytes: &[u8]) -> String {
    const LIMIT: usize = 1024;
    let mut out = String::new();
    for (index, &byte) in bytes.iter().take(LIMIT).enumerate() {
        if index > 0 && index % 32 == 0 {
            out.push('\n');
        }
        match byte {
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            0x20..=0x7e => out.push(byte as char),
            _ => out.push_str(&format!("\\x{byte:02x}")),
        }
    }
    if bytes.len() > LIMIT {
        out.push_str(&format!("\n... ({} bytes total)", bytes.len()));
    }
    out
}
