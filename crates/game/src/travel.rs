//! Flying between the moons, and shipping cargo.
//!
//! A launch pad (key L) is loaded by conveyor: water for propellant (split
//! into hydrogen and oxygen, as rockets fuelled in space would be) and
//! anything else as cargo. Looking at a pad, E flies you to the other moon
//! with the load; C sends the load on its own, uncrewed. The cargo comes
//! out of the pad at the other end, ready to belt away. The water burned
//! follows the rocket equation for the ship plus its load, and the
//! delta-v depends on the orbits:
//!
//! - climbing out of one moon's gravity and landing on the other's, and
//! - a Hohmann transfer between the two moons' orbits round the giant,
//!   which is cheapest when the other moon is the right angle ahead (a
//!   launch window) and costs more the further off that you go.
//!
//! The flight itself is skipped: you land straight away. If the other moon
//! has no pad yet, your ship stays there and becomes one, so you can refuel
//! it and come back.

use crate::factory::{FactoryRes, Machine, MachineKind, Node, Placed, fmt_kg, spawn_machine};
use crate::net::{self, GameState};
use crate::player::{Player, Tool};
use crate::sky::{GIANT, sky_index, system};
use crate::terrain::{BodyId, DARK_MOON, OnBody, PlanetRes, STARTER};
use bevy::ecs::entity::MapEntities;
use bevy::input::keyboard::KeyCode;
use bevy::prelude::*;
use bevy_replicon::prelude::*;
use flow::Item;
use serde::{Deserialize, Serialize};
use std::f64::consts::{PI, TAU};

/// The ship and its crew, empty, kg.
pub const DRY_MASS: f64 = 10_000.0;
/// An uncrewed cargo ship, empty, kg.
pub const CARGO_DRY_MASS: f64 = 4_000.0;
/// Exhaust velocity of a hydrogen-oxygen engine, m/s.
pub const EXHAUST_VELOCITY: f64 = 4_400.0;

/// Fly from a pad to the other moon.
#[derive(Event, MapEntities, Serialize, Deserialize, Clone, Copy, Debug)]
pub struct TravelRequest {
    #[entities]
    pub pad: Entity,
    /// Whether the player rides along (or the load goes alone).
    pub crewed: bool,
}

/// The host to a player: you've landed here.
#[derive(Event, Serialize, Deserialize, Clone, Copy, Debug)]
pub struct Landed {
    pub body: BodyId,
    pub pos: [f32; 3],
    /// The pad, to turn and look at it.
    pub pad: [f32; 3],
}

pub struct TravelPlugin;

impl Plugin for TravelPlugin {
    fn build(&self, app: &mut App) {
        app.add_mapped_client_event::<TravelRequest>(Channel::Ordered)
            .add_server_event::<Landed>(Channel::Ordered)
            .add_observer(on_travel)
            .add_observer(on_landed)
            .add_systems(Update, travel_input.run_if(in_state(GameState::Playing)));
    }
}

/// Where you go from `from`.
pub fn destination(from: BodyId) -> BodyId {
    if from == STARTER { DARK_MOON } else { STARTER }
}

/// What a moon is called.
pub fn body_name(body: BodyId) -> &'static str {
    system().bodies[sky_index(body)].name
}

/// Where a ship lands on a moon with no pad yet: near the starting spot
/// on the starter moon; on the dark moon, in the middle of a mare near a
/// chosen spot, where the titanium is.
fn landing_dir(planets: &PlanetRes, body: BodyId) -> Vec3 {
    let start = match body {
        STARTER => Vec3::new(0.45, 0.55, 0.70).normalize(),
        _ => Vec3::new(-0.3, 0.25, 0.92).normalize(),
    };
    let spec = &planets.body(body).spec;
    // Walk out in a spiral until the ground is deep in a mare.
    let (u, v) = (
        start.any_orthonormal_vector(),
        start.cross(start.any_orthonormal_vector()),
    );
    for k in 0..400 {
        let a = k as f32 * 2.399_963;
        let r = (k as f32).sqrt() * 0.03;
        let d = (start + (u * a.cos() + v * a.sin()) * r).normalize();
        if spec.mare(d.as_dvec3()) > 0.95 {
            return d;
        }
    }
    start
}

