//! On-screen readouts: planet mass and gravity, where you are, what you are
//! pointing at, and what you have dug up.

use crate::net::{Avatar, GameState, NetStatus, TeamStats};
use crate::player::{Player, SCAN_RANGE, SENSOR_RANGE, Tool, ToolMode, format_mass};
use crate::terrain::PlanetRes;
use bevy::diagnostic::{DiagnosticsStore, FrameTimeDiagnosticsPlugin};
use bevy::prelude::*;
use planet::Resource;
use std::fmt::Write;

pub struct HudPlugin;

impl Plugin for HudPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(FrameTimeDiagnosticsPlugin::default())
            .add_systems(Startup, setup)
            .add_systems(
                Update,
                (
                    (update, goal_panel).run_if(in_state(GameState::Playing)),
                    waiting.run_if(not(in_state(GameState::Playing))),
                ),
            );
    }
}

#[derive(Component)]
struct HudText;

#[derive(Component)]
struct GoalText;

fn setup(mut commands: Commands) {
    commands.spawn((
        Text::new(""),
        TextColor(Color::srgb(0.92, 0.94, 0.98)),
        TextShadow::default(),
        Node {
            position_type: PositionType::Absolute,
            top: px(58),
            left: px(12),
            ..default()
        },
        HudText,
    ));
    commands.spawn((
        Text::new(""),
        TextFont::from_font_size(15.0),
        TextColor(Color::srgb(1.0, 0.86, 0.55)),
        TextShadow::default(),
        Node {
            position_type: PositionType::Absolute,
            bottom: px(12),
            right: px(12),
            max_width: px(470),
            padding: UiRect::all(px(8)),
            ..default()
        },
        BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.35)),
        GoalText,
    ));
    commands.spawn((
        Text::new("+"),
        TextColor(Color::srgba(1.0, 1.0, 1.0, 0.7)),
        Node {
            position_type: PositionType::Absolute,
            left: percent(50),
            top: percent(50),
            ..default()
        },
    ));
}

/// The current goal and the Dyson swarm, top right.
fn goal_panel(
    planet: Res<PlanetRes>,
    progress: Query<&crate::progress::Progress>,
    power: Query<&crate::power::PowerStats>,
    mut text: Query<&mut Text, With<GoalText>>,
) {
    let (Ok(p), Ok(mut text)) = (progress.single(), text.single_mut()) else {
        return;
    };
    let mut s = String::new();
    if let Some(power) = power
        .single()
        .ok()
        .and_then(|p| p.bodies.get(planet.here as usize))
    {
        s.push_str(&crate::power::describe(power));
        s.push('\n');
    }
    crate::progress::describe(p, crate::progress::Moon::of(&planet), &mut s);
    crate::unmake::describe(&planet, Some(p), &mut s);
    let s = s.trim_end();
    if text.0 != s {
        text.0 = s.to_string();
    }
}

/// Before the world arrives: just the connection status.
fn waiting(net: Res<NetStatus>, mut text: Query<&mut Text, With<HudText>>) {
    if let Ok(mut text) = text.single_mut()
        && text.0 != net.0
    {
        text.0 = net.0.clone();
    }
}

