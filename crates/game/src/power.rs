//! Power: one grid on each moon. The lander's radioisotope generator gets
//! things going on the starter moon, and each launch pad's ship has a
//! smaller one; solar arrays do the rest, but only where the sun is up.
//! When machines want more than their moon's grid supplies, every machine
//! there slows down by the same factor. Batteries soak up spare power by
//! day and give it back at night.
//!
//! Once collectors are in orbit round the star, they beam power down (as
//! microwaves, like the space solar power designs) to receivers on either
//! moon: a rectenna, a wide mesh of antennas and diodes that turns the beam
//! back into electricity. The swarm sits close to the star, so a receiver
//! gets its beam while the star is up, unless the giant is in the way.

use crate::factory::{FactoryRes, Machine, MachineKind, Node, Placed};
use crate::net::{GameState, TeamStats, is_authority};
use crate::player::Inventory;
use crate::swarm::ColonyView;
use crate::terrain::{BODY_COUNT, BodyId, OnBody};
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::fmt::Write;

/// The lander's radioisotope generator, on the starter moon, W. Always on.
pub const LANDER_POWER: f64 = 2.0e6;
/// A launch pad's ship's generator, W.
pub const PAD_POWER: f64 = 1.0e6;
/// One solar array facing the sun straight on, W.
pub const SOLAR_PEAK: f64 = 2.0e6;

/// What the swarm beams home per kg of collectors in orbit, W. Thin-film
/// collectors close to the star catch a lot more than this, but most of
/// their output goes to the swarm's own work (holding station, building
/// more of itself); this is the share left for the moons.
pub const BEAM_PER_KG: f64 = 10.0;
/// Most one receiver can take, W.
pub const RECEIVER_MAX: f64 = 250.0e6;

/// Energy one battery bank holds, J (about 550 kWh).
pub const BATTERY_CAPACITY: f64 = 2.0e9;
/// Fastest one battery bank charges or discharges, W.
pub const BATTERY_RATE: f64 = 4.0e6;

/// What a machine draws while it has work, W.
pub fn draw(kind: MachineKind) -> f64 {
    match kind {
        MachineKind::Drill => 0.2e6,
        MachineKind::Smelter => 1.0e6,
        MachineKind::Assembler => 0.5e6,
        MachineKind::Storage
        | MachineKind::Solar
        | MachineKind::Battery
        | MachineKind::Pad
        | MachineKind::Receiver => 0.0,
        MachineKind::Hub => 1.5e6,
        MachineKind::Driver => 10.0e6,
        MachineKind::Loop => 100.0e6,
    }
}

/// What a solar array at `pos` makes: full power with the sun overhead,
/// none once it has set.
pub fn solar_output(pos: Vec3, sun: Vec3) -> f64 {
    SOLAR_PEAK * pos.normalize().dot(sun).max(0.0) as f64
}

/// How much of the swarm a receiver at `pos` can see, 0 to 1: it fades
/// as the star sets (the swarm reaches a few degrees past it), and the
/// giant passing in front cuts it.
pub fn beam_visibility(pos: Vec3, sun: &crate::sky::Sun) -> f64 {
    let height = pos.normalize().dot(sun.dir) as f64;
    let rise = ((height + 0.1) / 0.2).clamp(0.0, 1.0);
    rise * rise * (3.0 - 2.0 * rise) * sun.light as f64
}

/// The swarm's beam, shared out among the receivers that can see it.
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct Beam {
    /// What the swarm can beam, W.
    pub available: f64,
    /// What the receivers could take, W, and what they get of that, 0 to 1.
    pub wanted: f64,
    pub share: f64,
}

impl Beam {
    /// Splits `available` among receivers that see the given amounts of
    /// the swarm: each takes up to its limit, scaled by how much it sees,
    /// and all are cut back alike when there isn't enough.
    pub fn share_out(available: f64, visible: &[f64]) -> Self {
        let wanted: f64 = visible.iter().map(|v| v * RECEIVER_MAX).sum();
        let share = if wanted > 0.0 {
            (available / wanted).min(1.0)
        } else {
            0.0
        };
        Self {
            available,
            wanted,
            share,
        }
    }

