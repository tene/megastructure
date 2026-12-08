//! Stylised, colour-coded geology so layers and ores read at a glance.

use bevy::prelude::*;
use planet::{Material, SurfaceInfo};

pub fn material_color(m: Material) -> Color {
    match m {
        Material::Regolith => Color::srgb(0.50, 0.48, 0.45),
        Material::Anorthosite => Color::srgb(0.86, 0.83, 0.74),
        Material::Basalt => Color::srgb(0.27, 0.29, 0.34),
        Material::Mantle => Color::srgb(0.38, 0.52, 0.27),
        Material::Core => Color::srgb(1.0, 0.42, 0.08),
        Material::Rubble => Color::srgb(0.55, 0.47, 0.40),
    }
}

pub const IRON: Color = Color::srgb(0.72, 0.26, 0.12);
pub const ILMENITE: Color = Color::srgb(0.16, 0.24, 0.48);
pub const ICE: Color = Color::srgb(0.70, 0.92, 1.0);
/// Iron-oxide staining on ground above shallow iron (a gossan).
/// Dark regolith over mare basalt.
pub const MARE: Color = Color::srgb(0.36, 0.37, 0.4);
pub const RUST: Color = Color::srgb(0.66, 0.34, 0.17);
pub const FROST: Color = Color::srgb(0.88, 0.95, 1.0);

pub fn ore_color(kind: planet::OreKind) -> Color {
    match kind {
        planet::OreKind::Iron => IRON,
        planet::OreKind::Ilmenite => ILMENITE,
        planet::OreKind::Ice => ICE,
    }
}

/// Vertex colour (linear RGBA) for a surface sample.
pub fn surface_color(s: &SurfaceInfo) -> [f32; 4] {
    let base = material_color(s.material).to_linear();
    // Tint by the strongest ore present.
    let ores = [
        (s.ores.iron, IRON),
        (s.ores.ilmenite, ILMENITE),
        (s.ores.ice, ICE),
    ];
    let (frac, ore_color) = ores.into_iter().max_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
    let t = (frac * 2.2).min(0.85);
    // Mare regolith is dark, from the basalt beneath it.
    let c = base
        .mix(&MARE.to_linear(), s.hints.mare * 0.65)
        .mix(&ore_color.to_linear(), t)
        .mix(&RUST.to_linear(), s.hints.rust * 0.5)
        .mix(&FROST.to_linear(), s.hints.frost * 0.8);
    let shade = 1.0 + 0.22 * s.grain;
    [c.red * shade, c.green * shade, c.blue * shade, 1.0]
}

pub fn item_color(item: flow::Item) -> Color {
    match item {
        flow::Item::IronOre => IRON,
        flow::Item::Ilmenite => ILMENITE,
        flow::Item::WaterIce => ICE,
        flow::Item::IronIngot => Color::srgb(0.72, 0.74, 0.78),
        flow::Item::Titanium => Color::srgb(0.85, 0.88, 0.95),
        flow::Item::Water => Color::srgb(0.25, 0.55, 0.95),
        flow::Item::Frame => Color::srgb(0.55, 0.58, 0.62),
        flow::Item::Actuator => Color::srgb(0.95, 0.6, 0.2),
        flow::Item::Regolith => Color::srgb(0.7, 0.68, 0.64),
        flow::Item::Silicon => Color::srgb(0.35, 0.38, 0.5),
        flow::Item::SolarPanel => Color::srgb(0.15, 0.25, 0.6),
    }
}
