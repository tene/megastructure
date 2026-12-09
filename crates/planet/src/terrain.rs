//! A planet's live state: base terrain from its [`PlanetSpec`] plus sparse
//! edits, with digging, dumping, yields and mass bookkeeping.
//!
//! Each fine-grid sample stores two numbers when it has been edited:
//! `cut` (metres removed below the original surface, never negative) and
//! `fill` (metres of rubble dumped on top of the cut). So
//! `height = base - cut + fill`, and anything between `base - cut` and the
//! surface is rubble. Undug samples store nothing.
//!
//! Pits too big to store sample by sample (a swarm stripping a whole region)
//! are [`Excavation`]s: a flat floor with terraced walls, described by a few
//! numbers. The surface is the lower of the sample edits and every
//! excavation, so an excavation costs nothing to store however large it is.

use crate::cube::{self, Face};
use crate::deposits::OreKind;
use crate::geology::{Material, PlanetSpec, Resource};
use glam::{DVec3, Vec3};
use std::collections::HashMap;

/// Samples per edit-tile edge.
pub const EDIT_TILE: u32 = 64;
const EDIT_TILE_LEN: usize = (EDIT_TILE * EDIT_TILE) as usize;

/// Real gravitational constant (m^3 kg^-1 s^-2), for reference.
pub const REAL_G: f64 = 6.674e-11;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SampleEdit {
    pub cut: f32,
    pub fill: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct EditTileKey {
    face: Face,
    tx: u32,
    ty: u32,
}

/// Resource amounts in kilograms.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Yield(pub [f64; Resource::COUNT]);

impl Yield {
    pub fn get(&self, r: Resource) -> f64 {
        self.0[r.index()]
    }
    pub fn add(&mut self, r: Resource, kg: f64) {
        self.0[r.index()] += kg;
    }
    pub fn add_all(&mut self, other: &Yield) {
        for (a, b) in self.0.iter_mut().zip(other.0) {
            *a += b;
        }
    }
    pub fn total(&self) -> f64 {
        self.0.iter().sum()
    }
}

/// What an edit did.
#[derive(Clone, Debug, Default)]
pub struct EditResult {
    /// Material removed, by resource (for digs).
    pub mined: Yield,
    /// Rubble placed, in kg (for dumps).
    pub placed_kg: f64,
    /// Number of grid samples changed.
    pub samples_changed: usize,
    /// Direction and angular radius (radians) of the affected cap, for
    /// rebuilding meshes.
    pub affected_dir: DVec3,
    pub affected_angle: f64,
}

/// The richest point a scan found for one kind of ore.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScanHit {
    pub grade: f32,
    pub point: Vec3,
    /// Distance below the scanned surface point, in metres.
    pub depth: f32,
}

/// What a scan found, indexed by [`OreKind::index`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScanResult {
    pub best: [Option<ScanHit>; 3],
}

impl ScanResult {
    pub fn get(&self, kind: OreKind) -> Option<ScanHit> {
        self.best[kind.index()]
    }
}

/// A large pit described by its shape rather than per sample: a flat floor
/// `radius` metres across (measured along the original surface) at
/// `floor` metres from the planet centre, with terraced walls rising from
/// its edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Excavation {
    /// Unit vector to the pit centre.
    pub centre: DVec3,
    pub radius: f32,
    pub floor: f32,
}

/// Terraced wall of an excavation: 10 m faces at about 63 degrees, then
/// 5 m ledges, like a large open-pit mine.
const EXCAVATION_WALL: Band = Band {
    bottom: 0.0,
    top: f32::INFINITY,
    slope: 2.0,
    bench_h: 10.0,
    bench_w: 5.0,
};

impl Excavation {
    /// Surface radius of the pit (ignoring the ground around it).
    pub fn surface(&self, dir: DVec3, planet_radius: f32) -> f32 {
        let run = dir.angle_between(self.centre) as f32 * planet_radius - self.radius;
        if run <= 0.0 {
            self.floor
        } else {
            self.floor + EXCAVATION_WALL.rise_for(run)
        }
    }

    /// Angle from the centre within which the walls are below `top`.
    pub fn reach_angle(&self, top: f32, planet_radius: f32) -> f64 {
        ((self.radius + EXCAVATION_WALL.run_for(top - self.floor)) / planet_radius) as f64
    }
}

#[derive(Clone, Copy, Debug)]
struct ExcavationSlot {
    id: u32,
    exc: Excavation,
    /// Cosine of the angle beyond which the pit is above any ground.
    cos_reach: f64,
}

pub struct Planet {
    pub spec: PlanetSpec,
    edits: HashMap<EditTileKey, Box<[SampleEdit; EDIT_TILE_LEN]>>,
    excavations: Vec<ExcavationSlot>,
    /// Molten core pumped out so far, kg.
    core_drained: f64,
    initial_mass: f64,
    /// Mass added minus mass removed since creation, kg.
    mass_change: f64,
    /// Gravitational constant chosen so the undug planet has
    /// `spec.surface_gravity` at its mean radius.
    game_g: f64,
    /// How big the planet is now, as a fraction of its original size: a
    /// swarm taking the whole planet apart shrinks it evenly. Every shape
    /// is kept in model space (the planet as made) and scaled by this.
    scale: f32,
}

impl EditResult {
    /// The same edit on a planet scaled by `s`: masses scale with volume.
    fn scaled(mut self, s: f32) -> Self {
        let k = (s as f64).powi(3);
        let mut mined = Yield::default();
        for r in Resource::ALL {
            mined.add(r, self.mined.get(r) * k);
        }
        self.mined = mined;
        self.placed_kg *= k;
        self
    }
}

impl Planet {
    pub fn new(spec: PlanetSpec) -> Self {
        let initial_mass = estimate_mass(&spec, 64);
        let r = spec.radius as f64;
        let game_g = spec.surface_gravity as f64 * r * r / initial_mass;
        Self {
            spec,
            edits: HashMap::new(),
            excavations: Vec::new(),
            core_drained: 0.0,
            initial_mass,
            mass_change: 0.0,
            game_g,
            scale: 1.0,
        }
    }

    /// How big the planet is now, as a fraction of its original size.
    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// Shrinks (or restores) the planet to `scale` of its original size.
    pub fn set_scale(&mut self, scale: f32) {
        self.scale = scale.clamp(1e-3, 1.0);
    }

    /// The scale after taking `kg` more off the whole planet evenly.
    pub fn scale_without(&self, kg: f64) -> f32 {
        let m = self.mass();
        if m <= 0.0 {
            return self.scale;
        }
        let left = ((m - kg) / m).max(0.0);
        self.scale * left.cbrt() as f32
    }