/// The delta-v to fly from `from` to `to` leaving at time `t`, m/s.
pub fn delta_v(planets: &PlanetRes, t: f64, from: BodyId, to: BodyId) -> f64 {
    let sys = system();
    let giant = sys.position(GIANT, t);
    let a = sys.position(sky_index(from), t) - giant;
    let b = sys.position(sky_index(to), t) - giant;
    let mu = sys.bodies[GIANT].mu;
    let (r1, r2) = (a.length(), b.length());
    // The two burns of a Hohmann transfer between circular orbits.
    let hohmann = (mu / r1).sqrt() * ((2.0 * r2 / (r1 + r2)).sqrt() - 1.0).abs()
        + (mu / r2).sqrt() * (1.0 - (2.0 * r1 / (r1 + r2)).sqrt()).abs();
    // The transfer takes half an orbit; the target must be this far ahead
    // at departure to meet you there.
    let lead = PI * (1.0 - ((r1 + r2) / (2.0 * r2)).powf(1.5));
    let normal = sys.bodies[sky_index(from)]
        .orbit
        .map_or(bevy::math::DVec3::Y, |(_, o)| o.normal());
    let ahead = a.cross(b).dot(normal).atan2(a.dot(b));
    let off = (ahead - lead + PI).rem_euclid(TAU) - PI;
    // Leaving off the window means a faster, more expensive transfer.
    let transfer = hohmann * (1.0 + 1.5 * (1.0 - off.cos()));
    // Climbing out of one moon and landing on the other.
    let escape = |body: BodyId| {
        let p = planets.body(body);
        p.escape_velocity(p.spec.radius as f64)
    };
    escape(from) + transfer + escape(to)
}

/// Water burned for a given delta-v by a crewed ship carrying nothing
/// but its propellant, by the rocket equation.
pub fn propellant(dv: f64) -> f64 {
    DRY_MASS * ((dv / EXHAUST_VELOCITY).exp() - 1.0)
}

/// Water burned for a given delta-v by a ship of `dry` mass loaded with
/// `load` kg (the water to burn included): the rocket equation, with what's
/// left of the load as payload.
pub fn burn(dv: f64, dry: f64, load: f64) -> f64 {
    let k = (dv / EXHAUST_VELOCITY).exp() - 1.0;
    (dry + load) * k / (1.0 + k)
}

/// The cheapest launch in the next few hours: how long to wait, s, and the
/// water it takes, kg.
pub fn next_window(planets: &PlanetRes, t: f64, from: BodyId) -> (f64, f64) {
    let to = destination(from);
    let mut best = (0.0, f64::INFINITY);
    let mut wait = 0.0;
    // Long enough for the moons to line up again (about 5 hours).
    while wait <= 6.0 * 3600.0 {
        let kg = propellant(delta_v(planets, t + wait, from, to));
        if kg < best.1 - 0.5 {
            best = (wait, kg);
        }
        wait += 60.0;
    }
    best
}

/// HUD lines for a pad holding `load`.
pub fn describe(
    planets: &PlanetRes,
    t: f64,
    from: BodyId,
    load: &flow::Stock,
    unloaded: &flow::Stock,
    s: &mut String,
) {
    use crate::factory::fmt_kg;
    use std::fmt::Write;
    let to = destination(from);
    let total = load.total();
    let water = load.get(Item::Water);
    let _ = writeln!(
        s,
        "  Loaded {} / {} (water {})",
        fmt_kg(total),
        fmt_kg(crate::factory::PAD_HOLD),
        fmt_kg(water)
    );
    if unloaded.total() > 1.0 {
        let _ = writeln!(
            s,
            "  Unloaded {} waiting to be belted away",
            fmt_kg(unloaded.total())
        );
    }
    let dv = delta_v(planets, t, from, to);
    let crewed = burn(dv, DRY_MASS, total);
    let cargo = burn(dv, CARGO_DRY_MASS, total);
    let _ = writeln!(
        s,
        "  To {}: E to fly ({} water), C to send the load ({} water)",
        body_name(to),
        fmt_kg(crewed),
        fmt_kg(cargo)
    );
    let (wait, best) = next_window(planets, t, from);
    if wait > 0.0 {
        let now = propellant(dv);
        let _ = writeln!(
            s,
            "  Launch window in {} min ({:.0}% less water)",
            (wait / 60.0).round(),
            (1.0 - best / now) * 100.0
        );
    } else {
        let _ = writeln!(s, "  The launch window is open now");
    }
}

