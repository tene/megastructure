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
| 7 | Build a swarm hub |
| 6 | Conveyor: click the source machine, then the destination |
| X | Remove the machine you point at (and its conveyors). Its parts go back into a silo on that moon; a silo or pad must be emptied first |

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

## Crafting

![Drill, smelter, assembler and silo in a line](docs/images/assembler.png)

An **assembler** (key 0) makes parts from ingots, one recipe at a time.
Point at it and press **R** to change recipe:

| Recipe | In | Out | Rate |
| --- | --- | --- | --- |
| Iron frames | 1 kg iron ingots | 1 kg frames | 100 kg/s |
| Actuators | 2 kg iron ingots + 1 kg titanium | 3 kg actuators | 60 kg/s |

**R** also works on smelters, which otherwise smelt whatever they're fed.
A machine with several inputs keeps room for each, so a flood of one
can't starve the others.

## Power

![A solar array beside the demo line](docs/images/solar.png)

Each moon has its own grid, shared by the team. Your lander's
radioisotope generator gives the starter moon 2 MW, enough for a first
drill, smelter and assembler, and each launch pad's ship lends its moon
1 MW. If a moon's machines want more than its grid has, every machine there
slows down by the same factor, and so do the belts leaving them. The panel
at the bottom right shows the grid of the moon you're on.