    /// What a receiver that sees `visible` of the swarm gets, W.
    pub fn output(&self, visible: f64) -> f64 {
        visible * RECEIVER_MAX * self.share
    }
}

/// Host: each moon's grid.
#[derive(Resource, Clone)]
pub struct Grid {
    pub bodies: Vec<BodyGrid>,
}

/// One moon's grid.
#[derive(Clone, Copy, Debug)]
pub struct BodyGrid {
    /// How fast machines run, 0 to 1.
    pub speed: f64,
    /// Energy in the batteries, J.
    pub stored: f64,
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            bodies: vec![
                BodyGrid {
                    speed: 1.0,
                    stored: 0.0,
                };
                BODY_COUNT as usize
            ],
        }
    }
}

impl Grid {
    /// How fast machines on `body` run, 0 to 1.
    pub fn speed(&self, body: BodyId) -> f64 {
        self.bodies.get(body as usize).map_or(1.0, |g| g.speed)
    }
}

/// One step of the batteries over `dt` seconds: they charge from what
/// generation has spare, or cover a shortfall, within their rate and what
/// they hold. Returns the battery flow, W: positive while charging.
pub fn settle(
    generation: f64,
    demand: f64,
    stored: &mut f64,
    capacity: f64,
    rate: f64,
    dt: f64,
) -> f64 {
    *stored = stored.min(capacity);
    let flow = if generation >= demand {
        (generation - demand)
            .min(rate)
            .min((capacity - *stored) / dt.max(1e-9))
    } else {
        -(demand - generation).min(rate).min(*stored / dt.max(1e-9))
    };
    *stored = (*stored + flow * dt).clamp(0.0, capacity);
    flow
}

/// Each moon's grid, for everyone's HUD. Replicated, with [`TeamStats`].
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PowerStats {
    pub bodies: Vec<BodyPower>,
}

impl Default for PowerStats {
    fn default() -> Self {
        Self {
            bodies: vec![BodyPower::default(); BODY_COUNT as usize],
        }
    }
}

/// One moon's grid, for the HUD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BodyPower {
    /// W available: generation, plus what the batteries give.
    pub supply: f64,
    /// W wanted.
    pub demand: f64,
    /// W generated.
    pub generation: f64,
    /// Battery energy and capacity, J.
    pub stored: f64,
    pub capacity: f64,
    /// Battery flow, W: positive while charging.
    pub flow: f64,
}

impl BodyPower {
    pub fn speed(&self) -> f64 {
        if self.demand <= self.supply || self.demand <= 0.0 {
            1.0
        } else {
            self.supply / self.demand
        }
    }
}

pub struct PowerPlugin;

impl Plugin for PowerPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Grid>()
            .init_resource::<Beam>()
            .add_systems(
                FixedUpdate,
                balance
                    .run_if(is_authority)
                    .run_if(in_state(GameState::Playing)),
            );
    }
}