/// E on a pad asks the host to fly.
fn travel_input(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    tool: Res<Tool>,
    machines: Query<&Machine>,
) {
    let crewed = keys.just_pressed(KeyCode::KeyE);
    if !crewed && !keys.just_pressed(KeyCode::KeyC) {
        return;
    }
    if let Some(e) = tool.hover_machine
        && machines.get(e).is_ok_and(|m| m.kind == MachineKind::Pad)
    {
        commands.client_trigger(TravelRequest { pad: e, crewed });
    }
}

/// Host: flies a player from a pad, if it has the water.
#[allow(clippy::too_many_arguments)] // Bevy systems take their inputs as parameters.
fn on_travel(
    req: On<FromClient<TravelRequest>>,
    mut commands: Commands,
    planets: Option<Res<PlanetRes>>,
    sun: Res<crate::sky::Sun>,
    mut factory: ResMut<FactoryRes>,
    pads: Query<(&Machine, &Node, &OnBody, &Placed)>,
) {
    let Some(planets) = planets else { return };
    let Ok((m, node, from, _)) = pads.get(req.pad) else {
        return;
    };
    if m.kind != MachineKind::Pad {
        return;
    }
    let to = destination(from.0);
    let Some(load) = factory.node(node.0).map(|n| n.input.clone()) else {
        return;
    };
    let dry = if req.crewed { DRY_MASS } else { CARGO_DRY_MASS };
    let need = burn(delta_v(&planets, sun.t, from.0, to), dry, load.total());
    let have = load.get(Item::Water);
    if have < need {
        net::reply(
            &mut commands,
            req.client_id,
            format!(
                "Needs {} of water to reach {} with this load (has {})",
                fmt_kg(need),
                body_name(to),
                fmt_kg(have)
            ),
        );
        return;
    }
    // Burn the water; the rest of the load is cargo.
    let mut cargo = load;
    cargo.take(Item::Water, need);
    // Land at a pad there, or make the ship into one.
    let existing = pads
        .iter()
        .find(|(m, _, b, _)| m.kind == MachineKind::Pad && b.0 == to)
        .map(|(_, n, _, p)| (n.0, p.pos()));
    if let Some((dest, _)) = existing {
        let waiting = factory.node(dest).map_or(0.0, |n| n.output.total());
        if cargo.total() > 1.0 && waiting + cargo.total() > crate::factory::PAD_HOLD {
            net::reply(
                &mut commands,
                req.client_id,
                format!(
                    "The pad on {} still holds {} of unloaded cargo: belt it away first",
                    body_name(to),
                    fmt_kg(waiting)
                ),
            );
            return;
        }
    }
    if let Some(n) = factory.node_mut(node.0) {
        n.input = flow::Stock::default();
    }
    let (dest, at) = match existing {
        Some(x) => x,
        None => {
            let dir = landing_dir(&planets, to);
            let p = dir * planets.body(to).height_at_dir(dir.as_dvec3());
            let (_, n) = spawn_machine(
                &mut commands,
                &mut factory,
                &planets,
                to,
                MachineKind::Pad,
                p,
            );
            (n, p)
        }
    };
    let carried = cargo.total();
    if let Some(n) = factory.node_mut(dest) {
        for (item, kg) in cargo.iter() {
            n.output.add(item, kg);
        }
    }
    info!(
        "A {} ship flew to {}, burning {need:.0} kg of water and carrying {carried:.0} kg",
        if req.crewed { "crewed" } else { "cargo" },
        body_name(to)
    );
    let what = if carried > 0.0 {
        format!(" with {} of cargo", fmt_kg(carried))
    } else {
        String::new()
    };
    if !req.crewed {
        net::reply(
            &mut commands,
            req.client_id,
            format!(
                "Sent a ship to {}{what} ({} of water burned)",
                body_name(to),
                fmt_kg(need)
            ),
        );
        return;
    }
    // Step off the pad.
    let up = at.normalize();
    let side = up.any_orthonormal_vector();
    let r = planets.body(to).spec.radius;
    let dir = (up + side * 9.0 / r).normalize();
    let ground = planets.body(to).height_at_dir(dir.as_dvec3());
    commands.server_trigger(ToClients {
        targets: SendTargets::Single(req.client_id),
        message: Landed {
            body: to,
            pos: (dir * (ground + 0.5)).into(),
            pad: at.into(),
        },
    });
    net::reply(
        &mut commands,
        req.client_id,
        format!(
            "Landed on {}{what} ({} of water burned)",
            body_name(to),
            fmt_kg(need)
        ),
    );
}

