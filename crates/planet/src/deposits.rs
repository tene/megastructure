//! Ore deposits: discrete bodies placed from the world seed.
//!
//! Each planet gets a handful of large, low-grade ore bodies with richer
//! cores, plus many small, high-grade pockets. Deposits only hold ore inside
//! the host rocks that make sense for them (ilmenite in basalt, ice in cold
//! polar ground, and so on). Shallow deposits leave hints on the surface:
//! rust-stained ground above iron, like real gossans, and frost above ice.

use crate::noise::{gradient3, smoothstep};
use glam::{DVec3, Vec3};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OreKind {
    Iron,
    Ilmenite,
    Ice,
}

impl OreKind {
    pub const ALL: [OreKind; 3] = [OreKind::Iron, OreKind::Ilmenite, OreKind::Ice];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn name(self) -> &'static str {
        match self {
            OreKind::Iron => "Iron ore",
            OreKind::Ilmenite => "Ilmenite",
            OreKind::Ice => "Water ice",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Deposit {
    pub kind: OreKind,
    /// Planet-centred position of the richest point.
    pub centre: Vec3,
    /// Horizontal radius in metres.
    pub radius: f32,
    /// Ore fraction at the core.
    pub grade: f32,
    /// Vertical squash: 1 is round, 3 is a flat lens a third as tall as wide.
    pub flatten: f32,
    /// Depth of the deposit's top below the original surface, in metres.
    pub top_depth: f32,
    noise_seed: u32,
}

impl Deposit {
    /// Ore fraction this deposit contributes at `p`.
    pub fn grade_at(&self, p: Vec3) -> f32 {
        let v = p - self.centre;
        let reach = self.radius * 1.45;
        if v.length_squared() > reach * reach {
            return 0.0;
        }
        let up = self.centre.normalize();
        let radial = v.dot(up);
        let lateral = v - up * radial;
        let mut d =
            (lateral.length_squared() + (radial * self.flatten).powi(2)).sqrt() / self.radius;
        // Lumpy, irregular outlines rather than perfect ellipsoids.
        d *= 1.0 + 0.4 * gradient3(p / (self.radius * 0.45), self.noise_seed);
        let s = smoothstep(1.0, 0.2, d);
        self.grade * s * s
    }

    /// Surface hint strength (0..1) in direction `dir` for a deposit whose
    /// top is shallow enough to show. Like a real gossan, the stain spreads
    /// wider than the deposit, more so the deeper it is.
    fn hint_at(&self, dir: Vec3, surface_r: f32, show_depth: f32) -> f32 {
        if self.top_depth > show_depth {
            return 0.0;
        }
        let spread = self.radius * 1.2 + 12.0 + 0.6 * self.top_depth;
        let lateral = dir.angle_between(self.centre.normalize()) * surface_r;
        if lateral > spread * 1.5 {
            return 0.0;
        }
        let shallow = 1.0 - 0.7 * self.top_depth / show_depth;
        let n = gradient3(dir * surface_r / 8.0, self.noise_seed ^ 0x5555);
        shallow * smoothstep(1.2, 0.3, lateral / spread + 0.35 * n)
    }

    /// Sensor signal from this deposit at `pos`: grows with grade and size,
    /// falls off with the cube of distance, like a magnetic anomaly.
    fn signal_at(&self, pos: Vec3) -> f32 {
        let d = pos.distance(self.centre).max(self.radius);
        self.grade * (self.radius / d).powi(3)
    }
}

/// Surface hints at a point: how strongly the ground shows rust and frost.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceHints {
    pub rust: f32,
    pub frost: f32,
    /// Dark mare ground (set by the planet, not by deposits).
    pub mare: f32,
}

/// Small deterministic random generator (SplitMix64).
struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn f32(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f32()
    }

    /// Uniform direction with |latitude sine| in `[lat_lo, lat_hi]`.
    fn dir(&mut self, lat_lo: f32, lat_hi: f32) -> DVec3 {
        let y = self.range(lat_lo, lat_hi) * if self.f32() < 0.5 { 1.0 } else { -1.0 };
        let phi = self.range(0.0, std::f32::consts::TAU);
        let s = (1.0 - y * y).max(0.0).sqrt();
        DVec3::new((s * phi.cos()) as f64, y as f64, (s * phi.sin()) as f64)
    }
}

