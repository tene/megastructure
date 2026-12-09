//! Goals: a chain of milestones that give the factory something to aim
//! for. Each one asks the team to stock the silos or to launch core metal
//! into solar orbit, and unlocks bigger machines. The last one empties the
//! moon's core into a Dyson swarm.
//!
//! The host pays milestones out of the silos as material arrives and runs
//! the launchers. Everyone sees the replicated [`Progress`].

use crate::factory::{FactoryRes, Machine, MachineKind, Node};
use crate::net::{GameState, TeamStats, is_authority};
use crate::player::{Inventory, Tool};
use crate::terrain::{BodyId, OnBody, PlanetRes};
use bevy::prelude::*;
use flow::Item;
use planet::Resource as Res_;
use serde::{Deserialize, Serialize};
use std::fmt::Write;

/// What a milestone asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Need {
    /// This many kg of an item, taken from the silos.
    Silo(Item, f64),
    /// This many kg of core metal launched in all.
    Launched(f64),
    /// Every last kg of the core launched.
    WholeCore,
    /// The starter moon taken apart, down to its last nugget.
    Unmade,
}

/// What the milestones need to know about the starter moon.
#[derive(Clone, Copy, Debug, Default)]
pub struct Moon {
    /// Molten core left, kg.
    pub core_mass: f64,
    /// Taken off it so far, and in all when only the nugget is left, kg.
    pub removed: f64,
    pub removable: f64,
}

impl Moon {
    pub fn of(planets: &PlanetRes) -> Self {
        let p = planets.body(crate::terrain::STARTER);
        let m0 = p.initial_mass();
        Self {
            core_mass: p.core_mass(),
            removed: m0 - p.mass(),
            removable: m0 * (1.0 - (crate::unmake::MIN_SCALE as f64).powi(3)),
        }
    }
}

pub struct Milestone {
    pub name: &'static str,
    pub blurb: &'static str,
    pub needs: &'static [Need],
    pub unlocks: &'static [MachineKind],
}

pub const MILESTONES: [Milestone; 6] = [
    Milestone {
        name: "Foundry",
        blurb: "Smelt iron ore and stock the silos with ingots for the first swarm robots.",
        needs: &[Need::Silo(Item::IronIngot, 2_000.0)],
        unlocks: &[MachineKind::Hub, MachineKind::Pad],
    },
    Milestone {
        name: "Launch rail",
        blurb: "A mass driver needs frames for its rails and actuators for its coils. Build an assembler (0); smelt titanium from the ilmenite under the dark maria, or fly to the dark moon (launch pad, L), which is nearly all mare.",
        needs: &[
            Need::Silo(Item::Frame, 10_000.0),
            Need::Silo(Item::Actuator, 3_000.0),
        ],
        unlocks: &[MachineKind::Driver],
    },
    Milestone {
        name: "First collectors",
        blurb: "Let a swarm reach the core, then launch its metal into orbit around the sun. The collectors beam power home to receivers (G).",
        needs: &[Need::Launched(10.0e6)],
        unlocks: &[MachineKind::Loop, MachineKind::Receiver],
    },
    Milestone {
        name: "Swarm ring",
        blurb: "A launch loop throws a thousand times more than a mass driver.",
        needs: &[Need::Launched(10.0e9)],
        unlocks: &[],
    },
    Milestone {
        name: "Hollow moon",
        blurb: "Launch the whole core. Every tonne of it becomes Dyson swarm collectors.",
        needs: &[Need::WholeCore],
        unlocks: &[],
    },
    Milestone {
        name: "Unmade moon",
        blurb: "With the core gone, swarm hubs take the rest of the moon apart, powered by the swarm's spare beam. The more is launched, the faster it goes.",
        needs: &[Need::Unmade],
        unlocks: &[],
    },
];

/// What a machine costs to build, taken from the storage silos.
pub fn build_cost(kind: MachineKind) -> &'static [(Item, f64)] {
    match kind {
        MachineKind::Hub => &[(Item::Frame, 1_000.0)],
        MachineKind::Driver => &[(Item::Frame, 5_000.0), (Item::Actuator, 1_500.0)],
        MachineKind::Loop => &[(Item::Frame, 50_000.0), (Item::Actuator, 15_000.0)],
        MachineKind::Solar => &[(Item::SolarPanel, 1_000.0)],
        MachineKind::Battery => &[(Item::Frame, 500.0), (Item::IronIngot, 1_000.0)],
        MachineKind::Pad => &[(Item::Frame, 3_000.0), (Item::IronIngot, 1_000.0)],
        MachineKind::Receiver => &[(Item::Frame, 4_000.0), (Item::Silicon, 2_000.0)],
        MachineKind::Drill
        | MachineKind::Smelter
        | MachineKind::Assembler
        | MachineKind::Storage => &[],
    }
}