    /// Mean radius now, m.
    pub fn radius(&self) -> f32 {
        self.spec.radius * self.scale
    }

    pub fn n(&self) -> u32 {
        self.spec.grid_n
    }

    pub fn initial_mass(&self) -> f64 {
        self.initial_mass
    }

    pub fn mass(&self) -> f64 {
        (self.initial_mass + self.mass_change) * (self.scale as f64).powi(3)
    }

    /// Mass of the molten core when the planet was made, kg.
    pub fn initial_core_mass(&self) -> f64 {
        let r = self.spec.core_radius as f64;
        4.0 / 3.0 * std::f64::consts::PI * r * r * r * Material::Core.density()
    }

    /// Molten core left, kg.
    pub fn core_mass(&self) -> f64 {
        (self.initial_core_mass() - self.core_drained).max(0.0)
    }

    /// Radius of what's left of the molten core. Pumping the core lowers
    /// it: the melt stays a sphere and the space above it is left empty.
    pub fn core_radius_now(&self) -> f32 {
        let v = self.core_mass() / Material::Core.density();
        (v * 3.0 / (4.0 * std::f64::consts::PI)).cbrt() as f32
    }

    /// Pumps up to `kg` of molten core out through an excavation that has
    /// reached it, and lowers that excavation's floor to follow the melt
    /// down. Returns what came out (as core metal) plus any wall the
    /// deeper floor cut away.
    pub fn tap_core(&mut self, id: u32, kg: f64) -> EditResult {
        let Some(slot) = self.excavations.iter().find(|s| s.id == id).copied() else {
            return EditResult::default();
        };
        if slot.exc.floor > self.core_radius_now() + 0.01 {
            return EditResult::default();
        }
        let kg = kg.clamp(0.0, self.core_mass());
        self.core_drained += kg;
        self.mass_change -= kg;
        let floor = self.core_radius_now();
        let mut res = self.excavate(id, slot.exc.centre, slot.exc.radius, floor);
        res.mined.add(Resource::CoreMetal, kg);
        if kg > 0.0 {
            res.samples_changed = res.samples_changed.max(1);
            res.affected_dir = slot.exc.centre;
            res.affected_angle = res.affected_angle.max(
                slot.exc
                    .reach_angle(self.ground_ceiling(), self.spec.radius),
            );
        }
        res
    }

    /// Fraction of the original mass that has been removed.
    pub fn fraction_removed(&self) -> f64 {
        (1.0 - self.mass() / self.initial_mass).max(0.0)
    }

    pub fn game_g(&self) -> f64 {
        self.game_g
    }

    /// Gravitational acceleration at distance `r` from the centre (for points
    /// outside most of the mass, which is good enough on the surface).
    pub fn gravity_at(&self, r: f64) -> f64 {
        self.game_g * self.mass() / (r * r)
    }

    /// Escape velocity from distance `r`, m/s. Launch cost per kg scales with
    /// its square, so it drops as the planet is eaten.
    pub fn escape_velocity(&self, r: f64) -> f64 {
        (2.0 * self.game_g * self.mass() / r).sqrt()
    }

    /// The stored edit at a sample, ignoring excavations. See
    /// [`Planet::edit_at`] for the effective one.
    pub fn sample_edit(&self, face: Face, i: u32, j: u32) -> SampleEdit {
        let key = EditTileKey {
            face,
            tx: i / EDIT_TILE,
            ty: j / EDIT_TILE,
        };
        match self.edits.get(&key) {
            Some(t) => t[((j % EDIT_TILE) * EDIT_TILE + (i % EDIT_TILE)) as usize],
            None => SampleEdit::default(),
        }
    }

    fn sample_edit_mut(&mut self, face: Face, i: u32, j: u32) -> &mut SampleEdit {
        let key = EditTileKey {
            face,
            tx: i / EDIT_TILE,
            ty: j / EDIT_TILE,
        };
        let tile = self
            .edits
            .entry(key)
            .or_insert_with(|| Box::new([SampleEdit::default(); EDIT_TILE_LEN]));
        &mut tile[((j % EDIT_TILE) * EDIT_TILE + (i % EDIT_TILE)) as usize]
    }

    /// Number of edit tiles in memory (for stats).
    pub fn edit_tile_count(&self) -> usize {
        self.edits.len()
    }

    /// Highest ground any excavation can cut into.
    fn ground_ceiling(&self) -> f32 {
        self.spec.radius + self.spec.relief * 2.0 + 10.0
    }

    /// The lowest excavation surface in direction `dir` (infinite outside
    /// every excavation).
    pub fn excavation_cap(&self, dir: DVec3) -> f32 {
        let mut cap = f32::INFINITY;
        for s in &self.excavations {
            if dir.dot(s.exc.centre) >= s.cos_reach {
                cap = cap.min(s.exc.surface(dir, self.spec.radius));
            }
        }
        cap
    }

    /// The excavations so far, by id.
    pub fn excavations(&self) -> impl Iterator<Item = (u32, &Excavation)> {
        self.excavations.iter().map(|s| (s.id, &s.exc))
    }

    /// The edit at a sample with excavations folded in: the cut reaches
    /// down to any excavation below the stored surface.
    fn effective(e: SampleEdit, base: f32, cap: f32) -> SampleEdit {
        let bedrock = (base - e.cut).min(cap);
        let surface = (base - e.cut + e.fill).min(cap);
        SampleEdit {
            cut: base - bedrock,
            fill: surface - bedrock,
        }
    }

    /// The effective edit at sample `(i, j)`, excavations included.
    pub fn edit_at(&self, face: Face, i: u32, j: u32) -> SampleEdit {
        let e = self.sample_edit(face, i, j);
        if self.excavations.is_empty() {
            return e;
        }
        let dir = cube::sample_dir(face, i as f64, j as f64, self.n());
        let cap = self.excavation_cap(dir);
        if cap.is_infinite() {
            return e;
        }
        Self::effective(e, self.spec.base_height(dir), cap)
    }

    /// Surface radius at grid sample `(i, j)` on `face`.
    pub fn sample_height(&self, face: Face, i: u32, j: u32) -> f32 {
        let dir = cube::sample_dir(face, i as f64, j as f64, self.n());
        let e = self.sample_edit(face, i, j);
        let h = self.spec.base_height(dir) - e.cut + e.fill;
        if self.excavations.is_empty() {
            h
        } else {
            h.min(self.excavation_cap(dir))
        }
    }