/// Host: adds up supply and demand on each moon, and sets how fast its
/// machines run.
#[allow(clippy::too_many_arguments)] // Bevy systems take their inputs as parameters.
fn balance(
    time: Res<Time>,
    mut factory: ResMut<FactoryRes>,
    inventory: Res<Inventory>,
    machines: Query<(&Machine, &Placed, &Node, Option<&ColonyView>, &OnBody)>,
    mut grid: ResMut<Grid>,
    sun: Res<crate::sky::Sun>,
    mut stats: Query<&mut PowerStats, With<TeamStats>>,
    progress: Query<&crate::progress::Progress, With<TeamStats>>,
    mut beam: ResMut<Beam>,
) {
    let n = BODY_COUNT as usize;
    let mut supply = vec![0.0; n];
    supply[crate::terrain::STARTER as usize] = LANDER_POWER;
    let mut demand = vec![0.0; n];
    let mut batteries = vec![0usize; n];
    let core_metal = inventory.0.get(planet::Resource::CoreMetal) > 0.0;
    // The sky over each body.
    let suns: Vec<crate::sky::Sun> = (0..BODY_COUNT)
        .map(|b| crate::sky::Sun::at(sun.t, b))
        .collect();
    // Receivers, by moon and how much of the swarm each sees.
    let mut receivers = Vec::new();
    for (m, placed, node, colony, body) in &machines {
        let b = (body.0 as usize).min(n - 1);
        let busy = match m.kind {
            MachineKind::Solar => {
                let sun = &suns[b];
                supply[b] += solar_output(placed.pos(), sun.dir) * sun.light as f64;
                false
            }
            MachineKind::Smelter | MachineKind::Assembler => {
                factory.node(node.0).is_some_and(|n| n.input.total() > 0.0)
            }
            MachineKind::Drill => true,
            MachineKind::Hub => colony.is_none_or(|c| !c.done),
            MachineKind::Driver | MachineKind::Loop => core_metal,
            MachineKind::Battery => {
                batteries[b] += 1;
                false
            }
            MachineKind::Pad => {
                supply[b] += PAD_POWER;
                false
            }
            MachineKind::Receiver => {
                receivers.push((b, beam_visibility(placed.pos(), &suns[b])));
                false
            }
            MachineKind::Storage => false,
        };
        if busy {
            demand[b] += draw(m.kind);
        }
    }
    let launched = progress.single().map_or(0.0, |p| p.launched);
    let visible: Vec<f64> = receivers.iter().map(|&(_, v)| v).collect();
    *beam = Beam::share_out(launched * BEAM_PER_KG, &visible);
    for &(b, v) in &receivers {
        supply[b] += beam.output(v);
    }
    let mut all = PowerStats::default();
    for b in 0..n {
        let generation = supply[b];
        let capacity = batteries[b] as f64 * BATTERY_CAPACITY;
        let g = &mut grid.bodies[b];
        let flow = settle(
            generation,
            demand[b],
            &mut g.stored,
            capacity,
            batteries[b] as f64 * BATTERY_RATE,
            time.delta_secs_f64(),
        );
        let new = BodyPower {
            // What the batteries give adds to the supply.
            supply: generation - flow.min(0.0),
            demand: demand[b],
            generation,
            stored: g.stored,
            capacity,
            flow,
        };
        g.speed = new.speed();
        all.bodies[b] = new;
    }
    // Machines run at their own moon's speed.
    for (_, _, node, _, body) in &machines {
        let speed = grid.speed(body.0);
        if let Some(n) = factory.node_mut(node.0) {
            n.speed = speed;
        }
    }
    if let Ok(mut s) = stats.single_mut() {
        let close = |a: f64, b: f64, tol: f64| (a - b).abs() <= tol;
        let same = s.bodies.len() == all.bodies.len()
            && s.bodies.iter().zip(&all.bodies).all(|(s, new)| {
                close(s.supply, new.supply, 1e3)
                    && close(s.demand, new.demand, 1e3)
                    && close(s.flow, new.flow, 1e3)
                    && close(s.stored, new.stored, 0.002 * new.capacity.max(1.0))
            });
        if !same {
            *s = all;
        }
    }
}

/// "1.5 MW".
pub fn format_watts(w: f64) -> String {
    let (v, unit) = if w >= 1e9 {
        (w / 1e9, "GW")
    } else if w >= 1e6 {
        (w / 1e6, "MW")
    } else {
        (w / 1e3, "kW")
    };
    format!("{v:.1} {unit}")
}