/// "1.0 t Iron ingots + 1.0 t Titanium", or "free".
pub fn cost_text(kind: MachineKind) -> String {
    let cost = build_cost(kind);
    if cost.is_empty() {
        return "free".into();
    }
    cost.iter()
        .map(|&(item, kg)| format!("{} {}", crate::player::format_mass(kg), item.name()))
        .collect::<Vec<_>>()
        .join(" + ")
}

/// The storage silos, and the moon each is on.
pub type Silos<'w, 's> = Query<'w, 's, (&'static Machine, &'static Node, &'static OnBody)>;

/// Host: how much of `item` the storage silos on `body` hold (on every
/// moon, if `None`).
pub fn silo_amount(factory: &FactoryRes, silos: &Silos, body: Option<BodyId>, item: Item) -> f64 {
    silos
        .iter()
        .filter(|(m, _, b)| m.kind == MachineKind::Storage && body.is_none_or(|x| x == b.0))
        .filter_map(|(_, n, _)| factory.node(n.0))
        .map(|n| n.input.get(item))
        .sum()
}

/// Host: takes up to `kg` of `item` from the storage silos; returns how
/// much it got.
pub fn take_from_silos(
    factory: &mut FactoryRes,
    silos: &Silos,
    body: Option<BodyId>,
    item: Item,
    kg: f64,
) -> f64 {
    let mut got = 0.0;
    for (m, node, b) in silos {
        if m.kind != MachineKind::Storage || got >= kg || body.is_some_and(|x| x != b.0) {
            continue;
        }
        if let Some(n) = factory.node_mut(node.0) {
            got += n.input.take(item, kg - got);
        }
    }
    got
}

/// Puts up to `kg` of `item` into silos on `body`, skipping the silo with
/// node `except`. Returns how much fitted.
pub fn put_in_silos(
    factory: &mut FactoryRes,
    silos: &Silos,
    body: BodyId,
    except: flow::NodeId,
    item: Item,
    kg: f64,
) -> f64 {
    let mut put = 0.0;
    for (m, node, b) in silos {
        if m.kind != MachineKind::Storage || b.0 != body || node.0 == except || put >= kg {
            continue;
        }
        if let Some(n) = factory.node_mut(node.0) {
            let room = (n.input_capacity - n.input.total()).max(0.0);
            let add = room.min(kg - put);
            n.input.add(item, add);
            put += add;
        }
    }
    put
}

/// Core metal a launcher can throw, kg/s.
pub fn launch_rate(kind: MachineKind) -> f64 {
    match kind {
        MachineKind::Driver => 100_000.0,
        MachineKind::Loop => 100.0e6,
        _ => 0.0,
    }
}

/// The team's progress. Replicated, on the same entity as [`TeamStats`].
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    /// Milestones reached; the next one is `MILESTONES[reached]`.
    pub reached: u8,
    /// Paid so far toward each of the next milestone's needs, kg.
    pub paid: [f64; 4],
    /// Core metal launched in all, kg.
    pub launched: f64,
    /// Launching now, kg/s.
    pub launch_rate: f64,
    /// Taking moons apart now, kg/s.
    #[serde(default)]
    pub strip_rate: f64,
}

