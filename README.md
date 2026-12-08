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
Ores show up as coloured flecks: iron red, ilmenite blue, water ice pale cyan
near the poles. The HUD tracks the moon's mass, and its gravity falls as you
remove it.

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
| Left mouse | Dig |
| Right mouse | Dump regolith you have dug |
| Mouse wheel or `[` `]` | Tool size |

Environment variables: `MEGA_SEED` picks the world, `MEGA_VIEW=rim` or
`MEGA_VIEW=orbit` starts beside a pre-dug pit or in orbit, and
`MEGA_SCREENSHOT=path.png` saves a screenshot after loading and quits.

## Layout

- `crates/planet`: the terrain and geology kernel. Plain Rust (only `glam`),
  unit-tested: cube-sphere grid, layered geology and ores, digging and dumping
  with bench-cut pit walls, exact mass bookkeeping, gravity, and level-of-detail
  tile meshes as plain buffers.
- `crates/game`: the Bevy app. Thin systems around the kernel: tile streaming,
  first-person movement on a sphere, the dig tool and the HUD.

```sh
cargo test -p planet
```