#[allow(clippy::too_many_arguments)] // Bevy systems take their inputs as parameters.
fn update(
    planet: Res<PlanetRes>,
    players: Query<&Player>,
    tool: Res<Tool>,
    team: Query<&TeamStats>,
    avatars: Query<&Avatar>,
    colonies: Query<(&crate::swarm::ColonyView, &crate::terrain::OnBody)>,
    net: Res<NetStatus>,
    mut text: Query<&mut Text, With<HudText>>,
    diagnostics: Res<DiagnosticsStore>,
    hover: Res<crate::factory::HoverInfo>,
    sun: Res<crate::sky::Sun>,
) {
    let (Ok(p), Ok(mut text)) = (players.single(), text.single_mut()) else {
        return;
    };
    let r = p.pos.length();
    let dir = p.up().as_dvec3();
    let original = planet.spec.base_height(dir) * planet.scale();
    let ground = planet.height_at_dir(dir);

    let mut s = String::new();
    let fps = diagnostics
        .get(&FrameTimeDiagnosticsPlugin::FPS)
        .and_then(|d| d.smoothed());
    let frame_ms = diagnostics
        .get(&FrameTimeDiagnosticsPlugin::FRAME_TIME)
        .and_then(|d| d.smoothed());
    if let (Some(fps), Some(ms)) = (fps, frame_ms) {
        let _ = write!(s, "{fps:.0} FPS ({ms:.1} ms)   ");
    }
    let players = avatars.iter().count().max(1);
    let _ = writeln!(
        s,
        "{}   {players} player{}",
        net.0,
        if players == 1 { "" } else { "s" }
    );
    let _ = writeln!(
        s,
        "{}   seed {}   radius {:.0} m",
        crate::travel::body_name(planet.here).to_uppercase(),
        planet.seed(),
        planet.radius()
    );
    let _ = writeln!(
        s,
        "Mass {:.4e} kg   removed {:.5}%   gravity {:.3} m/s2   escape {:.1} m/s",
        planet.mass(),
        planet.fraction_removed() * 100.0,
        planet.gravity_at(r as f64),
        planet.escape_velocity(r as f64),
    );
    let _ = writeln!(
        s,
        "{}   ground {:+.1} m vs original surface   altitude {:.1} m",
        if p.flying { "FLYING" } else { "Walking" },
        ground - original,
        r - ground,
    );
    let hour = sun.local_hour(p.up());
    let height = p.up().dot(sun.dir).asin().to_degrees();
    let _ = writeln!(
        s,
        "Local time {:02}:{:02}   {}   sun {}{}",
        hour as u32,
        (hour.fract() * 60.0) as u32,
        crate::sky::season(sun.t, p.up()),
        if height > 0.0 {
            format!("{height:.0} degrees up")
        } else {
            "down".to_string()
        },
        if let Some(by) = sun.eclipser() {
            format!(
                "   ECLIPSE: {by} hides {:.0}% of the sun",
                (1.0 - sun.light) * 100.0
            )
        } else {
            String::new()
        }
    );
    match (tool.target, tool.target_material) {
        (Some(t), Some(m)) => {
            let ores = planet
                .spec
                .ores_at((t - t.normalize() * 0.05) / planet.scale(), m);
            let _ = write!(
                s,
                "Target: {}  {:.1} m away",
                m.name(),
                (t - p.eye()).length()
            );
            for (name, f) in [
                ("iron", ores.iron),
                ("ilmenite", ores.ilmenite),
                ("ice", ores.ice),
            ] {
                if f > 0.01 {
                    let _ = write!(s, "  {name} {:.0}%", f * 100.0);
                }
            }
            s.push('\n');
        }
        _ => s.push_str("Target: none in reach\n"),
    }
    match tool.mode {
        ToolMode::Dig => {
            let _ = writeln!(
                s,
                "[1] DIG  radius {:.1} m   {}",
                tool.radius, tool.last_action
            );
        }
        ToolMode::Scan => {
            let _ = writeln!(
                s,
                "[2] SCANNER  depth {SCAN_RANGE:.0} m, sensor {SENSOR_RANGE:.0} m"
            );
            match tool.anomaly {
                Some(a) => {
                    let level = if a.strength > 0.05 {
                        "STRONG"
                    } else if a.strength > 0.005 {
                        "medium"
                    } else {
                        "faint"
                    };
                    let up = p.up();
                    let to = a.centre - p.eye();
                    let flat = to - up * to.dot(up);
                    let ahead = flat.normalize_or_zero().dot(p.forward);
                    let side = flat.normalize_or_zero().dot(p.right());
                    let bearing = if ahead > 0.7 {
                        "ahead"
                    } else if ahead < -0.7 {
                        "behind"
                    } else if side > 0.0 {
                        "to the right"
                    } else {
                        "to the left"
                    };
                    let _ = writeln!(
                        s,
                        "  Anomaly: {} {level}, {bearing}, {:.0} m along the ground, {:.0} m down",
                        a.kind.name(),
                        flat.length(),
                        (-to.dot(up)).max(0.0)
                    );
                }
                None => s.push_str("  Anomaly: nothing nearby\n"),
            }
            match &tool.scan {
                Some(scan) => {
                    for kind in planet::OreKind::ALL {
                        match scan.get(kind) {
                            Some(hit) => {
                                let _ = writeln!(
                                    s,
                                    "  {:<10} {:>3.0}% at {:.0} m",
                                    kind.name(),
                                    hit.grade * 100.0,
                                    hit.depth
                                );
                            }
                            None => {
                                let _ = writeln!(s, "  {:<10}   -", kind.name());
                            }
                        }
                    }
                }
                None => s.push_str("  Point at the ground to scan beneath it\n"),
            }
        }
        ToolMode::Build(kind) => {
            let _ = writeln!(
                s,
                "[{}] BUILD {} ({})   click to place   {}",
                kind.key(),
                kind.name(),
                crate::progress::cost_text(kind),
                tool.last_action
            );
        }
        ToolMode::Link => {
            let step = if tool.link_from.is_some() {
                "click the destination"
            } else {
                "click the source machine"
            };
            let _ = writeln!(s, "[6] CONVEYOR   {step}   {}", tool.last_action);
        }
    }
    if !hover.0.is_empty() {
        s.push_str(&hover.0);
    }
    // Swarms on this moon.
    let here: Vec<&crate::swarm::ColonyView> = colonies
        .iter()
        .filter(|(_, b)| b.0 == planet.here)
        .map(|(c, _)| c)
        .collect();
    let robots: u64 = here.iter().map(|c| c.robots).sum();
    if robots > 0 {
        let _ = writeln!(
            s,
            "\nSWARM  {} robots in {} pit{}",
            crate::swarm::count(robots),
            here.len(),
            if here.len() == 1 { "" } else { "s" }
        );
    }
    if planet.core_mass() <= 0.0 {
        s.push_str("MOLTEN CORE  all pumped out\n");
    } else if planet.core_mass() < planet.initial_core_mass() || here.iter().any(|c| c.at_core) {
        let _ = writeln!(
            s,
            "MOLTEN CORE  radius {:.0} m, {:.1}% left",
            planet.core_radius_now(),
            planet.core_mass() / planet.initial_core_mass() * 100.0
        );
    }
    let team = team.single().cloned().unwrap_or_default();
    let mut inv = String::new();
    if team.tailings > 0.5 {
        let _ = writeln!(inv, "  Drill tailings  {}", format_mass(team.tailings));
    }
    for res in Resource::ALL {
        let kg = team.mined[res.index()];
        if kg > 0.5 {
            let _ = writeln!(inv, "  {:<14} {}", res.name(), format_mass(kg));
        }
    }
    if !inv.is_empty() {
        s.push_str("\nTEAM INVENTORY\n");
        s.push_str(&inv);
    }
    s.push_str(
        "\nClick to capture mouse, Esc to release.  WASD move, Shift sprint, Space jump, F fly\n\
         Tools: 1 dig (LMB dig, RMB dump, wheel size)  2 scanner  6 conveyor  X remove\n\
         Build: 3 drill  4 smelter  0 assembler  5 silo  P solar  B battery  7 swarm hub\n\
         \x20      8 mass driver  9 launch loop  L launch pad  G power receiver\n\
         At a machine: R recipe / automatic pad  E fly  C send cargo",
    );
    text.0 = s;
}