impl Progress {
    pub fn next(&self) -> Option<&'static Milestone> {
        MILESTONES.get(self.reached as usize)
    }

    pub fn unlocked(&self, kind: MachineKind) -> bool {
        match MILESTONES.iter().position(|m| m.unlocks.contains(&kind)) {
            Some(i) => i < self.reached as usize,
            None => true,
        }
    }

    /// How far along need `i` of the next milestone is, kg of kg.
    pub fn need_status(&self, i: usize, need: Need, moon: Moon) -> (f64, f64) {
        match need {
            Need::Silo(_, kg) => (self.paid[i], kg),
            Need::Launched(kg) => (self.launched.min(kg), kg),
            Need::WholeCore => (self.launched, self.launched + moon.core_mass),
            Need::Unmade => (moon.removed.min(moon.removable), moon.removable),
        }
    }

    /// Pays the next milestone from `take(item, kg) -> kg taken`, and moves
    /// on while milestones are complete. Returns the milestones reached.
    pub fn advance(
        &mut self,
        moon: Moon,
        mut take: impl FnMut(Item, f64) -> f64,
    ) -> Vec<&'static str> {
        let mut reached = Vec::new();
        while let Some(m) = self.next() {
            let mut done = true;
            for (i, &need) in m.needs.iter().enumerate() {
                match need {
                    Need::Silo(item, kg) => {
                        if self.paid[i] < kg {
                            self.paid[i] += take(item, kg - self.paid[i]);
                        }
                        done &= self.paid[i] >= kg - 1e-6;
                    }
                    Need::Launched(kg) => done &= self.launched >= kg,
                    Need::WholeCore => done &= moon.core_mass <= 1.0 && self.launched > 0.0,
                    Need::Unmade => done &= moon.removed >= moon.removable * (1.0 - 1e-6),
                }
            }
            if !done {
                break;
            }
            reached.push(m.name);
            self.reached += 1;
            self.paid = [0.0; 4];
        }
        reached
    }
}

pub struct ProgressPlugin;

impl Plugin for ProgressPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            FixedUpdate,
            (launch, pay_milestones)
                .chain()
                .run_if(is_authority)
                .run_if(in_state(GameState::Playing)),
        )
        .add_systems(Update, announce.run_if(in_state(GameState::Playing)));
    }
}

/// Starting milestone, for testing: `MEGA_MILESTONE=n`.
pub fn starting_milestone() -> u8 {
    std::env::var("MEGA_MILESTONE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| match std::env::var("MEGA_VIEW").as_deref() {
            // Demo views start with what they show unlocked.
            Ok("swarm") => 1,
            Ok("core" | "dyson") => 2,
            _ => 0,
        })
}

/// Host: launchers throw core metal from the team inventory into orbit.
fn launch(
    time: Res<Time>,
    machines: Query<(&Machine, &crate::terrain::OnBody)>,
    mut inventory: ResMut<Inventory>,
    mut progress: Query<&mut Progress, With<TeamStats>>,
    grid: Res<crate::power::Grid>,
) {
    let Ok(mut p) = progress.single_mut() else {
        return;
    };
    let dt = time.delta_secs_f64();
    let capacity: f64 = machines
        .iter()
        .map(|(m, b)| launch_rate(m.kind) * grid.speed(b.0))
        .sum();
    let have = inventory.0.get(Res_::CoreMetal);
    let kg = (capacity * dt).min(have);
    if kg > 0.0 {
        inventory.0.add(Res_::CoreMetal, -kg);
        p.launched += kg;
    }
    let rate = if dt > 0.0 { kg / dt } else { 0.0 };
    // Smooth over about a second, and only send real changes.
    let smoothed = p.launch_rate + (rate - p.launch_rate) * (dt * 2.0).min(1.0);
    let smoothed = if smoothed < 1.0 { 0.0 } else { smoothed };
    if (smoothed - p.launch_rate).abs() > 0.02 * p.launch_rate.max(1.0) {
        p.launch_rate = smoothed;
    }
}

/// Host: pays the next milestone from the silos.
fn pay_milestones(
    planet: Res<PlanetRes>,
    mut factory: ResMut<FactoryRes>,
    silos: Silos,
    mut progress: Query<&mut Progress, With<TeamStats>>,
) {
    let Ok(mut p) = progress.single_mut() else {
        return;
    };
    let mut next = p.clone();
    let reached = next.advance(Moon::of(&planet), |item, kg| {
        // The team's goals count silos on every moon.
        take_from_silos(&mut factory, &silos, None, item, kg)
    });
    if next != *p {
        *p = next;
    }
    for name in reached {
        info!("Milestone reached: {name}");
    }
}

/// Everyone: announces each milestone as it's reached.
fn announce(
    progress: Query<&Progress, Changed<Progress>>,
    mut last: Local<Option<u8>>,
    mut tool: ResMut<Tool>,
) {
    let Ok(p) = progress.single() else { return };
    let before = last.replace(p.reached);
    let Some(before) = before else { return };
    if p.reached <= before {
        return;
    }
    let m = &MILESTONES[p.reached as usize - 1];
    let mut s = format!("MILESTONE: {}!", m.name);
    for &kind in m.unlocks {
        let _ = write!(s, "  Unlocked {} (key {})", kind.name(), kind.key());
    }
    tool.last_action = s;
}