/// What kind of deposit to place, and how many per square kilometre.
struct Recipe {
    kind: OreKind,
    per_km2: f32,
    radius: (f32, f32),
    depth: (f32, f32),
    grade: (f32, f32),
    flatten: f32,
    lat: (f32, f32),
    /// Only in maria, where basalt comes up near the surface.
    mare_only: bool,
}

const RECIPES: [Recipe; 5] = [
    // Large, low-grade iron bodies in the crust.
    Recipe {
        kind: OreKind::Iron,
        per_km2: 1.2,
        radius: (30.0, 70.0),
        depth: (15.0, 100.0),
        grade: (0.3, 0.45),
        flatten: 1.3,
        lat: (0.0, 0.85),
        mare_only: false,
    },
    // Small, rich iron pockets: worth chasing.
    Recipe {
        kind: OreKind::Iron,
        per_km2: 5.0,
        radius: (3.0, 9.0),
        depth: (2.0, 40.0),
        grade: (0.7, 0.85),
        flatten: 1.0,
        lat: (0.0, 0.9),
        mare_only: false,
    },
    // Big ilmenite (titanium) bodies, deep in the basalt.
    Recipe {
        kind: OreKind::Ilmenite,
        per_km2: 0.6,
        radius: (60.0, 120.0),
        depth: (150.0, 290.0),
        grade: (0.22, 0.32),
        flatten: 1.6,
        lat: (0.0, 0.9),
        mare_only: false,
    },
    // Shallow, lower-grade ilmenite in mare basalt, like the high-titanium
    // basalts of the Moon's maria.
    Recipe {
        kind: OreKind::Ilmenite,
        per_km2: 2.0,
        radius: (12.0, 30.0),
        depth: (8.0, 30.0),
        grade: (0.12, 0.2),
        flatten: 1.5,
        lat: (0.0, 0.9),
        mare_only: true,
    },
    // Ice lenses in cold polar ground.
    Recipe {
        kind: OreKind::Ice,
        per_km2: 0.9,
        radius: (18.0, 45.0),
        depth: (4.0, 22.0),
        grade: (0.5, 0.7),
        flatten: 3.0,
        lat: (0.62, 0.97),
        mare_only: false,
    },
];

/// How much of each kind of ore a planet has, relative to the starter
/// moon.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OreMix {
    pub iron: f32,
    pub ilmenite: f32,
    pub ice: f32,
    /// Ice at every latitude, not only in cold polar ground.
    pub ice_anywhere: bool,
}

impl Default for OreMix {
    fn default() -> Self {
        OreMix {
            iron: 1.0,
            ilmenite: 1.0,
            ice: 1.0,
            ice_anywhere: false,
        }
    }
}

impl OreMix {
    fn abundance(&self, kind: OreKind) -> f32 {
        match kind {
            OreKind::Iron => self.iron,
            OreKind::Ilmenite => self.ilmenite,
            OreKind::Ice => self.ice,
        }
    }
}

/// Places a planet's deposits. `base_height` gives the original surface
/// radius in a direction.
pub fn generate(
    seed: u32,
    radius: f32,
    mix: OreMix,
    base_height: impl Fn(DVec3) -> f32,
    mare: impl Fn(DVec3) -> f32,
) -> Vec<Deposit> {
    let mut rng = Rng(seed as u64 ^ 0xd1b5_4a32_d192_ed03);
    let area_km2 = 4.0 * std::f32::consts::PI * (radius / 1000.0).powi(2);
    let mut out = Vec::new();
    for r in &RECIPES {
        let count = (r.per_km2 * mix.abundance(r.kind) * area_km2).round() as usize;
        let lat = if r.kind == OreKind::Ice && mix.ice_anywhere {
            (0.0, r.lat.1)
        } else {
            r.lat
        };
        for _ in 0..count {
            let mut dir = rng.dir(lat.0, lat.1);
            if r.mare_only {
                let mut tries = 0;
                while mare(dir) < 0.8 && tries < 200 {
                    dir = rng.dir(lat.0, lat.1);
                    tries += 1;
                }
                if mare(dir) < 0.8 {
                    continue;
                }
            }
            let size = rng.range(r.radius.0, r.radius.1);
            let depth = rng.range(r.depth.0, r.depth.1).min(radius * 0.4);
            let surface = base_height(dir);
            out.push(Deposit {
                kind: r.kind,
                centre: dir.as_vec3() * (surface - depth),
                radius: size,
                grade: rng.range(r.grade.0, r.grade.1),
                flatten: r.flatten,
                top_depth: (depth - size / r.flatten).max(0.0),
                noise_seed: rng.next_u64() as u32,
            });
        }
    }
    out
}

