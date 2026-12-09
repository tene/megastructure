//! What a planet is made of, as a function of position.
//!
//! There are no voxels. Layers are radial: for any surface direction the
//! planet is core, then mantle, then lower crust, upper crust and regolith,
//! with boundaries that wander with noise. Ore bodies are 3D noise fields
//! inside those layers, so deposits really are three-dimensional and are found
//! by digging, but nothing about them is stored until something is dug.

use crate::deposits::{self, Deposit, OreKind, OreMix, SurfaceHints};
use crate::noise::fbm;
use glam::{DVec3, Vec3};

/// A rock layer or deposited material.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Material {
    /// Loose dusty surface layer.
    Regolith,
    /// Light, feldspar-rich upper crust (like the lunar highlands).
    Anorthosite,
    /// Dark, iron- and titanium-bearing lower crust.
    Basalt,
    /// Hot, dense olivine rock.
    Mantle,
    /// Molten iron-nickel. Cannot be dug with surface tools.
    Core,
    /// Material that was dug up and dumped back down.
    Rubble,
}

impl Material {
    pub const ALL: [Material; 6] = [
        Material::Regolith,
        Material::Anorthosite,
        Material::Basalt,
        Material::Mantle,
        Material::Core,
        Material::Rubble,
    ];

    /// Density in kg/m^3.
    pub fn density(self) -> f64 {
        match self {
            Material::Regolith => 1500.0,
            Material::Anorthosite => 2750.0,
            Material::Basalt => 3000.0,
            Material::Mantle => 3300.0,
            Material::Core => 7000.0,
            Material::Rubble => 1400.0,
        }
    }

    /// Steepest stable pit wall, as rise over run (tan of the angle of
    /// repose). Excavation cuts benches no steeper than this.
    pub fn max_wall_slope(self) -> f32 {
        match self {
            Material::Regolith => 0.75, // ~37 degrees
            Material::Rubble => 0.7,
            Material::Anorthosite | Material::Basalt => 2.0, // ~63 degrees
            Material::Mantle => 1.4,
            Material::Core => 0.0,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Material::Regolith => "Regolith",
            Material::Anorthosite => "Anorthosite",
            Material::Basalt => "Basalt",
            Material::Mantle => "Mantle rock",
            Material::Core => "Molten core",
            Material::Rubble => "Rubble",
        }
    }
}

/// Things you get out of the ground.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Resource {
    Regolith,
    Rock,
    IronOre,
    Ilmenite,
    WaterIce,
    MantleRock,
    /// Molten iron-nickel from the core.
    CoreMetal,
}

impl Resource {
    pub const COUNT: usize = 7;
    pub const ALL: [Resource; Self::COUNT] = [
        Resource::Regolith,
        Resource::Rock,
        Resource::IronOre,
        Resource::Ilmenite,
        Resource::WaterIce,
        Resource::MantleRock,
        Resource::CoreMetal,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn name(self) -> &'static str {
        match self {
            Resource::Regolith => "Regolith",
            Resource::Rock => "Rock",
            Resource::IronOre => "Iron ore",
            Resource::Ilmenite => "Ilmenite (Ti)",
            Resource::WaterIce => "Water ice",
            Resource::MantleRock => "Mantle rock",
            Resource::CoreMetal => "Core metal",
        }
    }
}

/// Ore fractions (0..1 of the local mass) at a point.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Ores {
    pub iron: f32,
    pub ilmenite: f32,
    pub ice: f32,
}

impl Ores {
    pub fn total(&self) -> f32 {
        self.iron + self.ilmenite + self.ice
    }
}

/// Everything that defines a planet before anyone touches it. Two planets
/// built from equal specs are identical, which is what lets co-op clients
/// regenerate terrain locally and only exchange edits.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanetSpec {
    pub seed: u32,
    /// Mean surface radius in metres.
    pub radius: f32,
    /// Height of large-scale hills and basins, in metres.
    pub relief: f32,
    /// Mean radius of the crust/mantle boundary.
    pub mantle_radius: f32,
    /// Radius of the molten core.
    pub core_radius: f32,
    /// Quads per cube-face edge on the finest grid. Must be a multiple of
    /// `TILE_QUADS * 2^k`.
    pub grid_n: u32,
    /// Gravity at the original mean surface, m/s^2. Real kilometre-sized
    /// bodies have almost no gravity, so the game picks a gravitational
    /// constant that gives this value, and gravity then falls as mass is
    /// removed.
    pub surface_gravity: f32,
    /// How rich in each ore it is.
    pub ores: OreMix,
    /// How much of the surface is mare: 0 for the starter moon's scattered
    /// maria, higher for more (0.2 floods most of it).
    pub mare_bias: f32,
    /// Ore deposits, placed from the seed by [`PlanetSpec::with_deposits`].
    pub deposits: Vec<Deposit>,
}

impl PlanetSpec {
    /// A small rocky moon, about 1 km in radius: the starting world.
    pub fn starter_moon(seed: u32) -> Self {
        Self {
            seed,
            radius: 1000.0,
            relief: 30.0,
            mantle_radius: 700.0,
            core_radius: 300.0,
            grid_n: 4096,
            surface_gravity: 3.0,
            ores: OreMix::default(),
            mare_bias: 0.0,
            deposits: Vec::new(),
        }
        .with_deposits()
    }