    /// Surface radius in an arbitrary direction, as the planet is now.
    pub fn height_at_dir(&self, dir: DVec3) -> f32 {
        self.model_height_at_dir(dir) * self.scale
    }

    /// Surface radius in an arbitrary direction (bilinear between samples),
    /// in model space.
    pub fn model_height_at_dir(&self, dir: DVec3) -> f32 {
        let n = self.n();
        let (face, a, b) = cube::dir_to_face_param(dir.normalize());
        let gi = cube::param_to_grid(a, n).clamp(0.0, n as f64);
        let gj = cube::param_to_grid(b, n).clamp(0.0, n as f64);
        let i0 = (gi.floor() as u32).min(n - 1);
        let j0 = (gj.floor() as u32).min(n - 1);
        let fx = (gi - i0 as f64) as f32;
        let fy = (gj - j0 as f64) as f32;
        let h00 = self.sample_height(face, i0, j0);
        let h10 = self.sample_height(face, i0 + 1, j0);
        let h01 = self.sample_height(face, i0, j0 + 1);
        let h11 = self.sample_height(face, i0 + 1, j0 + 1);
        let top = h00 + (h10 - h00) * fx;
        let bot = h01 + (h11 - h01) * fx;
        top + (bot - top) * fy
    }

    /// Material at world point `p` (planet-centred), taking edits into
    /// account. Returns `None` above the surface.
    pub fn material_at_point(&self, p: Vec3) -> Option<Material> {
        self.model_material_at_point(p / self.scale)
    }

    /// [`Planet::material_at_point`] in model space.
    fn model_material_at_point(&self, p: Vec3) -> Option<Material> {
        let dir = p.as_dvec3().normalize();
        let r = p.length();
        let (face, i, j) = self.nearest_sample(dir);
        let base = self.spec.base_height(dir);
        let e = Self::effective(self.sample_edit(face, i, j), base, self.excavation_cap(dir));
        let floor = base - e.cut;
        if r > floor + e.fill {
            None
        } else if r > floor {
            Some(Material::Rubble)
        } else {
            Some(self.spec.material_at(dir, r, base))
        }
    }

    fn nearest_sample(&self, dir: DVec3) -> (Face, u32, u32) {
        let n = self.n();
        let (face, a, b) = cube::dir_to_face_param(dir);
        let i = cube::param_to_grid(a, n).round().clamp(0.0, n as f64) as u32;
        let j = cube::param_to_grid(b, n).round().clamp(0.0, n as f64) as u32;
        (face, i, j)
    }

    /// First point where a ray hits the surface, if within `max_dist`.
    pub fn raycast(&self, origin: Vec3, dir: Vec3, max_dist: f32) -> Option<Vec3> {
        let dir = dir.normalize();
        let below = |p: Vec3| p.length() <= self.height_at_dir(p.as_dvec3());
        if below(origin) {
            return Some(origin);
        }
        let step = 0.25;
        let mut t = 0.0;
        while t < max_dist {
            let t1 = (t + step).min(max_dist);
            if below(origin + dir * t1) {
                let (mut lo, mut hi) = (t, t1);
                for _ in 0..12 {
                    let mid = 0.5 * (lo + hi);
                    if below(origin + dir * mid) {
                        hi = mid
                    } else {
                        lo = mid
                    }
                }
                return Some(origin + dir * hi);
            }
            t = t1;
        }
        None
    }

    /// Prospecting scan: looks into the ground from surface point `surface`
    /// along `dir`, in a cone about 20 degrees wide, up to `range` metres
    /// deep, and reports the richest ore of each kind it passes through.
    pub fn scan(&self, surface: Vec3, dir: Vec3, range: f32) -> ScanResult {
        let s = self.scale;
        let mut res = self.model_scan(surface / s, dir, range / s);
        for hit in res.best.iter_mut().flatten() {
            hit.point *= s;
            hit.depth *= s;
        }
        res
    }

    fn model_scan(&self, surface: Vec3, dir: Vec3, range: f32) -> ScanResult {
        let dir = dir.normalize();
        let side = dir.any_orthonormal_vector();
        let side2 = dir.cross(side);
        let mut rays = vec![dir];
        for ring in [0.12f32, 0.24] {
            for k in 0..6 {
                let phi = k as f32 / 6.0 * std::f32::consts::TAU + ring * 10.0;
                rays.push((dir + (side * phi.cos() + side2 * phi.sin()) * ring).normalize());
            }
        }
        let mut res = ScanResult::default();
        let steps = (range / 1.5).ceil() as usize;
        for ray in rays {
            for s in 1..=steps {
                let t = s as f32 * range / steps as f32;
                let p = surface + ray * t;
                let Some(mat) = self.model_material_at_point(p) else {
                    continue;
                };
                let ores = self.spec.ores_at(p, mat);
                for (kind, grade) in [
                    (OreKind::Iron, ores.iron),
                    (OreKind::Ilmenite, ores.ilmenite),
                    (OreKind::Ice, ores.ice),
                ] {
                    let slot = &mut res.best[kind.index()];
                    if grade > 0.01 && slot.is_none_or(|h| grade > h.grade) {
                        *slot = Some(ScanHit {
                            grade,
                            point: p,
                            depth: t,
                        });
                    }
                }
            }
        }
        res
    }

    /// The strongest ore anomaly a sensor at `pos` picks up within `range`.
    pub fn anomaly(&self, pos: Vec3, range: f32) -> Option<crate::deposits::Anomaly> {
        let s = self.scale;
        crate::deposits::strongest_anomaly(&self.spec.deposits, pos / s, range / s, 1e-4)
    }

    /// Every grid sample within `angle` radians of `centre`, as
    /// `(face, i, j, dir)`.
    fn samples_in_cap(&self, centre: DVec3, angle: f64) -> Vec<(Face, u32, u32, DVec3)> {
        self.samples_in_cap_strided(centre, angle, 1)
    }