/// Player: arrives on the other moon.
fn on_landed(
    landed: On<Landed>,
    planets: Option<ResMut<PlanetRes>>,
    mut players: Query<&mut Player>,
) {
    let Some(mut planets) = planets else { return };
    if landed.body as usize >= planets.bodies.len() {
        return;
    }
    planets.here = landed.body;
    if let Ok(mut p) = players.single_mut() {
        let pos = Vec3::from(landed.pos);
        let up = pos.normalize();
        p.pos = pos;
        p.vel = Vec3::ZERO;
        let to_pad = Vec3::from(landed.pad) - pos;
        p.forward = (to_pad - up * to_pad.dot(up)).normalize_or(up.any_orthonormal_vector());
        p.pitch = 0.15;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_windows_come_and_go() {
        let planets = PlanetRes::new(5);
        let mut costs = Vec::new();
        let mut t = 0.0;
        while t < 6.0 * 3600.0 {
            costs.push(propellant(delta_v(&planets, t, STARTER, DARK_MOON)));
            t += 120.0;
        }
        let lo = costs.iter().cloned().fold(f64::INFINITY, f64::min);
        let hi = costs.iter().cloned().fold(0.0, f64::max);
        // A few hundred kilograms of water, and the window matters.
        assert!(lo > 100.0 && hi < 2_000.0, "{lo} {hi}");
        assert!(hi > lo * 1.1, "{lo} {hi}");
        let (wait, best) = next_window(&planets, 0.0, STARTER);
        assert!(wait >= 0.0 && (best - lo).abs() < lo * 0.05);
        // Both ways.
        assert!(propellant(delta_v(&planets, 0.0, DARK_MOON, STARTER)) > 100.0);
    }

    #[test]
    fn cargo_costs_water_and_uncrewed_ships_are_cheaper() {
        let dv = 160.0;
        // Loaded with just enough water, the ship burns all of it.
        let empty = propellant(dv);
        assert!((burn(dv, DRY_MASS, empty) - empty).abs() < 1e-6);
        // Loading 5 t costs more water; an uncrewed ship less.
        assert!(burn(dv, DRY_MASS, 5_000.0) > empty);
        assert!(burn(dv, CARGO_DRY_MASS, 5_000.0) < burn(dv, DRY_MASS, 5_000.0));
        // The water burned plus what's left reach the same total as the
        // rocket equation from the start: m0 / m1 = e^(dv / ve).
        let load = 6_000.0;
        let b = burn(dv, DRY_MASS, load);
        let ratio = (DRY_MASS + load) / (DRY_MASS + load - b);
        assert!((ratio - (dv / EXHAUST_VELOCITY).exp()).abs() < 1e-9);
    }

    #[test]
    fn the_rocket_equation() {
        assert_eq!(propellant(0.0), 0.0);
        // One exhaust velocity of delta-v takes e - 1 times the dry mass.
        let kg = propellant(EXHAUST_VELOCITY);
        assert!((kg / DRY_MASS - (std::f64::consts::E - 1.0)).abs() < 1e-9);
    }
}
