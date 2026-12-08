//! Power: one grid shared by the whole team. The lander's radioisotope
//! generator gets things going; solar arrays do the rest, but only where
//! the sun is up (the moon keeps one face to the sun, so the far side is
//! always dark). When machines want more than the grid supplies, every
//! machine slows down by the same factor.

use crate::factory::{FactoryRes, Machine, MachineKind, Node, Placed};
use crate::net::{GameState, TeamStats, is_authority};
use crate::player::Inventory;
use crate::swarm::ColonyView;
use bevy::prelude::*;
use serde::{Deserialize, Serialize};

/// The lander's radioisotope generator, W. Always on.
pub const LANDER_POWER: f64 = 2.0e6;
/// One solar array facing the sun straight on, W.
pub const SOLAR_PEAK: f64 = 2.0e6;

/// What a machine draws while it has work, W.
pub fn draw(kind: MachineKind) -> f64 {
    match kind {
        MachineKind::Drill => 0.2e6,
        MachineKind::Smelter => 1.0e6,
        MachineKind::Assembler => 0.5e6,
        MachineKind::Storage | MachineKind::Solar => 0.0,
        MachineKind::Hub => 1.5e6,
        MachineKind::Driver => 10.0e6,
        MachineKind::Loop => 100.0e6,
    }
}

/// What a solar array at `pos` makes: full power with the sun overhead,
/// none once it has set.
pub fn solar_output(pos: Vec3) -> f64 {
    let sun = crate::sky::SUN_DIR.normalize();
    SOLAR_PEAK * pos.normalize().dot(sun).max(0.0) as f64
}

/// Host: how fast machines run, 0 to 1.
#[derive(Resource, Clone, Copy)]
pub struct Grid {
    pub speed: f64,
}

impl Default for Grid {
    fn default() -> Self {
        Self { speed: 1.0 }
    }
}

/// The grid, for everyone's HUD. Replicated, with [`TeamStats`].
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PowerStats {
    /// W available.
    pub supply: f64,
    /// W wanted.
    pub demand: f64,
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
    factory: Res<FactoryRes>,
    inventory: Res<Inventory>,
    machines: Query<(&Machine, &Placed, &Node, Option<&ColonyView>)>,
    mut grid: ResMut<Grid>,
    mut stats: Query<&mut PowerStats, With<TeamStats>>,
) {
    let mut supply = LANDER_POWER;
    let mut demand = 0.0;
    let core_metal = inventory.0.get(planet::Resource::CoreMetal) > 0.0;
    for (m, placed, node, colony) in &machines {
        let busy = match m.kind {
            MachineKind::Solar => {
                supply += solar_output(placed.pos());
                false
            }
            MachineKind::Smelter | MachineKind::Assembler => {
                factory.node(node.0).is_some_and(|n| n.input.total() > 0.0)
            }
            MachineKind::Drill => true,
            MachineKind::Hub => colony.is_none_or(|c| !c.done),
            MachineKind::Driver | MachineKind::Loop => core_metal,
            MachineKind::Storage => false,
        };
        if busy {
            demand += draw(m.kind);
        }
    }
    let new = PowerStats { supply, demand };
    grid.speed = new.speed();
    if let Ok(mut s) = stats.single_mut() {
        let changed = (s.supply - new.supply).abs() > 1.0 || (s.demand - new.demand).abs() > 1.0;
        if changed {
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
        "POWER  {} used of {}",
        format_watts(p.demand.min(p.supply)),
        format_watts(p.supply)
    );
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
        };
        assert_eq!(ok.speed(), 1.0);
        let over = PowerStats {
            supply: 2e6,
            demand: 8e6,
        };
        assert_eq!(over.speed(), 0.25);
        assert!(describe(&over).contains("25%"));
    }

    #[test]
    fn solar_needs_the_sun() {
        let sun = crate::sky::SUN_DIR.normalize();
        assert!((solar_output(sun * 1000.0) - SOLAR_PEAK).abs() < 1.0);
        assert_eq!(solar_output(-sun * 1000.0), 0.0);
    }
}