    /// Like [`Planet::samples_in_cap`], but only every `stride`th sample in
    /// each direction.
    fn samples_in_cap_strided(
        &self,
        centre: DVec3,
        angle: f64,
        stride: u32,
    ) -> Vec<(Face, u32, u32, DVec3)> {
        let n = self.n();
        let cos_max = angle.cos();
        let mut out = Vec::new();
        // Points around the cap's rim, used to find each face's bounding box.
        let tangent = centre.any_orthonormal_vector();
        let bitangent = centre.cross(tangent);
        let mut rim = vec![centre];
        for k in 0..32 {
            let phi = k as f64 / 32.0 * std::f64::consts::TAU;
            let off = (tangent * phi.cos() + bitangent * phi.sin()) * angle.sin();
            rim.push((centre * angle.cos() + off).normalize());
        }
        for face in Face::ALL {
            let mut lo = (f64::MAX, f64::MAX);
            let mut hi = (f64::MIN, f64::MIN);
            let mut any = false;
            for &d in &rim {
                if let Some((a, b)) = cube::project_to_face(face, d) {
                    any = true;
                    lo = (lo.0.min(a), lo.1.min(b));
                    hi = (hi.0.max(a), hi.1.max(b));
                }
            }
            if !any || lo.0 > 1.0 || lo.1 > 1.0 || hi.0 < -1.0 || hi.1 < -1.0 {
                continue;
            }
            let g = |a: f64| cube::param_to_grid(a.clamp(-1.0, 1.0), n);
            let (i0, i1) = (g(lo.0).floor() as u32, (g(hi.0).ceil() as u32).min(n));
            let (j0, j1) = (g(lo.1).floor() as u32, (g(hi.1).ceil() as u32).min(n));
            let (i0, j0) = (i0 - i0 % stride, j0 - j0 % stride);
            for j in (j0..=j1).step_by(stride as usize) {
                for i in (i0..=i1).step_by(stride as usize) {
                    let d = cube::sample_dir(face, i as f64, j as f64, n);
                    if d.dot(centre) >= cos_max {
                        out.push((face, i, j, d));
                    }
                }
            }
        }
        out
    }

    /// Dig a pit centred on surface point `centre`: a flat floor of radius
    /// `radius` at `depth` metres below `centre`, with walls cut back to each
    /// layer's stable slope (steep in rock, gentle in regolith). Never digs
    /// into the molten core.
    pub fn dig(&mut self, centre: Vec3, radius: f32, depth: f32) -> EditResult {
        let s = self.scale;
        self.model_dig(centre / s, radius / s, depth / s).scaled(s)
    }

    fn model_dig(&mut self, centre: Vec3, radius: f32, depth: f32) -> EditResult {
        let c_dir = centre.as_dvec3().normalize();
        let floor_r = (centre.length() - depth).max(self.spec.core_radius + 0.01);
        let profile = WallProfile::new(&self.spec, c_dir, floor_r);
        self.dig_with(centre, radius, profile)
    }

    /// Dig a narrow, cased shaft: like [`Planet::dig`] but with near-vertical
    /// walls whatever the rock, as a drill rig does.
    pub fn dig_shaft(&mut self, centre: Vec3, radius: f32, depth: f32) -> EditResult {
        let s = self.scale;
        let (centre, radius, depth) = (centre / s, radius / s, depth / s);
        let floor_r = (centre.length() - depth).max(self.spec.core_radius + 0.01);
        let profile = WallProfile::fixed(floor_r, SHAFT_WALL_SLOPE);
        self.dig_with(centre, radius, profile).scaled(s)
    }

    fn dig_with(&mut self, centre: Vec3, radius: f32, profile: WallProfile) -> EditResult {
        let n = self.n();
        let c_dir = centre.as_dvec3().normalize();
        let c_r = centre.length();
        // Assume nearby ground rises at most a little above the centre; higher
        // ground beyond this reach is left for a later dig.
        let reach = radius + profile.run_to(c_r + self.spec.relief * 0.5 + 5.0);
        let angle = (reach / c_r) as f64;
        let mut res = EditResult {
            affected_dir: c_dir,
            affected_angle: angle,
            ..Default::default()
        };

        let candidates = self.samples_in_cap(c_dir, angle);
        let this = &*self;
        let changes: Vec<(Face, u32, u32, SampleEdit, Yield)> =
            par_filter_map(&candidates, |&(face, i, j, d)| {
                let dist = (d.angle_between(c_dir) as f32) * c_r;
                let target = profile.height_at_run(dist - radius);
                let raw = this.sample_edit(face, i, j);
                // Cheap reject before evaluating the terrain noise.
                if target >= this.ground_ceiling() + raw.fill {
                    return None;
                }
                let base = this.spec.base_height(d);
                let e = Self::effective(raw, base, this.excavation_cap(d));
                let h0 = base - e.cut + e.fill;
                if target >= h0 - 1e-4 {
                    return None;
                }
                let omega = cube::sample_solid_angle(i, j, n);
                let floor = base - e.cut;
                let mut mined = Yield::default();
                // Rubble first, then bedrock.
                let rubble_lo = target.max(floor);
                if rubble_lo < h0 {
                    mined.add(
                        Resource::Regolith,
                        shell_mass(omega, rubble_lo, h0, Material::Rubble.density()),
                    );
                }
                if target < floor {
                    column_yield(&this.spec, d, omega, target, floor, base, &mut mined);
                }
                let cut = (base - target).max(e.cut);
                let fill = (target - (base - cut)).max(0.0);
                Some((face, i, j, SampleEdit { cut, fill }, mined))
            });

        for (face, i, j, edit, mined) in changes {
            *self.sample_edit_mut(face, i, j) = edit;
            res.mined.add_all(&mined);
            res.samples_changed += 1;
        }
        self.mass_change -= res.mined.total();
        res
    }

    /// Dump rubble in a mound centred on surface point `centre`: a flat top of
    /// radius `radius` raised `height` metres above `centre`, with sides at
    /// rubble's angle of repose.
    pub fn dump(&mut self, centre: Vec3, radius: f32, height: f32) -> EditResult {
        let s = self.scale;
        self.model_dump(centre / s, radius / s, height / s)
            .scaled(s)
    }

