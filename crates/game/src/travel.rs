//! Flying between the moons.
//!
//! A launch pad (key L) holds water, belted in from a smelter melting ice.
//! Looking at a pad and pressing E flies you to the other moon, burning
//! water as propellant (split into hydrogen and oxygen, as real rockets
//! made in space would be fuelled). How much depends on the orbits:
//!
//! - climbing out of one moon's gravity and landing on the other's, and
//! - a Hohmann transfer between the two moons' orbits round the giant,
//!   which is cheapest when the other moon is the right angle ahead (a
//!   launch window) and costs more the further off that you go.
//!
//! The flight itself is skipped: you land straight away. If the other moon
//! has no pad yet, your ship stays there and becomes one, so you can refuel
//! it and come back.

use crate::factory::{FactoryRes, Machine, MachineKind, Node, Placed, spawn_machine};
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

/// The ship, its crew and cargo, empty of propellant, kg.
pub const DRY_MASS: f64 = 10_000.0;
/// Exhaust velocity of a hydrogen-oxygen engine, m/s.
pub const EXHAUST_VELOCITY: f64 = 4_400.0;

/// Fly from a pad to the other moon.
#[derive(Event, MapEntities, Serialize, Deserialize, Clone, Copy, Debug)]
pub struct TravelRequest {
    #[entities]
    pub pad: Entity,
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

/// Water burned for a given delta-v, by the rocket equation.
pub fn propellant(dv: f64) -> f64 {
    DRY_MASS * ((dv / EXHAUST_VELOCITY).exp() - 1.0)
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

/// HUD lines for a pad.
pub fn describe(planets: &PlanetRes, t: f64, from: BodyId, water: f64, s: &mut String) {
    use std::fmt::Write;
    let to = destination(from);
    let now = propellant(delta_v(planets, t, from, to));
    let (wait, best) = next_window(planets, t, from);
    let _ = writeln!(
        s,
        "  Water tank {} / {}",
        crate::factory::fmt_kg(water),
        crate::factory::fmt_kg(crate::factory::PAD_TANK)
    );
    let _ = writeln!(
        s,
        "  To {} now: {} of water   (E to launch)",
        body_name(to),
        crate::factory::fmt_kg(now)
    );
    if wait > 0.0 {
        let _ = writeln!(
            s,
            "  Launch window in {} min: {}",
            (wait / 60.0).round(),
            crate::factory::fmt_kg(best)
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
    if !keys.just_pressed(KeyCode::KeyE) {
        return;
    }
    if let Some(e) = tool.hover_machine
        && machines.get(e).is_ok_and(|m| m.kind == MachineKind::Pad)
    {
        commands.client_trigger(TravelRequest { pad: e });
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
    let need = propellant(delta_v(&planets, sun.t, from.0, to));
    let have = factory
        .node(node.0)
        .map_or(0.0, |n| n.input.get(Item::Water));
    if have < need {
        net::reply(
            &mut commands,
            req.client_id,
            format!(
                "Launch pad needs {} of water to reach {} (has {})",
                crate::factory::fmt_kg(need),
                body_name(to),
                crate::factory::fmt_kg(have)
            ),
        );
        return;
    }
    if let Some(n) = factory.node_mut(node.0) {
        n.input.take(Item::Water, need);
    }
    // Land beside a pad there, or make the ship into one.
    let pad = pads
        .iter()
        .find(|(m, _, b, _)| m.kind == MachineKind::Pad && b.0 == to)
        .map(|(_, _, _, p)| p.pos());
    let at = match pad {
        Some(p) => p,
        None => {
            let dir = landing_dir(&planets, to);
            let p = dir * planets.body(to).height_at_dir(dir.as_dvec3());
            spawn_machine(
                &mut commands,
                &mut factory,
                &planets,
                to,
                MachineKind::Pad,
                p,
            );
            p
        }
    };
    // Step off the pad.
    let up = at.normalize();
    let side = up.any_orthonormal_vector();
    let r = planets.body(to).spec.radius;
    let dir = (up + side * 9.0 / r).normalize();
    let ground = planets.body(to).height_at_dir(dir.as_dvec3());
    info!(
        "A player flew to {}, burning {need:.0} kg of water",
        body_name(to)
    );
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
            "Landed on {} ({} of water burned)",
            body_name(to),
            crate::factory::fmt_kg(need)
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
    fn the_rocket_equation() {
        assert_eq!(propellant(0.0), 0.0);
        // One exhaust velocity of delta-v takes e - 1 times the dry mass.
        let kg = propellant(EXHAUST_VELOCITY);
        assert!((kg / DRY_MASS - (std::f64::consts::E - 1.0)).abs() < 1e-9);
    }
}