    /// A smaller, darker sister moon: mostly mare, rich in titanium and
    /// ice, poor in iron.
    pub fn dark_moon(seed: u32) -> Self {
        Self {
            seed,
            radius: 700.0,
            relief: 22.0,
            mantle_radius: 480.0,
            core_radius: 190.0,
            grid_n: 4096,
            surface_gravity: 2.2,
            ores: OreMix {
                iron: 0.35,
                ilmenite: 2.5,
                ice: 3.0,
                ice_anywhere: true,
            },
            mare_bias: 0.22,
            deposits: Vec::new(),
        }
        .with_deposits()
    }

    /// Places this planet's ore deposits from its seed (replacing any).
    pub fn with_deposits(mut self) -> Self {
        self.deposits = Vec::new();
        let d = deposits::generate(
            self.sub_seed(30),
            self.radius,
            self.ores,
            |dir| self.base_height(dir),
            |dir| self.mare(dir),
        );
        self.deposits = d;
        self
    }

    /// Rust and frost hints, and dark mare ground, on undug ground in
    /// direction `dir`.
    pub fn surface_hints(&self, dir: DVec3, surface_r: f32) -> SurfaceHints {
        let mut h = deposits::surface_hints(&self.deposits, dir.as_vec3(), surface_r);
        h.mare = self.mare(dir);
        h
    }

    /// How much direction `dir` lies in a mare, 0 to 1: a dark plain where
    /// titanium-rich basalt flooded up to just under the regolith, as in the
    /// Moon's maria. Shallow ilmenite is found there.
    pub fn mare(&self, dir: DVec3) -> f32 {
        let n = fbm(dir.as_vec3() * (self.radius / 450.0), self.sub_seed(13), 3);
        smoothstep(0.12 - self.mare_bias, 0.3 - self.mare_bias, n)
    }

    fn sub_seed(&self, k: u32) -> u32 {
        self.seed
            .wrapping_mul(0x2c1b_3c6d)
            .wrapping_add(k.wrapping_mul(0x297a_2d39))
    }

    /// Original (undug) surface radius in direction `dir`.
    pub fn base_height(&self, dir: DVec3) -> f32 {
        let d = dir.as_vec3();
        let r = self.radius;
        // Broad highlands and basins.
        let broad = fbm(d * (r / 450.0), self.sub_seed(1), 5);
        // Smaller hummocks.
        let small = fbm(d * (r / 35.0), self.sub_seed(2), 3);
        let craters = self.craters(d);
        r + self.relief * broad + 1.5 * small + craters
    }

    /// Simple bowl craters on a jittered lattice.
    fn craters(&self, d: Vec3) -> f32 {
        let scale = self.radius / 160.0; // lattice cell ~160 m on the surface
        let p = d * scale;
        let cell = p.floor();
        let mut h = 0.0;
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    let c = cell + Vec3::new(dx as f32, dy as f32, dz as f32);
                    let r1 = hash01(c, self.sub_seed(3));
                    if r1 > 0.35 {
                        continue; // only some cells get a crater
                    }
                    let jitter = Vec3::new(
                        hash01(c, self.sub_seed(4)),
                        hash01(c, self.sub_seed(5)),
                        hash01(c, self.sub_seed(6)),
                    );
                    let centre = (c + jitter).normalize() * scale;
                    let size = 0.12 + 0.35 * hash01(c, self.sub_seed(7)); // in lattice units
                    let dist = (p - centre).length() / size;
                    if dist < 1.3 {
                        let depth = size * 18.0;
                        // Bowl with a raised rim.
                        let bowl = if dist < 1.0 { dist * dist - 1.0 } else { 0.0 };
                        let rim = (1.0 - ((dist - 1.0) / 0.3).powi(2)).max(0.0) * 0.25;
                        h += depth * (bowl + rim);
                    }
                }
            }
        }
        h
    }

    /// Layer boundary radii in direction `dir`: `[core, mantle top, basalt
    /// top, anorthosite top]`. Above the anorthosite top comes regolith up to
    /// the base surface.
    pub fn layer_tops(&self, dir: DVec3, base_height: f32) -> [f32; 4] {
        let d = dir.as_vec3();
        let wobble = |k: u32, scale: f32| fbm(d * (self.radius / scale), self.sub_seed(k), 3);
        let core = self.core_radius;
        let mantle = self.mantle_radius + 25.0 * wobble(10, 300.0);
        let crust = base_height - mantle;
        let regolith_depth = 3.5 + 2.5 * wobble(12, 60.0);
        let deep_basalt = mantle + crust * (0.45 + 0.1 * wobble(11, 250.0));
        // In a mare the basalt rises to just under the regolith.
        let mare_basalt = base_height - regolith_depth - 0.5;
        // Fully raised over most of a mare, sloping down at its edges.
        let m = (self.mare(dir) / 0.7).min(1.0);
        let basalt = deep_basalt + (mare_basalt - deep_basalt).max(0.0) * m;
        let anorth = (base_height - regolith_depth).max(basalt + 0.5);
        [core, mantle, basalt, anorth]
    }

    /// Bedrock material at radius `r` in direction `dir` (ignoring any edits).
    pub fn material_at(&self, dir: DVec3, r: f32, base_height: f32) -> Material {
        let [core, mantle, basalt, anorth] = self.layer_tops(dir, base_height);
        if r <= core {
            Material::Core
        } else if r <= mantle {
            Material::Mantle
        } else if r <= basalt {
            Material::Basalt
        } else if r <= anorth {
            Material::Anorthosite
        } else {
            Material::Regolith
        }
    }

    /// Ore fractions at world point `p` (planet-centred) of material `m`.
    /// Each kind of ore only occurs in the host rocks that make sense for it.
    pub fn ores_at(&self, p: Vec3, m: Material) -> Ores {
        let hosts = |k: OreKind| match k {
            OreKind::Iron => matches!(
                m,
                Material::Anorthosite | Material::Basalt | Material::Mantle
            ),
            OreKind::Ilmenite => m == Material::Basalt,
            OreKind::Ice => matches!(m, Material::Regolith | Material::Anorthosite),
        };
        let mut g = [0.0f32; 3];
        for d in &self.deposits {
            if hosts(d.kind) {
                g[d.kind.index()] += d.grade_at(p);
            }
        }
        let total: f32 = g.iter().sum();
        if total > 0.9 {
            g.iter_mut().for_each(|x| *x *= 0.9 / total);
        }
        Ores {
            iron: g[0],
            ilmenite: g[1],
            ice: g[2],
        }
    }
}