    fn model_dump(&mut self, centre: Vec3, radius: f32, height: f32) -> EditResult {
        let n = self.n();
        let c_dir = centre.as_dvec3().normalize();
        let c_r = centre.length();
        let top_r = c_r + height;
        let slope = Material::Rubble.max_wall_slope();
        let reach = radius + (height + self.spec.relief) / slope;
        let angle = (reach / c_r) as f64;
        let mut res = EditResult {
            affected_dir: c_dir,
            affected_angle: angle,
            ..Default::default()
        };

        let candidates = self.samples_in_cap(c_dir, angle);
        let this = &*self;
        let changes: Vec<(Face, u32, u32, SampleEdit, f64)> =
            par_filter_map(&candidates, |&(face, i, j, d)| {
                let base = this.spec.base_height(d);
                let cap = this.excavation_cap(d);
                let e = Self::effective(this.sample_edit(face, i, j), base, cap);
                let h0 = base - e.cut + e.fill;
                let dist = (d.angle_between(c_dir) as f32) * c_r;
                // Nothing stands above an excavation's walls.
                let target = (top_r - (dist - radius).max(0.0) * slope).min(cap);
                if target <= h0 + 1e-4 {
                    return None;
                }
                let omega = cube::sample_solid_angle(i, j, n);
                let kg = shell_mass(omega, h0, target, Material::Rubble.density());
                Some((
                    face,
                    i,
                    j,
                    SampleEdit {
                        cut: e.cut,
                        fill: e.fill + (target - h0),
                    },
                    kg,
                ))
            });
        for (face, i, j, edit, kg) in changes {
            *self.sample_edit_mut(face, i, j) = edit;
            res.placed_kg += kg;
            res.samples_changed += 1;
        }
        self.mass_change += res.placed_kg;
        res
    }

    /// Creates or deepens excavation `id`. An excavation only ever grows:
    /// the floor never rises and the radius never shrinks, and the floor
    /// stops at the surface of the molten core. Returns what was removed.
    ///
    /// The mass removed is integrated over a sparser grid than the terrain
    /// (about 60 000 columns however big the pit), which is plenty for
    /// bookkeeping.
    pub fn excavate(&mut self, id: u32, centre: DVec3, radius: f32, floor: f32) -> EditResult {
        let centre = centre.normalize();
        let pr = self.spec.radius;
        let mut exc = Excavation {
            centre,
            radius: radius.max(0.0),
            floor: floor.max(self.core_radius_now()),
        };
        let slot = self.excavations.iter().position(|s| s.id == id);
        if let Some(k) = slot {
            let old = self.excavations[k].exc;
            exc.centre = old.centre;
            exc.radius = exc.radius.max(old.radius);
            exc.floor = exc.floor.min(old.floor);
            if exc == old {
                return EditResult::default();
            }
        }
        let top = self.ground_ceiling();
        let angle = exc.reach_angle(top, pr);
        let mut res = EditResult {
            affected_dir: centre,
            affected_angle: angle,
            ..Default::default()
        };

        let n = self.n();
        let samples_est = 6.0 * (n as f64).powi(2) * (1.0 - angle.cos()) / 2.0;
        let stride = ((samples_est / 60_000.0).sqrt().ceil() as u32).clamp(1, n / 4);
        let candidates = self.samples_in_cap_strided(centre, angle, stride);
        let this = &*self;
        let weight = (stride * stride) as f64;
        let mined: Vec<Yield> = par_filter_map(&candidates, |&(face, i, j, d)| {
            let new_s = exc.surface(d, pr);
            if new_s >= top {
                return None;
            }
            let base = this.spec.base_height(d);
            let e = Self::effective(this.sample_edit(face, i, j), base, this.excavation_cap(d));
            let h0 = base - e.cut + e.fill;
            if new_s >= h0 - 1e-4 {
                return None;
            }
            let omega = cube::sample_solid_angle(i, j, n) * weight;
            let floor = base - e.cut;
            let mut y = Yield::default();
            let rubble_lo = new_s.max(floor);
            if rubble_lo < h0 {
                y.add(
                    Resource::Regolith,
                    shell_mass(omega, rubble_lo, h0, Material::Rubble.density()),
                );
            }
            // Below the original core surface, the melt that was there has
            // been pumped out already (see `tap_core`).
            let lo = new_s.max(this.spec.core_radius);
            if lo < floor {
                column_yield(&this.spec, d, omega, lo, floor, base, &mut y);
            }
            if y.total() <= 0.0 {
                return None;
            }
            Some(y)
        });
        for y in mined {
            res.mined.add_all(&y);
            res.samples_changed += 1;
        }
        let new_slot = ExcavationSlot {
            id,
            exc,
            cos_reach: angle.cos(),
        };
        match slot {
            Some(k) => self.excavations[k] = new_slot,
            None => self.excavations.push(new_slot),
        }
        // Mark the change even when the integration grid missed it.
        res.samples_changed = res.samples_changed.max(1);
        self.mass_change -= res.mined.total();
        res
    }
}

/// The shape of a pit wall: how far out from the floor's edge you must go to
/// climb from the floor to a given height, layer by layer. Rock walls are cut
/// as benches (a steep face, then a flat ledge), like real open-pit mines.
/// Uses the layer boundaries at the pit centre, which is close enough for
/// nearby walls.
struct WallProfile {
    floor: f32,
    bands: Vec<Band>,
}

#[derive(Clone, Copy)]
struct Band {
    bottom: f32,
    top: f32,
    /// Face slope, rise over run.
    slope: f32,
    /// Bench face height and ledge width; zero width means a plain slope.
    bench_h: f32,
    bench_w: f32,
}

impl Band {
    fn period_run(&self) -> f32 {
        self.bench_h / self.slope + self.bench_w
    }

    /// Run needed to climb `dh` metres within this band.
    fn run_for(&self, dh: f32) -> f32 {
        if self.bench_w <= 0.0 {
            return dh / self.slope;
        }
        if dh <= 0.0 {
            return 0.0;
        }
        // Whole benches below, then part of the next face (never a ledge:
        // we want the shortest run that reaches `dh`).
        let full = (dh / self.bench_h).ceil() - 1.0;
        let rem = dh - full * self.bench_h;
        full * self.period_run() + rem / self.slope
    }

    /// Height gained after running `x` metres within this band.
    fn rise_for(&self, x: f32) -> f32 {
        if self.bench_w <= 0.0 {
            return x * self.slope;
        }
        let p = self.period_run();
        let k = (x / p).floor();
        let within = x - k * p;
        k * self.bench_h + (within * self.slope).min(self.bench_h)
    }
}

/// Wall slope of a cased drill shaft (rise over run).
const SHAFT_WALL_SLOPE: f32 = 8.0;

impl WallProfile {
    /// One plain slope from the floor up, whatever the layers.
    fn fixed(floor: f32, slope: f32) -> Self {
        Self {
            floor,
            bands: vec![Band {
                bottom: floor,
                top: f32::INFINITY,
                slope,
                bench_h: 1.0,
                bench_w: 0.0,
            }],
        }
    }

