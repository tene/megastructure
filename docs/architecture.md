# Architecture summary

The full write-up is the
[technical architecture doc](https://claude.ai/artifact/Bfh8Kn4YCVfaVfxrmn8k9a).
Key decisions:

- **Rust and Bevy**, with Bevy pinned to an exact version and upgraded on
  purpose. The simulation runs in Bevy's ECS. Only the heavy maths lives in
  Bevy-free crates (`planet`, `flow`, `swarm` now; later `orbit`, `content`),
  so it can be tested on its own and engine upgrades rarely touch it.
- **No voxels.** Planets are cube-sphere heightfields with layered geology.
  Mining happens from the surface down in terraced pits. Each edited sample
  stores `cut` (metres removed below the original surface) and `fill` (rubble
  dumped on top); untouched ground is regenerated from the world seed. Ore
  bodies are 3D noise fields sampled along each dug column.
- **Swarm pits.** Pits too big to store per sample are excavations: a
  floor and terraced walls described by a few numbers. The surface is the
  lower of the sample edits and every excavation. Their mass is integrated
  on a sparser grid. Swarm colonies are counted, not simulated per robot.
- **Molten phase (later).** Once the core is exposed, the heightfield is
  retired and the planet becomes a sphere driven by a mass and heat model.
- **Mass and gravity.** Mass removed is integrated exactly per layer. Small
  worlds have almost no real gravity, so each planet gets a game gravitational
  constant that gives its chosen surface gravity, and gravity then falls as
  mass is removed.
- **Co-op.** A listen server: the host runs the world, players send
  requests. bevy_replicon replicates machines, conveyors, avatars and the
  team inventory; terrain is synced as deterministic edit operations on top
  of the shared seed, replayed in full to late joiners. LAN discovery is a
  UDP broadcast query answered by the host.

Prototype plan: 1) dig a moon, 2) build machines on it with co-op (now),
3) strip a planet with a swarm and switch it to the molten phase.