/// Surface hints in direction `dir` at surface radius `surface_r`.
pub fn surface_hints(deposits: &[Deposit], dir: Vec3, surface_r: f32) -> SurfaceHints {
    let mut h = SurfaceHints::default();
    for d in deposits {
        match d.kind {
            OreKind::Iron => h.rust += d.hint_at(dir, surface_r, 45.0),
            OreKind::Ice => h.frost += d.hint_at(dir, surface_r, 25.0),
            OreKind::Ilmenite => {}
        }
    }
    h.rust = h.rust.min(1.0);
    h.frost = h.frost.min(1.0);
    h
}

/// The strongest sensor anomaly near a point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anomaly {
    pub kind: OreKind,
    /// Planet-centred position of the deposit's core.
    pub centre: Vec3,
    pub distance: f32,
    /// Relative signal strength; above ~0.02 is strong.
    pub strength: f32,
}

/// Finds the deposit with the strongest signal at `pos`, within `range`
/// metres. Signals below `threshold` are ignored.
pub fn strongest_anomaly(
    deposits: &[Deposit],
    pos: Vec3,
    range: f32,
    threshold: f32,
) -> Option<Anomaly> {
    deposits
        .iter()
        .filter(|d| d.centre.distance_squared(pos) < range * range)
        .map(|d| (d, d.signal_at(pos)))
        .filter(|&(_, s)| s >= threshold)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(d, s)| Anomaly {
            kind: d.kind,
            centre: d.centre,
            distance: pos.distance(d.centre),
            strength: s,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_is_deterministic_and_sized() {
        let a = generate(5, 1000.0, OreMix::default(), |_| 1000.0, |_| 1.0);
        let b = generate(5, 1000.0, OreMix::default(), |_| 1000.0, |_| 1.0);
        assert_eq!(a, b);
        // About 10 per km^2 on a 12.6 km^2 moon.
        assert!(a.len() > 95 && a.len() < 165, "{}", a.len());
        assert!(a.iter().any(|d| d.kind == OreKind::Ice));
        assert!(
            a.iter()
                .filter(|d| d.kind == OreKind::Ice)
                .all(|d| (d.centre.y / d.centre.length()).abs() > 0.6)
        );
    }

    #[test]
    fn anomalies_point_at_nearby_deposits() {
        let deps = generate(9, 1000.0, OreMix::default(), |_| 1000.0, |_| 1.0);
        let d = deps.iter().find(|d| d.radius > 20.0).unwrap();
        let above = d.centre.normalize() * 1000.0;
        let a = strongest_anomaly(&deps, above, 300.0, 1e-4).expect("signal above a deposit");
        assert!(a.centre.distance(d.centre) < 1e-3 || a.strength >= d.signal_at(above));
        assert!(strongest_anomaly(&deps, above, 300.0, 10.0).is_none());
    }

    #[test]
    fn deposits_are_rich_inside_and_empty_outside() {
        for d in generate(9, 1000.0, OreMix::default(), |_| 1000.0, |_| 1.0) {
            assert!(d.grade_at(d.centre) > 0.5 * d.grade, "{d:?}");
            let far = d.centre + d.centre.any_orthonormal_vector() * d.radius * 2.0;
            assert_eq!(d.grade_at(far), 0.0);
        }
    }
}