    fn new(spec: &PlanetSpec, dir: DVec3, floor: f32) -> Self {
        let base = spec.base_height(dir);
        let [_core, mantle, basalt, anorth] = spec.layer_tops(dir, base);
        let layers = [
            (spec.core_radius, mantle, Material::Mantle, 10.0, 5.0),
            (mantle, basalt, Material::Basalt, 12.0, 6.0),
            (basalt, anorth, Material::Anorthosite, 12.0, 6.0),
            (anorth, f32::INFINITY, Material::Regolith, 1.0, 0.0),
        ];
        let bands = layers
            .iter()
            .filter(|l| l.1 > floor)
            .map(|&(bottom, top, m, bench_h, bench_w)| Band {
                bottom: bottom.max(floor),
                top,
                slope: m.max_wall_slope(),
                bench_h,
                bench_w,
            })
            .collect();
        Self { floor, bands }
    }

    /// Horizontal distance from the floor's edge to where the wall reaches `h`.
    fn run_to(&self, h: f32) -> f32 {
        let mut run = 0.0;
        for b in &self.bands {
            if h <= b.bottom {
                break;
            }
            run += b.run_for(h.min(b.top) - b.bottom);
        }
        run
    }

    /// Wall height at horizontal distance `x` beyond the floor's edge.
    fn height_at_run(&self, x: f32) -> f32 {
        if x <= 0.0 {
            return self.floor;
        }
        let mut left = x;
        for b in &self.bands {
            let band_run = if b.top.is_finite() {
                b.run_for(b.top - b.bottom)
            } else {
                f32::INFINITY
            };
            if left <= band_run {
                return b.bottom + b.rise_for(left);
            }
            left -= band_run;
        }
        f32::INFINITY
    }
}

/// Runs `f` over `items` on all cores, keeping the `Some` results.
fn par_filter_map<T: Sync, R: Send>(items: &[T], f: impl Fn(&T) -> Option<R> + Sync) -> Vec<R> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    if items.len() < 2048 || threads == 1 {
        return items.iter().filter_map(&f).collect();
    }
    let chunk = items.len().div_ceil(threads);
    let f = &f;
    std::thread::scope(|s| {
        let handles: Vec<_> = items
            .chunks(chunk)
            .map(|c| s.spawn(move || c.iter().filter_map(f).collect::<Vec<R>>()))
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("worker panicked"))
            .collect()
    })
}

/// Mass of a spherical shell segment: solid angle `omega`, radii `lo..hi`.
fn shell_mass(omega: f64, lo: f32, hi: f32, density: f64) -> f64 {
    let (lo, hi) = (lo as f64, hi as f64);
    density * omega * (hi * hi * hi - lo * lo * lo) / 3.0
}

/// Adds the bedrock between radii `lo..hi` of one column to `out`, split into
/// resources. Mass is exact per layer; ore fractions are sampled every few
/// metres.
fn column_yield(
    spec: &PlanetSpec,
    dir: DVec3,
    omega: f64,
    lo: f32,
    hi: f32,
    base: f32,
    out: &mut Yield,
) {
    let tops = spec.layer_tops(dir, base);
    let mut bounds = vec![lo];
    bounds.extend(tops.iter().copied().filter(|&t| t > lo && t < hi));
    bounds.push(hi);
    let d32 = dir.as_vec3();
    for w in bounds.windows(2) {
        let (a, b) = (w[0], w[1]);
        let mat = spec.material_at(dir, 0.5 * (a + b), base);
        let steps = ((b - a) / 3.0).ceil().clamp(1.0, 12.0) as usize;
        for s in 0..steps {
            let r0 = a + (b - a) * s as f32 / steps as f32;
            let r1 = a + (b - a) * (s + 1) as f32 / steps as f32;
            let kg = shell_mass(omega, r0, r1, mat.density());
            let ores = spec.ores_at(d32 * (0.5 * (r0 + r1)), mat);
            out.add(Resource::IronOre, kg * ores.iron as f64);
            out.add(Resource::Ilmenite, kg * ores.ilmenite as f64);
            out.add(Resource::WaterIce, kg * ores.ice as f64);
            let rest = kg * (1.0 - ores.total() as f64);
            let bulk = match mat {
                Material::Regolith | Material::Rubble => Resource::Regolith,
                Material::Anorthosite | Material::Basalt => Resource::Rock,
                Material::Mantle => Resource::MantleRock,
                Material::Core => Resource::CoreMetal,
            };
            out.add(bulk, rest);
        }
    }
}

