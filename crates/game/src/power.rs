//! Power: one grid shared by the whole team. The lander's radioisotope
//! generator gets things going; solar arrays do the rest, but only where
//! the sun is up (the moon keeps one face to the sun, so the far side is
//! always dark). When machines want more than the grid supplies, every
//! machine slows down by the same factor. Batteries soak up spare power
//! by day and give it back at night.

use crate::factory::{FactoryRes, Machine, MachineKind, Node, Placed};
use crate::net::{GameState, TeamStats, is_authority};
use crate::player::Inventory;
use crate::swarm::ColonyView;
use crate::terrain::OnBody;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};
use std::fmt::Write;

/// The lander's radioisotope generator, W. Always on.
pub const LANDER_POWER: f64 = 2.0e6;
/// One solar array facing the sun straight on, W.
pub const SOLAR_PEAK: f64 = 2.0e6;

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
        MachineKind::Storage | MachineKind::Solar | MachineKind::Battery | MachineKind::Pad => 0.0,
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

/// Host: how fast machines run, 0 to 1.
#[derive(Resource, Clone, Copy)]
pub struct Grid {
    pub speed: f64,
    /// Energy in the batteries, J.
    pub stored: f64,
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            speed: 1.0,
            stored: 0.0,
        }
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

/// The grid, for everyone's HUD. Replicated, with [`TeamStats`].
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PowerStats {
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

impl PowerStats {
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
        app.init_resource::<Grid>().add_systems(
            FixedUpdate,
            balance
                .run_if(is_authority)
                .run_if(in_state(GameState::Playing)),
        );
    }
}

/// Host: adds up supply and demand, and sets the grid's speed.
fn balance(
    time: Res<Time>,
    factory: Res<FactoryRes>,
    inventory: Res<Inventory>,
    machines: Query<(&Machine, &Placed, &Node, Option<&ColonyView>, &OnBody)>,
    mut grid: ResMut<Grid>,
    sun: Res<crate::sky::Sun>,
    mut stats: Query<&mut PowerStats, With<TeamStats>>,
) {
    let mut supply = LANDER_POWER;
    let mut demand = 0.0;
    let mut batteries = 0;
    let core_metal = inventory.0.get(planet::Resource::CoreMetal) > 0.0;
    // The sky over each body.
    let suns: Vec<crate::sky::Sun> = (0..crate::terrain::BODY_COUNT)
        .map(|b| crate::sky::Sun::at(sun.t, b))
        .collect();
    for (m, placed, node, colony, body) in &machines {
        let busy = match m.kind {
            MachineKind::Solar => {
                let sun = &suns[body.0 as usize];
                supply += solar_output(placed.pos(), sun.dir) * sun.light as f64;
                false
            }
            MachineKind::Smelter | MachineKind::Assembler => {
                factory.node(node.0).is_some_and(|n| n.input.total() > 0.0)
            }
            MachineKind::Drill => true,
            MachineKind::Hub => colony.is_none_or(|c| !c.done),
            MachineKind::Driver | MachineKind::Loop => core_metal,
            MachineKind::Battery => {
                batteries += 1;
                false
            }
            MachineKind::Storage | MachineKind::Pad => false,
        };
        if busy {
            demand += draw(m.kind);
        }
    }
    let generation = supply;
    let capacity = batteries as f64 * BATTERY_CAPACITY;
    let flow = settle(
        generation,
        demand,
        &mut grid.stored,
        capacity,
        batteries as f64 * BATTERY_RATE,
        time.delta_secs_f64(),
    );
    let new = PowerStats {
        // What the batteries give adds to the supply.
        supply: generation - flow.min(0.0),
        demand,
        generation,
        stored: grid.stored,
        capacity,
        flow,
    };
    grid.speed = new.speed();
    if let Ok(mut s) = stats.single_mut() {
        let close = |a: f64, b: f64, tol: f64| (a - b).abs() <= tol;
        let same = close(s.supply, new.supply, 1e3)
            && close(s.demand, new.demand, 1e3)
            && close(s.flow, new.flow, 1e3)
            && close(s.stored, new.stored, 0.002 * new.capacity.max(1.0));
        if !same {
            *s = new;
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
pub fn describe(p: &PowerStats) -> String {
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
        let ok = PowerStats {
            supply: 4e6,
            demand: 3e6,
            ..default()
        };
        assert_eq!(ok.speed(), 1.0);
        let over = PowerStats {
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
    fn solar_needs_the_sun() {
        let sun = crate::sky::SUN_DIR.normalize();
        assert!((solar_output(sun * 1000.0, sun) - SOLAR_PEAK).abs() < 1.0);
        assert_eq!(solar_output(-sun * 1000.0, sun), 0.0);
    }
}
