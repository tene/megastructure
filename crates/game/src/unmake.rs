//! Taking a whole moon apart. Once a moon's core has been pumped out, its
//! swarm hubs turn on the rest: the robots strip the mantle and crust and
//! throw it all into orbit, where it becomes more Dyson swarm. Energy is
//! what limits them. Every kg has to be lifted out of the moon's gravity,
//! and the swarm powers that with the part of its beam the receivers aren't
//! taking. So the more is launched, the faster it goes, and the smaller the
//! moon gets, the less each kg costs. That's how the real proposals for
//! taking Mercury apart work too.
//!
//! The moon shrinks evenly: every shape on it, pits included, scales down
//! with it. Machines and players ride the ground down. The robots stop at
//! a last small nugget, so there's still somewhere to stand.

use crate::factory::{Drill, Placed};
use crate::net::{GameState, TeamStats, is_authority};
use crate::player::Player;
use crate::power::Beam;
use crate::progress::Progress;
use crate::swarm::ColonyState;
use crate::terrain::{
    BodyId, OnBody, PlanetRes, TerrainEdited, TerrainLog, TerrainOp, edit_terrain,
};
use bevy::prelude::*;

/// The size a moon is stripped down to, as a fraction of the original:
/// the last nugget.
pub const MIN_SCALE: f32 = 0.05;
/// Share of the beamed power that ends up lifting rock out of the moon's
/// gravity (the rest is lost driving the launchers).
pub const EFFICIENCY: f64 = 0.5;
/// How often the moon is shrunk, s.
const STEP: f32 = 1.0;

pub struct UnmakePlugin;

impl Plugin for UnmakePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            FixedUpdate,
            strip
                .run_if(is_authority)
                .run_if(in_state(GameState::Playing)),
        )
        .add_systems(Update, ride_the_ground.run_if(resource_exists::<PlanetRes>));
    }
}

/// Energy to lift one kg off a body of mass `mass` and radius `r` and away,
/// counting what's lost on the way, J.
pub fn lift_energy(planets: &PlanetRes, body: BodyId) -> f64 {
    let p = planets.body(body);
    let v = p.escape_velocity(p.radius() as f64);
    0.5 * v * v / EFFICIENCY
}

/// Whether a body is being taken apart: its core is gone, a swarm hub is
/// on it, and there's more than the last nugget left.
pub fn being_unmade(planets: &PlanetRes, body: BodyId, has_hub: bool) -> bool {
    let p = planets.body(body);
    has_hub && p.core_mass() <= 0.0 && p.scale() > MIN_SCALE + 1e-4
}

/// Host: strips every moon being taken apart, with the swarm's spare beam.
#[allow(clippy::too_many_arguments)] // Bevy systems take their inputs as parameters.
fn strip(
    time: Res<Time>,
    mut timer: Local<f32>,
    mut last_tenths: Local<[u32; crate::terrain::BODY_COUNT as usize]>,
    planets: Option<ResMut<PlanetRes>>,
    mut log: ResMut<TerrainLog>,
    mut edited: MessageWriter<TerrainEdited>,
    beam: Res<Beam>,
    hubs: Query<&OnBody, With<ColonyState>>,
    mut progress: Query<&mut Progress, With<TeamStats>>,
) {
    let Some(mut planets) = planets else { return };
    *timer += time.delta_secs();
    if *timer < STEP {
        return;
    }
    let dt = *timer as f64;
    *timer = 0.0;
    let Ok(mut p) = progress.single_mut() else {
        return;
    };
    let active: Vec<BodyId> = (0..planets.bodies.len() as BodyId)
        .filter(|&b| being_unmade(&planets, b, hubs.iter().any(|h| h.0 == b)))
        .collect();
    let mut rate = 0.0;
    if !active.is_empty() {
        // What the receivers don't take, shared between the moons.
        let spare = (beam.available - beam.wanted * beam.share).max(0.0);
        let power = spare / active.len() as f64;
        for b in active {
            let kg = power * dt / lift_energy(&planets, b);
            let before = planets.body(b).mass();
            let scale = planets.body(b).scale_without(kg).max(MIN_SCALE);
            edit_terrain(
                &mut planets,
                b,
                &mut log,
                &mut edited,
                TerrainOp::Shrink { scale },
            );
            let taken = before - planets.body(b).mass();
            let tenths = (planets.body(b).fraction_removed() * 10.0) as u32;
            if tenths != last_tenths[b as usize] {
                last_tenths[b as usize] = tenths;
                info!(
                    "{}: {}0% taken apart, {:.0} m across, {:.3e} kg/s",
                    crate::travel::body_name(b),
                    tenths,
                    planets.body(b).radius() * 2.0,
                    taken / dt
                );
            }
            p.launched += taken;
            rate += taken / dt;
        }
    }
    if (rate - p.strip_rate).abs() > 0.02 * p.strip_rate.max(1.0) {
        p.strip_rate = rate;
    }
}

/// Everyone: when a body shrinks, what stands on it moves down with the
/// ground. The host moves the machines; each player moves themselves.
fn ride_the_ground(
    mut edits: MessageReader<TerrainEdited>,
    planets: Res<PlanetRes>,
    role: Res<crate::net::Role>,
    mut machines: Query<(&mut Placed, &OnBody, Option<&mut Drill>)>,
    mut players: Query<&mut Player>,
) {
    for e in edits.read() {
        if e.rescale == 1.0 {
            continue;
        }
        let k = e.rescale;
        if *role != crate::net::Role::Client {
            for (mut placed, on, drill) in &mut machines {
                if on.0 != e.body {
                    continue;
                }
                placed.pos = (Vec3::from(placed.pos) * k).into();
                if let Some(mut d) = drill {
                    d.built_at *= k;
                }
            }
        }
        if e.body == planets.here {
            for mut p in &mut players {
                p.pos *= k;
                p.vel *= k;
            }
        }
    }
}

/// The HUD line for a body being taken apart, if it is.
pub fn describe(planets: &PlanetRes, progress: Option<&Progress>, s: &mut String) {
    use std::fmt::Write;
    let p = planets.body(planets.here);
    if p.scale() >= 1.0 {
        return;
    }
    let fmt = crate::player::format_mass;
    let _ = write!(
        s,
        "TAKING THE MOON APART  {:.1}% launched, {:.0} m across",
        p.fraction_removed() * 100.0,
        p.radius() * 2.0
    );
    if p.scale() <= MIN_SCALE + 1e-4 {
        s.push_str(": only the last nugget is left");
    } else if let Some(pr) = progress
        && pr.strip_rate > 0.0
    {
        let _ = write!(s, ", {}/s", fmt(pr.strip_rate));
    }
    s.push('\n');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_smaller_moon_is_cheaper_to_lift_off() {
        let mut planets = PlanetRes::new(1);
        let e0 = lift_energy(&planets, crate::terrain::STARTER);
        // About 77 m/s to escape: 3 kJ/kg, 6 kJ/kg with losses.
        assert!(e0 > 5_000.0 && e0 < 7_000.0, "{e0}");
        planets.body_mut(crate::terrain::STARTER).set_scale(0.5);
        let e1 = lift_energy(&planets, crate::terrain::STARTER);
        // v^2 goes as mass over radius: an eighth over a half.
        assert!((e1 / e0 - 0.25).abs() < 1e-6, "{}", e1 / e0);
    }

    #[test]
    fn only_hollow_moons_with_a_hub_are_taken_apart() {
        let planets = PlanetRes::new(1);
        // The core is still there.
        assert!(!being_unmade(&planets, crate::terrain::STARTER, true));
    }
}