/// The GOAL lines for the HUD.
pub fn describe(p: &Progress, moon: Moon, s: &mut String) {
    let fmt = crate::player::format_mass;
    match p.next() {
        Some(m) => {
            let _ = writeln!(
                s,
                "GOAL {}/{}  {}: {}",
                p.reached + 1,
                MILESTONES.len(),
                m.name,
                m.blurb
            );
            for (i, &need) in m.needs.iter().enumerate() {
                let (have, want) = p.need_status(i, need, moon);
                let what = match need {
                    Need::Silo(item, _) => format!("{} into silos", item.name()),
                    Need::Launched(_) => "Core metal launched".into(),
                    Need::WholeCore => "Whole core launched".into(),
                    Need::Unmade => "Moon taken apart".into(),
                };
                let _ = writeln!(s, "  {what:<26} {} / {}", fmt(have), fmt(want));
            }
            for &kind in m.unlocks {
                let _ = writeln!(s, "  Unlocks {} (key {})", kind.name(), kind.key());
            }
        }
        None => {
            let _ = writeln!(
                s,
                "ALL GOALS REACHED: the whole moon is a Dyson swarm around the sun"
            );
        }
    }
    if p.launched > 0.0 {
        let _ = write!(s, "DYSON SWARM  {} in orbit", fmt(p.launched));
        if p.launch_rate > 0.0 {
            let _ = write!(s, ", launching {}/s", fmt(p.launch_rate));
        }
        s.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The starter moon with this much core left, not taken apart.
    fn core(kg: f64) -> Moon {
        Moon {
            core_mass: kg,
            removed: 0.0,
            removable: 1e13,
        }
    }

    #[test]
    fn silos_pay_bit_by_bit_and_unlock() {
        let mut p = Progress::default();
        assert!(!p.unlocked(MachineKind::Hub));
        assert!(p.unlocked(MachineKind::Drill));
        let mut ingots = 1_500.0;
        let mut take = |item: Item, kg: f64| {
            if item != Item::IronIngot {
                return 0.0;
            }
            let got = kg.min(ingots);
            ingots -= got;
            got
        };
        assert!(p.advance(core(1e12), &mut take).is_empty());
        assert_eq!(p.paid[0], 1_500.0);
        ingots = 10_000.0;
        let mut take = |item: Item, kg: f64| {
            if item != Item::IronIngot {
                return 0.0;
            }
            let got = kg.min(ingots);
            ingots -= got;
            got
        };
        assert_eq!(p.advance(core(1e12), &mut take), vec!["Foundry"]);
        assert!(p.unlocked(MachineKind::Hub));
        assert!(!p.unlocked(MachineKind::Driver));
        // The next milestone wants parts, not ingots.
        assert_eq!(p.reached, 1);
        assert_eq!(p.paid, [0.0; 4]);
        assert_eq!(ingots, 9_500.0);
    }

    #[test]
    fn launching_reaches_the_end() {
        let mut p = Progress {
            reached: 2,
            ..default()
        };
        let mut none = |_: Item, _: f64| 0.0;
        p.launched = 20.0e9;
        assert_eq!(
            p.advance(core(5.0e11), &mut none),
            vec!["First collectors", "Swarm ring"]
        );
        assert!(p.unlocked(MachineKind::Loop));
        assert!(p.advance(core(5.0e11), &mut none).is_empty());
        assert_eq!(p.need_status(0, Need::WholeCore, core(5.0e11)).1, 5.2e11);
        assert_eq!(p.advance(core(0.0), &mut none), vec!["Hollow moon"]);
        // Then the rest of the moon.
        let mut moon = core(0.0);
        moon.removable = 1e13;
        moon.removed = 4e12;
        assert!(p.advance(moon, &mut none).is_empty());
        assert_eq!(p.need_status(0, Need::Unmade, moon), (4e12, 1e13));
        moon.removed = 1e13;
        assert_eq!(p.advance(moon, &mut none), vec!["Unmade moon"]);
        assert!(p.next().is_none());
    }
}
