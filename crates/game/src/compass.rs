//! A compass strip across the top of the screen: headings, other players
//! and swarm hubs, with markers pinned to the edge when they're behind you.
//!
//! "North" is toward the planet's +Y pole, flattened onto the ground where
//! you stand.

use crate::factory::{Machine, MachineKind, Placed};
use crate::net::{Avatar, GameState, LocalId};
use crate::player::Player;
use crate::terrain::{OnBody, PlanetRes};
use bevy::prelude::*;
use std::f32::consts::{PI, TAU};

/// Width of the strip, px, and the field of view it covers.
const WIDTH: f32 = 640.0;
const SPAN: f32 = PI; // 180 degrees across
const PLAYER_COLOR: Color = Color::srgb(0.45, 0.95, 1.0);
const HUB_COLOR: Color = Color::srgb(0.75, 0.55, 1.0);

pub struct CompassPlugin;

impl Plugin for CompassPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, setup)
            .add_systems(Update, update.run_if(in_state(GameState::Playing)));
    }
}

#[derive(Component)]
struct Strip;

/// One reusable label on the strip.
#[derive(Component)]
struct Mark;

fn setup(mut commands: Commands) {
    commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                top: px(6),
                left: percent(50),
                margin: UiRect::left(px(-WIDTH / 2.0)),
                width: px(WIDTH),
                height: px(44),
                border: UiRect::bottom(px(2)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.35)),
            BorderColor::all(Color::srgba(1.0, 1.0, 1.0, 0.4)),
            Strip,
        ))
        .with_children(|c| {
            // The centre notch.
            c.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: px(WIDTH / 2.0 - 1.0),
                    top: px(30),
                    width: px(2),
                    height: px(14),
                    ..default()
                },
                BackgroundColor(Color::WHITE),
            ));
        });
}

/// Heading of `v` at a point with up vector `up`, radians clockwise from
/// north.
fn bearing(up: Vec3, v: Vec3) -> f32 {
    let mut north = Vec3::Y - up * up.y;
    if north.length_squared() < 1e-6 {
        north = Vec3::Z - up * up.z;
    }
    let north = north.normalize();
    let east = north.cross(up);
    v.dot(east).atan2(v.dot(north))
}

fn wrap(a: f32) -> f32 {
    (a + PI).rem_euclid(TAU) - PI
}

#[allow(clippy::too_many_arguments)] // Bevy systems take their inputs as parameters.
fn update(
    mut commands: Commands,
    players: Query<&Player>,
    id: Res<LocalId>,
    avatars: Query<&Avatar>,
    machines: Query<(&Machine, &Placed, &OnBody)>,
    planet: Res<PlanetRes>,
    strip: Query<Entity, With<Strip>>,
    mut marks: Query<
        (
            Entity,
            &mut Node,
            &mut Text,
            &mut TextColor,
            &mut Visibility,
        ),
        With<Mark>,
    >,
) {
    let (Ok(p), Ok(strip)) = (players.single(), strip.single()) else {
        return;
    };
    let up = p.up();
    let heading = bearing(up, p.forward);
    let radius = p.pos.length();

    // (bearing, label, colour, row): row 0 is headings, 1 is markers.
    let mut items: Vec<(f32, String, Color, u8)> = Vec::new();
    for (k, name) in ["N", "NE", "E", "SE", "S", "SW", "W", "NW"]
        .iter()
        .enumerate()
    {
        let c = if k % 2 == 0 {
            Color::WHITE
        } else {
            Color::srgba(1.0, 1.0, 1.0, 0.6)
        };
        items.push((k as f32 * TAU / 8.0, name.to_string(), c, 0));
    }
    let mut target = |pos: Vec3, label: &str, color: Color| {
        let to = pos - p.pos;
        let flat = to - up * to.dot(up);
        if flat.length() < 1.0 {
            return;
        }
        let dist = pos.normalize().angle_between(up) * radius;
        items.push((
            bearing(up, flat),
            format!("{label} {}", distance(dist)),
            color,
            1,
        ));
    };
    let here = planet.here;
    for a in &avatars {
        if a.id != id.0 && a.body == here {
            let who = if a.id == 0 { "Host" } else { "Player" };
            target(Vec3::from(a.pos), who, PLAYER_COLOR);
        }
    }
    for (m, placed, body) in &machines {
        if m.kind == MachineKind::Hub && body.0 == here {
            target(placed.pos(), "Hub", HUB_COLOR);
        }
    }

    let mut pool: Vec<_> = marks.iter_mut().collect();
    for (k, (b, label, color, row)) in items.iter().enumerate() {
        let rel = wrap(b - heading);
        let half = SPAN / 2.0;
        // Markers stay on the strip, pinned to an edge, when out of view.
        let (rel, text) = if *row == 1 && rel.abs() > half {
            let arrow = if rel > 0.0 { ">" } else { "<" };
            let t = if rel > 0.0 {
                format!("{label} {arrow}")
            } else {
                format!("{arrow} {label}")
            };
            (rel.clamp(-half, half), t)
        } else {
            (rel, label.clone())
        };
        if rel.abs() > half {
            if let Some((_, _, _, _, vis)) = pool.get_mut(k) {
                **vis = Visibility::Hidden;
            }
            continue;
        }
        let x = WIDTH / 2.0 + rel / half * (WIDTH / 2.0);
        // Rough centring: labels are about 8 px per character.
        let w = 8.5 * text.chars().count() as f32;
        let left = (x - w / 2.0).clamp(0.0, WIDTH - w);
        let top = if *row == 0 { 2.0 } else { 22.0 };
        match pool.get_mut(k) {
            Some((_, node, t, c, vis)) => {
                node.left = px(left);
                node.top = px(top);
                if t.0 != text {
                    t.0 = text;
                }
                c.0 = *color;
                **vis = Visibility::Inherited;
            }
            None => {
                let e = commands
                    .spawn((
                        Mark,
                        Node {
                            position_type: PositionType::Absolute,
                            left: px(left),
                            top: px(top),
                            ..default()
                        },
                        Text::new(text),
                        TextFont::from_font_size(15.0),
                        TextColor(*color),
                        Visibility::Inherited,
                    ))
                    .id();
                commands.entity(strip).add_child(e);
            }
        }
    }
    for (_, _, _, _, vis) in pool.iter_mut().skip(items.len()) {
        **vis = Visibility::Hidden;
    }
}

fn distance(m: f32) -> String {
    if m >= 1000.0 {
        format!("{:.1} km", m / 1000.0)
    } else {
        format!("{m:.0} m")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearings_go_clockwise_from_north() {
        // Standing on the +Z side of the planet: north is +Y, east is +X?
        let up = Vec3::Z;
        let north = bearing(up, Vec3::Y);
        let east = bearing(up, Vec3::Y.cross(up));
        assert!(north.abs() < 1e-5);
        assert!((east - PI / 2.0).abs() < 1e-5);
        assert!((wrap(3.0 * PI / 2.0) + PI / 2.0).abs() < 1e-5);
    }
}
