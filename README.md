# Megastructure

A chill, first-person factory and exploration game where you start with a hand
tool on a small moon and end up taking planets apart to build a Dyson swarm.
No combat: the challenge comes from geology, gravity, heat and logistics.

Design notes live outside the repo for now:
[research and design take](https://claude.ai/artifact/YKb2f7NsAfXpchx9gm8bBY) and
[technical architecture](https://claude.ai/artifact/Bfh8Kn4YCVfaVfxrmn8k9a).
A summary is in [docs/architecture.md](docs/architecture.md).

## Prototype 1: dig a moon

![A terraced pit dug down to the mantle](docs/images/pit.png)

A 1 km starter moon you can walk around and dig into, layer by layer, from
regolith through light anorthosite and dark basalt down to the green mantle.
Ore comes in discrete deposits placed from the world seed: a dozen large,
low-grade iron bodies with richer cores, dozens of small high-grade iron
pockets, big ilmenite (titanium) bodies deep in the basalt, and ice lenses in
the cold polar ground. Shallow iron stains the ground above it rust-orange
(like a real gossan) and shallow ice leaves frost. The handheld scanner
has an anomaly sensor that points toward the strongest deposit within 400 m
(with its rough distance and depth), and reports the richest ore in a cone up
to 60 m into the ground under the cursor. Prospecting is: follow the needle,
look for stained ground, then scan and dig. The HUD tracks
the moon's mass, and its gravity falls as you remove it.

![Rust-stained ground over a shallow iron pocket, with the scanner out](docs/images/prospect.png)

```sh
cargo run --release      # or `cargo run` (dependencies are optimised in dev too)
```

On Linux you need Bevy's usual system packages (for example `libudev-dev`,
`libwayland-dev`, `libxkbcommon-dev`, and `libasound2-dev` if audio is enabled).

| Input | Action |
| --- | --- |
| Click | Capture the mouse (Esc releases it) |
| WASD, Shift | Move, sprint |
| Space | Jump (in fly mode: up; Ctrl: down) |
| F | Toggle fly mode (longer tool reach) |
| 1 | Dig tool: left mouse digs, right mouse dumps regolith you have dug |
| 2 | Scanner: a needle toward the nearest strong anomaly, plus the richest ore under the cursor |
| Mouse wheel or `[` `]` | Dig tool size |
| 3, 4, 5 | Build a drill, smelter or storage silo where you point |
| 6 | Conveyor: click the source machine, then the destination |
| X | Remove the machine you point at (and its conveyors) |

Environment variables: `MEGA_SEED` picks the world, `MEGA_VIEW=rim` or
`MEGA_VIEW=orbit` starts beside a pre-dug pit or in orbit, `MEGA_VIEW=prospect`
starts with the scanner over a shallow iron pocket, `MEGA_TOOL=scan` starts
with the scanner out, and
`MEGA_SCREENSHOT=path.png` saves a screenshot after loading and quits.

## Machines

![A drill on an iron deposit feeding a smelter and a silo](docs/images/factory.png)

A **drill** really digs: it sinks a narrow cased shaft, up to 40 m deep, and
everything it removes comes out of the moon's mass. Ore goes into its hopper
and waste rock counts as tailings, so a drill is only as good as the deposit
under it. A **smelter** turns iron ore into ingots, ilmenite into titanium and
ice into water. A **silo** stores anything. **Conveyors** carry up to
600 kg/s, and the HUD shows rates when you point at a machine. When the
hopper or the smelter backs up, the drill pauses.

`MEGA_VIEW=factory` starts next to a running drill, smelter and silo.

## Layout

- `crates/planet`: the terrain and geology kernel. Plain Rust (only `glam`),
  unit-tested: cube-sphere grid, layered geology and ores, digging and dumping
  with bench-cut pit walls, exact mass bookkeeping, gravity, and level-of-detail
  tile meshes as plain buffers.
- `crates/flow`: the rate-based factory network. Plain Rust, no
  dependencies: machines with small buffers, recipes, and conveyors moving
  material as continuous amounts, so cost scales with machine count rather
  than with material moved.
- `crates/game`: the Bevy app. Thin systems around the kernel: tile streaming,
  first-person movement on a sphere, the dig tool and the HUD.

```sh
cargo test -p planet -p flow
cargo run -p planet --example deposits [seed]   # list a moon's ore deposits
```