/// Mass of the undug planet, integrating layer by layer over an `n` grid.
pub fn estimate_mass(spec: &PlanetSpec, n: u32) -> f64 {
    let mut total = 0.0;
    for face in Face::ALL {
        for j in 0..=n {
            for i in 0..=n {
                let dir = cube::sample_dir(face, i as f64, j as f64, n);
                let omega = cube::sample_solid_angle(i, j, n);
                let base = spec.base_height(dir);
                let [core, mantle, basalt, anorth] = spec.layer_tops(dir, base);
                total += shell_mass(omega, 0.0, core, Material::Core.density())
                    + shell_mass(omega, core, mantle, Material::Mantle.density())
                    + shell_mass(omega, mantle, basalt, Material::Basalt.density())
                    + shell_mass(omega, basalt, anorth, Material::Anorthosite.density())
                    + shell_mass(omega, anorth, base, Material::Regolith.density());
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moon() -> Planet {
        Planet::new(PlanetSpec::starter_moon(1234))
    }

    /// A tiny planet, so digging all the way down stays fast.
    fn pebble() -> Planet {
        Planet::new(PlanetSpec {
            radius: 200.0,
            relief: 6.0,
            mantle_radius: 140.0,
            core_radius: 60.0,
            grid_n: 1024,
            ..PlanetSpec::starter_moon(99)
        })
    }

    fn surface_point(p: &Planet, dir: Vec3) -> Vec3 {
        let d = dir.normalize();
        d * p.height_at_dir(d.as_dvec3())
    }

    #[test]
    fn mass_and_gravity_are_sensible() {
        let p = moon();
        let r = p.spec.radius as f64;
        // A ~1 km rocky body with an iron core: on the order of 10^13 kg.
        assert!(p.mass() > 5e12 && p.mass() < 5e13, "mass {}", p.mass());
        assert!((p.gravity_at(r) - p.spec.surface_gravity as f64).abs() < 1e-9);
        // The coarse estimate converges.
        let finer = estimate_mass(&p.spec, 128);
        assert!((finer / p.initial_mass() - 1.0).abs() < 1e-3);
    }

    #[test]
    fn digging_lowers_terrain_and_conserves_mass() {
        let mut p = moon();
        let c = surface_point(&p, Vec3::new(0.3, 0.2, 1.0));
        let h_before = c.length();
        let m_before = p.mass();
        let res = p.dig(c, 4.0, 6.0);
        assert!(res.samples_changed > 100);
        let h_after = p.height_at_dir(c.as_dvec3());
        assert!(
            (h_after - (h_before - 6.0)).abs() < 0.05,
            "{h_before} -> {h_after}"
        );
        // Mass removed equals the mined yield.
        assert!((m_before - p.mass() - res.mined.total()).abs() < 1e-6 * m_before);

        // The mined mass matches the volume removed: roughly a cylinder of
        // radius 4 m and depth 6 m plus sloped walls, at 1500-3000 kg/m^3.
        let cyl = std::f64::consts::PI * 16.0 * 6.0;
        assert!(res.mined.total() > cyl * 1500.0, "{}", res.mined.total());
        assert!(
            res.mined.total() < cyl * 3000.0 * 6.0,
            "{}",
            res.mined.total()
        );

        // Digging the same pit again removes nothing more.
        let again = p.dig(c, 4.0, 6.0);
        assert_eq!(again.samples_changed, 0);
    }

    #[test]
    fn dump_then_dig_returns_the_rubble() {
        let mut p = moon();
        let c = surface_point(&p, Vec3::new(-1.0, 0.1, 0.2));
        let placed = p.dump(c, 3.0, 2.0);
        assert!(placed.placed_kg > 0.0);
        let top = p.height_at_dir(c.as_dvec3());
        assert!((top - (c.length() + 2.0)).abs() < 0.05);
        assert_eq!(
            p.material_at_point(c.normalize() * (top - 0.5)),
            Some(Material::Rubble)
        );

        // Digging the mound back down returns rubble as regolith, and the
        // planet's mass bookkeeping stays exact.
        let m_before = p.mass();
        let dug = p.dig(c.normalize() * top, 3.0, 2.0);
        let regolith = dug.mined.get(Resource::Regolith);
        assert!(
            regolith > 0.3 * placed.placed_kg,
            "placed {} dug {}",
            placed.placed_kg,
            regolith
        );
        assert!((m_before - dug.mined.total() - p.mass()).abs() < 1e-6 * m_before);
        assert!(
            (p.mass() - (p.initial_mass() + placed.placed_kg - dug.mined.total())).abs()
                < 1e-6 * m_before
        );
    }

    #[test]
    fn deep_digging_reaches_the_mantle_but_not_the_core() {
        let mut p = pebble();
        let c = surface_point(&p, Vec3::new(0.0, 0.0, -1.0));
        let res = p.dig(c, 2.0, 500.0);
        assert!(res.mined.get(Resource::MantleRock) > 0.0);
        let floor = p.height_at_dir(c.as_dvec3());
        assert!(floor >= p.spec.core_radius, "dug into the core: {floor}");
        assert!(floor < p.spec.core_radius + 1.0);
        assert!(p.escape_velocity(floor as f64) > 0.0);
    }

    #[test]
    fn edits_on_face_edges_stay_consistent() {
        // Dig right on the corner where three faces meet.
        let mut p = moon();
        let c = surface_point(&p, Vec3::new(1.0, 1.0, 1.0));
        p.dig(c, 5.0, 3.0);
        let n = p.n();
        // The same corner sample exists on +X, +Y and +Z.
        let corner = |f: Face| {
            for (i, j) in [(0, 0), (0, n), (n, 0), (n, n)] {
                let d = cube::sample_dir(f, i as f64, j as f64, n);
                if (d - DVec3::ONE.normalize()).length() < 1e-9 {
                    return p.sample_height(f, i, j);
                }
            }
            panic!("corner not found on {f:?}");
        };
        let hx = corner(Face::PosX);
        let hy = corner(Face::PosY);
        let hz = corner(Face::PosZ);
        assert!(
            (hx - hy).abs() < 1e-3 && (hy - hz).abs() < 1e-3,
            "{hx} {hy} {hz}"
        );
    }

    #[test]
    fn wall_profile_is_monotonic_and_invertible() {
        let p = moon();
        let dir = DVec3::new(0.1, 0.2, 1.0).normalize();
        let prof = WallProfile::new(&p.spec, dir, p.spec.radius - 300.0);
        let mut last = prof.floor;
        for k in 0..2000 {
            let x = k as f32 * 0.25;
            let h = prof.height_at_run(x);
            assert!(h >= last - 1e-3, "wall goes down at x = {x}");
            last = h;
            if h.is_finite() && h > prof.floor + 0.01 && x > 0.0 {
                // Benches have flat parts, so only check that run_to lands
                // on or before x.
                assert!(
                    prof.run_to(h) <= x + 1e-2,
                    "x {x} h {h} run {}",
                    prof.run_to(h)
                );
            }
        }
    }

    #[test]
    fn scanner_finds_a_known_deposit() {
        let p = moon();
        let d = p
            .spec
            .deposits
            .iter()
            .find(|d| d.kind == OreKind::Iron && d.radius > 20.0 && d.top_depth < 60.0)
            .expect("an iron body")
            .clone();
        let up = d.centre.normalize();
        let surface = up * p.height_at_dir(up.as_dvec3());
        let depth_to_centre = (surface - d.centre).length();
        let res = p.scan(surface, -up, depth_to_centre + 10.0);
        let hit = res.get(OreKind::Iron).expect("iron found");
        assert!(hit.grade > 0.5 * d.grade, "{hit:?} vs {d:?}");
        // Scanning away from the deposit finds nothing there.
        let away = (up + up.any_orthonormal_vector() * 0.6).normalize();
        let s2 = away * p.height_at_dir(away.as_dvec3());
        let far = p.scan(s2, -away, 10.0);
        assert!(
            far.get(OreKind::Iron)
                .is_none_or(|h| h.point.distance(d.centre) > d.radius)
        );
    }

    #[test]
    fn shafts_are_narrow() {
        let mut p = moon();
        let c = surface_point(&p, Vec3::new(0.7, -0.2, 0.3));
        let pit = p.dig(c, 2.0, 10.0).mined.total();
        let c2 = surface_point(&p, Vec3::new(-0.7, -0.2, 0.3));
        let shaft = p.dig_shaft(c2, 2.0, 10.0).mined.total();
        assert!(shaft < pit * 0.5, "shaft {shaft} pit {pit}");
        let floor = p.height_at_dir(c2.as_dvec3());
        assert!((c2.length() - floor - 10.0).abs() < 0.1);
    }

    #[test]
    fn raycast_hits_the_ground() {
        let p = moon();
        let up = Vec3::new(0.2, 1.0, 0.1).normalize();
        let ground = surface_point(&p, up);
        let eye = ground + up * 1.7;
        let hit = p.raycast(eye, -up, 10.0).expect("should hit");
        assert!((hit - ground).length() < 0.05);
        assert!(p.raycast(eye, up, 10.0).is_none());
    }

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol * a.abs().max(b.abs())
    }

    #[test]
    fn excavation_matches_the_same_pit_dug_sample_by_sample() {
        let dir = DVec3::new(0.3, 0.8, 0.5).normalize();
        let pr = 200.0;
        let floor = pr - 15.0;
        let mut a = pebble();
        let ra = a.excavate(0, dir, 20.0, floor);
        let mut b = pebble();
        let profile = WallProfile {
            floor,
            bands: vec![Band {
                bottom: floor,
                ..EXCAVATION_WALL
            }],
        };
        let rb = b.dig_with(dir.as_vec3() * pr, 20.0, profile);
        assert!(ra.mined.total() > 1e7);
        assert!(
            close(ra.mined.total(), rb.mined.total(), 0.03),
            "{} vs {}",
            ra.mined.total(),
            rb.mined.total()
        );
        // The surface follows the pit.
        assert!((a.height_at_dir(dir) - floor).abs() < 0.01);
        let off = (dir + dir.any_orthonormal_vector() * 0.05).normalize();
        assert!((a.height_at_dir(off) - b.height_at_dir(off)).abs() < 0.5);
        assert_eq!(
            a.material_at_point((dir * (floor as f64 + 1.0)).as_vec3()),
            None
        );
    }

    #[test]
    fn excavations_do_not_count_mass_twice() {
        let dir = DVec3::new(-0.6, 0.2, 0.7).normalize();
        let f1 = 190.0;
        let f2 = 180.0;
        // Excavate, hand-dig a hole in the floor, then deepen past it...
        let mut a = pebble();
        a.excavate(3, dir, 15.0, f1);
        let hole = a.dig_shaft(dir.as_vec3() * f1, 4.0, 6.0);
        assert!(hole.mined.total() > 1e5);
        a.excavate(3, dir, 15.0, f2);
        // ...versus excavating straight to the deeper floor.
        let mut b = pebble();
        b.excavate(3, dir, 15.0, f2);
        let (ma, mb) = (a.initial_mass() - a.mass(), b.initial_mass() - b.mass());
        assert!(close(ma, mb, 0.02), "{ma} vs {mb}");
        // Deepening again by nothing changes nothing.
        assert_eq!(b.excavate(3, dir, 10.0, f2 + 5.0).samples_changed, 0);
    }

    #[test]
    fn excavations_stop_at_the_core_and_hide_dumps() {
        let dir = DVec3::new(0.1, -0.9, 0.3).normalize();
        let mut p = pebble();
        p.excavate(1, dir, 10.0, 0.0);
        let core = p.spec.core_radius;
        let h = p.height_at_dir(dir);
        assert!((h - core).abs() < 0.01, "{h}");
        assert_eq!(
            p.material_at_point((dir * (h as f64 - 0.2)).as_vec3()),
            Some(Material::Core)
        );
        // Rubble can't be piled above an excavation's floor.
        let r = p.dump(dir.as_vec3() * h, 3.0, 5.0);
        assert_eq!(r.placed_kg, 0.0);
    }

    #[test]
    fn a_shrunk_planet_scales_its_shape_mass_and_digs() {
        let mut p = Planet::new(PlanetSpec::starter_moon(9));
        let mut q = Planet::new(PlanetSpec::starter_moon(9));
        let dir = DVec3::new(0.3, 0.8, 0.5).normalize();
        let h = p.height_at_dir(dir);
        let m = p.mass();
        // Taking half the mass off shrinks it by the cube root of a half.
        let s = p.scale_without(m * 0.5);
        assert!((s as f64 - 0.5f64.cbrt()).abs() < 1e-6);
        p.set_scale(s);
        assert!((p.mass() / m - 0.5).abs() < 1e-6);
        assert!((p.height_at_dir(dir) - h * s).abs() < 1e-3);
        assert!((p.radius() - p.spec.radius * s).abs() < 1e-3);
        // The same dig, scaled, takes out the same rock, scaled by volume.
        let at = dir.as_vec3() * h;
        let big = q.dig(at, 6.0, 3.0).mined.total();
        let small = p.dig(at * s, 6.0 * s, 3.0 * s).mined.total();
        assert!(
            (small / big - (s as f64).powi(3)).abs() < 1e-3,
            "{small} vs {big}"
        );
        // And lowers the ground by the same share.
        assert!(
            (p.height_at_dir(dir) / s - q.height_at_dir(dir)).abs() < 0.01,
            "{} vs {}",
            p.height_at_dir(dir) / s,
            q.height_at_dir(dir)
        );
        // Materials and scans line up with the smaller ground.
        let below = dir.as_vec3() * (p.height_at_dir(dir) - 0.5);
        assert!(p.material_at_point(below).is_some());
        assert!(
            p.material_at_point(dir.as_vec3() * (p.height_at_dir(dir) + 0.5))
                .is_none()
        );
    }

    #[test]
    fn tapping_the_core_drains_it_and_lowers_the_pit() {
        let dir = DVec3::new(0.5, 0.5, -0.7).normalize();
        let mut p = pebble();
        let core0 = p.spec.core_radius;
        // Not at the core yet: nothing to tap.
        p.excavate(2, dir, 8.0, 150.0);
        assert_eq!(p.tap_core(2, 1e9).mined.total(), 0.0);
        p.excavate(2, dir, 8.0, 0.0);
        assert!((p.height_at_dir(dir) - core0).abs() < 0.01);
        let before = p.mass();
        let half = p.initial_core_mass() / 2.0;
        let r = p.tap_core(2, half);
        assert!(close(r.mined.get(Resource::CoreMetal), half, 1e-9));
        // The rest of the mass that came out is wall cut by the deeper
        // floor, and it is all accounted for.
        assert!(close(before - p.mass(), r.mined.total(), 1e-9));
        let core1 = p.core_radius_now();
        assert!(
            close(core1 as f64, core0 as f64 * 0.5f64.cbrt(), 1e-4),
            "{core1}"
        );
        assert!((p.height_at_dir(dir) - core1).abs() < 0.01);
        // Draining the rest empties it.
        p.tap_core(2, 1e15);
        assert_eq!(p.core_mass(), 0.0);
        assert_eq!(p.core_radius_now(), 0.0);
    }
}