/// The POWER line for the HUD.
pub fn describe(p: &BodyPower) -> String {
    let speed = p.speed();
    let mut s = format!(
        "POWER  {} used of {} generated",
        format_watts(p.demand.min(p.supply)),
        format_watts(p.generation)
    );
    if p.capacity > 0.0 {
        let joules = |j: f64| format!("{:.2} GJ", j / 1e9);
        let _ = write!(
            s,
            "\nBATTERIES  {} / {}",
            joules(p.stored),
            joules(p.capacity)
        );
        if p.flow > 1e3 {
            let _ = write!(s, ", charging {}", format_watts(p.flow));
        } else if p.flow < -1e3 {
            let _ = write!(s, ", giving {}", format_watts(-p.flow));
            let minutes = p.stored / -p.flow / 60.0;
            let _ = write!(s, " (about {minutes:.0} min left)");
        }
    }
    if speed < 0.999 {
        s.push_str(&format!(
            "   OVERLOADED: wanted {}, machines at {:.0}%",
            format_watts(p.demand),
            speed * 100.0
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overload_slows_everything_evenly() {
        let ok = BodyPower {
            supply: 4e6,
            demand: 3e6,
            ..default()
        };
        assert_eq!(ok.speed(), 1.0);
        let over = BodyPower {
            supply: 2e6,
            demand: 8e6,
            ..default()
        };
        assert_eq!(over.speed(), 0.25);
        assert!(describe(&over).contains("25%"));
    }

    #[test]
    fn batteries_store_the_day_for_the_night() {
        let mut stored = 0.0;
        // By day: 3 MW spare, but one bank charges at most 4 MW.
        let flow = settle(5e6, 2e6, &mut stored, BATTERY_CAPACITY, BATTERY_RATE, 100.0);
        assert_eq!(flow, 3e6);
        assert_eq!(stored, 3e8);
        // Full: no more charging.
        stored = BATTERY_CAPACITY;
        assert_eq!(
            settle(5e6, 2e6, &mut stored, BATTERY_CAPACITY, BATTERY_RATE, 1.0),
            0.0
        );
        // By night: covers the shortfall until empty.
        stored = 1e6;
        let flow = settle(2e6, 3e6, &mut stored, BATTERY_CAPACITY, BATTERY_RATE, 1.0);
        assert_eq!(flow, -1e6);
        assert_eq!(stored, 0.0);
        assert_eq!(
            settle(2e6, 3e6, &mut stored, BATTERY_CAPACITY, BATTERY_RATE, 1.0),
            0.0
        );
    }

    #[test]
    fn the_beam_is_shared_among_receivers_that_see_the_swarm() {
        // Plenty: each takes its limit, by how much it sees.
        let b = Beam::share_out(1e12, &[1.0, 0.5, 0.0]);
        assert_eq!(b.output(1.0), RECEIVER_MAX);
        assert_eq!(b.output(0.5), RECEIVER_MAX * 0.5);
        assert_eq!(b.output(0.0), 0.0);
        // Short: everything the swarm sends arrives, split alike.
        let b = Beam::share_out(100e6, &[1.0, 1.0]);
        assert!((b.output(1.0) * 2.0 - 100e6).abs() < 1.0);
        // The first 10 kt of collectors can run a launch loop.
        let first = Beam::share_out(10.0e6 * BEAM_PER_KG, &[1.0]);
        assert!(first.output(1.0) >= draw(MachineKind::Loop));
        // The star overhead, at night, and setting.
        let sun = crate::sky::Sun::at(0.0, crate::terrain::STARTER);
        assert_eq!(beam_visibility(sun.dir * 1000.0, &sun), sun.light as f64);
        assert_eq!(beam_visibility(-sun.dir * 1000.0, &sun), 0.0);
        let side = sun.dir.any_orthonormal_vector();
        let v = beam_visibility(side * 1000.0, &sun);
        assert!((v - 0.5 * sun.light as f64).abs() < 1e-3, "{v}");
    }

    #[test]
    fn solar_needs_the_sun() {
        let sun = crate::sky::SUN_DIR.normalize();
        assert!((solar_output(sun * 1000.0, sun) - SOLAR_PEAK).abs() < 1.0);
        assert_eq!(solar_output(-sun * 1000.0, sun), 0.0);
    }
}