| Machine | Draws |
| --- | --- |
| Drill | 0.2 MW |
| Assembler | 0.5 MW (while it has input) |
| Smelter | 1 MW (while it has input) |
| Swarm hub | 1.5 MW |
| Mass driver | 10 MW (while there's core metal) |
| Launch loop | 100 MW (while there's core metal) |

**Solar arrays** (key P, 1 t of solar panels) give up to 2 MW with the sun
overhead, less as it gets lower, and nothing at night. Their panels turn to
follow the sun. To make panels:

1. Drills now keep the **regolith** they dig, as well as ore.
2. A smelter turns regolith into **silicon** (molten regolith
   electrolysis: 1 kg of regolith gives 0.2 kg of silicon).
3. An assembler makes **solar panels** from 1 kg of silicon and 1 kg of
   frames (2 kg of panels).

### Day and night

![Late afternoon: long shadows, batteries charging](docs/images/day.png)

The sky runs on real orbits (Kepler ellipses, scaled to toy planets):

- **The star**, 330 km across, with **a gas giant** 24 km across going
  round it 5,000 km out, once every 8 hours. That's the year.
- **Our moon** goes round the giant every 3 hours, 80 km out, on an orbit
  tilted a few degrees.
- **The moon spins** on its own, once every 24 minutes against the stars,
  on an axis tilted about 20 degrees. Spin and orbit are independent: the
  day (sunrise to sunrise, about 25 minutes) follows from them, since the
  moon also moves round the star as it turns.

So the sun rises and sets and the whole sky (with the giant and the Dyson
swarm) turns overhead; the seasons change over the year, with long polar
days in summer; and the giant shows phases as the moon goes round it.
Once a month, at roughly the same point in its orbit, the moon passes
behind the giant and **the sun is eclipsed** for a few minutes: the light
fades and solar arrays stop, so batteries matter even at noon. The HUD
shows the local time, the season, how high the sun is, and any eclipse.
The host keeps the clock and shares it with everyone in co-op.

![The giant sliding in front of the sun at sunset](docs/images/eclipse.png)

**Battery banks** (key B, 500 kg of frames and 1 t of iron ingots) are
iron-air batteries, like the real ones built for grid storage: each holds
2 GJ and charges or discharges at up to 4 MW. They charge from spare power
by day and carry the grid at night; the power panel shows how full they are
and how long they'll last.

![Just before dawn](docs/images/night.png)

`MEGA_CLOCK=seconds` starts at another time (a new game starts at 0, a
midsummer morning at the spawn point; `MEGA_CLOCK=6845 MEGA_VIEW=dyson`
shows the first total eclipse).

## Robot swarms

![A swarm hub's robots working a new terraced pit](docs/images/swarm.png)

A **swarm hub** (key 7) seeds a colony of small mining robots that dig
their own open pit. They refine a little iron out of everything they dig
and build more robots from it, so the swarm doubles every few tens of
seconds until the pit is full. Then it widens the pit (up to 240 m across)
and lowers it terrace by terrace toward the core. The deeper walls give
more robots room to work. Ore they turn up goes into the hub's hopper for
your conveyors, and everything they remove comes off the moon's mass. Machines inside a pit ride the floor down.

![The same pit later, 235 m down into the basalt](docs/images/swarm-deep.png)

Robots are counted rather than simulated one by one (the `swarm` crate), so
a colony costs the same with ten robots or a hundred million. A few
hundred are drawn for show. A pit is stored as a shape (a floor and
terraced walls), not sample by sample, so it can be any size.

`MEGA_VIEW=swarm` starts above a new hub. `MEGA_TIME_SCALE=10` runs the
world ten times faster.

### Growing a swarm

Belt **iron ingots** and **titanium** into a hub to upgrade its colony. A
smelter fed from the hub's own ore hopper closes the loop.

- **Robot fabricators** (iron ingots): each level packs 50% more robots
  into the same pit.
- **Titanium cutters** (titanium): each level digs 60% faster.

Each has 8 levels, and each level costs 2.5 times the last, starting at
2 t of ingots or 500 kg of titanium. Upgrades compound, so a well-fed
swarm reaches the core many times sooner. Point at a hub to see its
levels and what the next one needs.

Bigger machines cost parts from the storage silos: a swarm hub costs 1 t
of frames, a mass driver 5 t of frames and 1.5 t of actuators, and a launch
loop 50 t of frames and 15 t of actuators. The build line shows the cost.
Parts come from silos on the moon you're building on; goals take from
silos on either moon.

## The molten core

![A swarm pit that has reached the core, pumping melt](docs/images/core.png)

When a pit reaches the core (300 m down on the starter moon), the swarm
switches from digging to pumping. Molten iron and nickel flows straight
into the team inventory as **core metal**, and the glowing melt at the
bottom of the pit shrinks as it drains. The pit floor follows it down, so
a core can be emptied completely; every pit that reaches it drains the
same core. The HUD shows the core's radius and how much is left, and a
pit that is pumping lights up orange.

`MEGA_VIEW=core` starts above a hub whose pit already reaches the core.

## Maria and titanium

Like the Moon, the starter moon has dark **maria**: plains where
titanium-rich basalt flooded up to just under the regolith. Shallow
ilmenite (titanium ore) bodies lie there, within reach of drills and the
scanner. Elsewhere, basalt and its big ilmenite bodies start 150 m or more
down, where only a swarm pit reaches; belt a hub's hopper to a smelter to
use what it finds.

## Two moons

![Just landed on the dark moon, beside the ship (now a launch pad)](docs/images/dark-moon.png)

The giant has a second moon: **the dark moon**, 1.4 km across, 140 km out
(so it goes round more slowly, every 7 hours). It's nearly all mare:
dark basalt plains full of shallow ilmenite (titanium), with water ice
at every latitude and little iron. You'll see it in the sky as a small
grey disc, and from there the starter moon and the giant.

To get there, build a **launch pad** (key L, 3 t of frames and 1 t of
iron ingots, unlocked with the swarm hub) and belt water into its tank
(a smelter melts water ice). Look at the pad and press **E** to fly. The
water burned follows the rocket equation, for climbing out of one moon's
gravity, a Hohmann transfer between the two orbits round the giant, and
landing. The transfer is cheapest when the other moon is the right
angle ahead (the pad shows when the next **launch window** opens) and
costs more the further off it you leave. The flight itself is skipped.
If there's no pad where you land, your ship becomes one: fill it with
water from the local ice to fly back.

In co-op each player can be on either moon: the host runs both, and you
see only what's on the moon you're on. Each moon has its own power grid
and its own silos for building.

### Cargo

A pad holds up to 10 t of anything belted into it: water to burn, and
everything else as cargo. **E** flies you there with the load; **C** sends
the load on its own in a lighter, uncrewed ship (4 t dry against 10 t with
you aboard), which burns less than half the water. The pad shows what each
would burn: the rocket equation counts the whole load, so heavy cargo needs
more water, and the water left over arrives as cargo too. At the other end
the cargo comes out of the pad onto any belt leading away, ready for a silo
or a machine. So a titanium run is: drill ilmenite on the dark moon, smelt
it, belt the titanium and some melted ice into the pad, press C, and belt
it from the starter moon's pad into the assembler. A pad won't take a new
shipment until its last one has been belted away.

Press **R** at a pad to make it **automatic**: it then sends its load on
its own once it's full and a launch window is open (about an hour and a
half in every five), so belts in and belts out make a standing cargo route.
The pad says what it's waiting for: filling up, the window, or more water.
Every pad keeps 1.5 t of its room for water, enough to fly a full load in
any window, so cargo can't crowd out the propellant. `MEGA_TEST=auto`
puts a full automatic pad in front of you.

## Goals: from a foundry to a Dyson swarm

![The sun, ringed by collectors launched from the moon's core](docs/images/dyson.png)

The panel at the bottom right shows the team's current goal. Each one is
paid for out of the storage silos as material arrives, or by launching
core metal, and unlocks something bigger:

1. **Foundry**: 2 t of iron ingots in silos. Unlocks the swarm hub (7).
2. **Launch rail**: 10 t of frames and 3 t of actuators (actuators need
   titanium: look for ilmenite under the dark maria, see below). Unlocks the
   mass driver (8), which throws up to 100 t/s of core metal from the team
   inventory into orbit around the sun.
3. **First collectors**: launch 10 kt. Unlocks the launch loop (9), a
   Lofstrom loop that throws a thousand times more.
4. **Swarm ring**: launch 10 Mt.
5. **Hollow moon**: launch the whole core.
6. **Unmade moon**: take the rest of the moon apart (see below).

Launched metal becomes Dyson swarm collectors circling the sun, which you
can see in the sky: the swarm fills in as you launch more (on a log scale,
so the first launches show too).

![A mass driver launching what the swarm pumps](docs/images/launch.png)

For testing, `MEGA_MILESTONE=n` starts with n goals reached and
`MEGA_LAUNCHED=kg` starts with that much launched. `MEGA_VIEW=dyson` looks
at the sun.

### Power from the swarm

![A power receiver taking 100 MW from the first 10 kt of collectors](docs/images/receiver.png)

The collectors beam power home, as microwaves, like the space solar power
designs. Catch it with a **power receiver** (key G, 4 t of frames and 2 t
of silicon, unlocked with the launch loop): a rectenna, a wide mesh of
antennas that turns the beam back into electricity, on either moon.

The swarm beams 10 W for every kg of collectors in orbit. That's a small
share of what they catch so close to the star, because most of it goes to
the swarm's own work. So the first 10 kt of collectors send 100 MW, enough
for a launch loop, and every launch adds more. One receiver takes up
to 250 MW. When the swarm sends less than the receivers could take, it
splits the beam evenly among them. The swarm stays close to the star, so a
receiver only gets the beam while the star is up (fading out a few degrees
below the horizon) and loses it when the giant passes in front. Batteries
carry the night. `MEGA_TEST=beam` puts a receiver in front of you.

### Taking the moon apart

Once a moon's core is pumped out, any swarm hub on it turns to the rest:
the robots strip the mantle and crust evenly and throw it all into orbit,
where it joins the swarm. Lifting rock out of the moon's gravity takes
energy, and the swarm supplies it from the part of its beam the receivers
aren't using, at half efficiency. That makes it speed up as it goes. Every
tonne launched adds to the swarm's power, and a smaller moon has a lower
escape velocity, so each kilogram costs less: about 6 kJ/kg at first, and
a quarter of that at half size. The robots strip the moon this way until
only a 100 m nugget is left. Like the real proposals for taking Mercury
apart, the late stages go fastest.

The whole moon shrinks: hills, pits and all scale down together. Gravity
drops, the horizon closes in, and your machines and you ride the ground
down. From the other moon you can watch it get smaller in the sky. The
goal panel shows how much is gone and how fast. For testing,
`MEGA_VIEW=core MEGA_TEST=unmake MEGA_LAUNCHED=9e11 MEGA_MILESTONE=5`
drains the core and starts it straight away.

## Saving

The game that runs the world (hosting or solo) saves it to
`saves/world.json` when you press F5, every three minutes, and when you
quit, and picks it up again the next time you start. Joining players play
the host's world, so they don't save.

```sh
cargo run --release -- --new              # start a fresh world (the old save is kept as saves/world-<time>.json)
cargo run --release -- --world mars       # keep a second world in saves/mars.json
cargo run --release -- solo --world mars --new
```

A save holds the world seed and the list of terrain edits, which rebuild
the moon exactly, plus the machines and what's in them, the conveyors, the
swarms, the team's inventory and goals, the batteries, the time of day and
where you were standing. A swarm deepens its pit thousands of times, so
the edit log folds each pit's steps into one; loading a world (or joining
one) replays a few edits rather than thousands.

## Co-op

![A second player's view: the host hovering over the shared factory](docs/images/coop.png)

Running the game hosts a world that others on the same network can join.

```sh
cargo run --release                     # host (the default)
cargo run --release -- join             # find a game on this network and join it
cargo run --release -- join 192.168.1.20  # join a host directly (port 5000 by default)
cargo run --release -- solo             # no networking
```

A compass along the top of the screen shows your heading and where the
other players and swarm hubs are, with their distance. Markers behind you
stay pinned to its edge.

The host's game owns the world: it runs the terrain, the machines and the
factory, and everyone else's game mirrors it. Players move themselves and
send requests (dig here, build a drill there) that the host carries out.
Machines, conveyors, other players and the team inventory are replicated
with [bevy_replicon](https://github.com/simgine/bevy_replicon) over renet's
UDP transport. Terrain edits are deterministic, so the host sends the edits
rather than the terrain; a player who joins later gets the world seed and
every edit so far.

Finding a game: `join` broadcasts a small "anyone hosting?" packet on UDP
port 5001 and the host answers with its game port (5000). That's the same
idea as mDNS, without a dependency or a clash with the operating system's own
mDNS responder. Networks that isolate wifi clients from each other block it,
as they would mDNS; `join ADDRESS` still works there. The host shows its
address on the HUD, and your firewall may ask to allow the game the first
time you host.

If joining fails with "Couldn't reach" (or renet's "client has no more
servers to connect"), the host never answered.

- **macOS 15 and later:** apps need Local Network permission to talk to
  other computers on your network, and a program started from a terminal
  counts as the terminal app. On both computers, allow Terminal (or iTerm,
  VS Code, ...) in System Settings, Privacy & Security, Local Network, then
  quit and reopen it. Run the game from a plain terminal tab, not inside
  tmux or screen, whose background server doesn't get the terminal's
  permission. The tell is "No route to host (os error 65)". Apple's own
  tools such as `nc` are exempt, so they work even when the game can't.
- **Firewall, on both computers:** the game uses only UDP 5000-5001, and
  to the macOS firewall even the joining game's wait for the host's answer
  counts as incoming. macOS: System Settings, Network, Firewall, Options,
  allow incoming connections for `target/release/megastructure`. Linux
  with ufw: `sudo ufw allow 5000:5001/udp`. Windows: allow the app on
  private networks.
- Clocks more than five minutes apart also make the host ignore joins.

`MEGA_TEST=actions` makes a player dig a hole and build a silo in front of
them a moment after loading, which exercises the request path.

## Layout

- `crates/planet`: the terrain and geology kernel. Plain Rust (only `glam`),
  unit-tested: cube-sphere grid, layered geology and ores, digging and dumping
  with bench-cut pit walls, exact mass bookkeeping, gravity, and level-of-detail
  tile meshes as plain buffers.
- `crates/flow`: the rate-based factory network. Plain Rust, no
  dependencies: machines with small buffers, recipes, and conveyors moving
  material as continuous amounts, so cost scales with machine count rather
  than with material moved.
- `crates/swarm`: self-replicating mining colonies as an aggregate model.
  Plain Rust on top of `planet`.
- `crates/orbit`: Kepler orbits, spinning bodies, eclipses and the length
  of a day. Plain Rust on glam.
- `crates/game`: the Bevy app. Thin systems around the kernel: tile streaming,
  first-person movement on a sphere, the dig tool, machines, co-op (`net.rs`,
  with LAN discovery in `net/discovery.rs`) and the HUD.

```sh
cargo test -p planet -p flow -p swarm
cargo run -p planet --example deposits [seed]   # list a moon's ore deposits
```