fn smoothstep(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn hash01(c: Vec3, seed: u32) -> f32 {
    let mut h = seed
        ^ (c.x as i32 as u32).wrapping_mul(0x8da6_b343)
        ^ (c.y as i32 as u32).wrapping_mul(0xd816_3841)
        ^ (c.z as i32 as u32).wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    (h & 0x00ff_ffff) as f32 / 16_777_216.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maria_cover_some_ground_and_bring_basalt_up() {
        let s = PlanetSpec::starter_moon(1234);
        let mut rng = 0x1234_5678u64;
        let mut next = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0
        };
        let (mut mare, n) = (0, 4000);
        for _ in 0..n {
            let dir = DVec3::new(next(), next(), next()).normalize();
            if s.mare(dir) > 0.9 {
                mare += 1;
                let h = s.base_height(dir);
                assert_eq!(s.material_at(dir, h - 12.0, h), Material::Basalt);
            }
        }
        let f = mare as f32 / n as f32;
        assert!((0.08..0.35).contains(&f), "mare fraction {f}");
        // Shallow ilmenite, reachable by drills and the scanner.
        assert!(
            s.deposits
                .iter()
                .any(|d| d.kind == OreKind::Ilmenite && d.top_depth < 30.0)
        );
    }

    #[test]
    fn layers_are_ordered() {
        let s = PlanetSpec::starter_moon(7);
        for k in 0..500 {
            let t = k as f64 * 0.37;
            let dir = DVec3::new(t.sin() * t.cos(), (t * 0.7).cos(), (t * 1.3).sin()).normalize();
            let base = s.base_height(dir);
            let [c, m, b, a] = s.layer_tops(dir, base);
            assert!(
                c < m && m < b && b < a && a < base,
                "{c} {m} {b} {a} {base}"
            );
            assert!(
                (base - s.radius).abs() < 80.0,
                "base height {base} far from radius"
            );
        }
    }
}

#[cfg(test)]
mod moon_tests {
    use super::*;

    #[test]
    fn the_dark_moon_is_mostly_mare_and_rich_in_titanium_and_ice() {
        let starter = PlanetSpec::starter_moon(7);
        let dark = PlanetSpec::dark_moon(8);
        let mare_share = |s: &PlanetSpec| {
            let mut n = 0;
            let total = 2000;
            for i in 0..total {
                // A Fibonacci sphere of directions.
                let y = 1.0 - 2.0 * (i as f64 + 0.5) / total as f64;
                let r = (1.0 - y * y).sqrt();
                let a = i as f64 * 2.399_963;
                if s.mare(DVec3::new(r * a.cos(), y, r * a.sin())) > 0.5 {
                    n += 1;
                }
            }
            n as f64 / total as f64
        };
        let (d, s) = (mare_share(&dark), mare_share(&starter));
        assert!(d > 0.5 && s < 0.3, "{d} {s}");
        let count = |s: &PlanetSpec, k: OreKind| s.deposits.iter().filter(|d| d.kind == k).count();
        assert!(count(&dark, OreKind::Ilmenite) > count(&starter, OreKind::Ilmenite));
        assert!(count(&dark, OreKind::Ice) > count(&starter, OreKind::Ice));
        assert!(count(&dark, OreKind::Iron) < count(&starter, OreKind::Iron));
        // Ice on the dark moon reaches the equator.
        assert!(
            dark.deposits
                .iter()
                .any(|d| d.kind == OreKind::Ice && d.centre.normalize().y.abs() < 0.4)
        );
    }
}
