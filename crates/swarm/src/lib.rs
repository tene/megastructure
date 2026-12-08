//! Self-replicating mining swarms, as an aggregate model.
//!
//! A colony is a crowd of small robots working one open pit. Each robot digs
//! at a fixed rate; the colony refines a little iron out of everything it digs
//! (as real proposals for lunar self-replicating factories do from regolith)
//! and turns that iron into more robots, so the swarm grows exponentially
//! until it runs out of room. Room is pit area: the colony widens its pit
//! to fit the robots it has, up to a limit, and then lowers it layer by
//! layer toward the core, and the deepening walls make room for more.
//!
//! Robots are counted, not simulated one by one, so a colony costs the same
//! with ten robots or ten billion. The game draws a few hundred of them for
//! show. Ore the robots dig up is handed to the player's factory; the swarm
//! lives off the trace iron in ordinary rock. Once a pit reaches the molten
//! core, the robots pump the melt out instead.

use planet::{Resource, Yield};

/// Tuning for every colony. Values are chosen for pace, not realism.
#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// What one robot digs, kg/s.
    pub dig_rate: f64,
    /// Iron in one robot, kg.
    pub robot_iron: f64,
    /// Robots per square metre of pit (floor and walls) at most.
    pub density: f64,
    /// Widest pit floor radius a colony grows to, m.
    pub max_radius: f32,
    /// Smallest pit floor radius, m.
    pub min_radius: f32,
    /// Iron the swarm refines out of each kg it digs (ordinary rock holds a
    /// few percent).
    pub trace_iron: f64,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            dig_rate: 50.0,
            robot_iron: 25.0,
            density: 20.0,
            max_radius: 120.0,
            min_radius: 6.0,
            trace_iron: 0.02,
        }
    }
}

/// Resources handed on to the player's factory.
pub fn is_ore(r: Resource) -> bool {
    matches!(
        r,
        Resource::IronOre | Resource::Ilmenite | Resource::WaterIce | Resource::CoreMetal
    )
}

#[derive(Clone, Debug)]
pub struct Colony {
    pub params: Params,
    /// Robots, including idle ones.
    pub robots: u64,
    /// Refined iron toward the next robot, kg.
    pub iron: f64,
    /// Pit floor radius, m.
    pub radius: f32,
    /// Digging done but not yet taken out of the terrain, kg. The game
    /// lowers the pit floor in steps and pays this off with what each step
    /// actually removed, so it can go negative for a moment.
    pub owed: f64,
    /// Everything dug so far, kg.
    pub dug: f64,
    /// Pit depth, m. Deeper pits have more wall for robots to work.
    pub depth: f32,
    /// Set once the floor reaches the molten core: from then on the robots
    /// pump the melt instead of digging rock.
    pub at_core: bool,
    /// Set once there's nothing left to dig or pump: the colony rests.
    pub done: bool,
}

impl Colony {
    pub fn new(params: Params, robots: u64) -> Self {
        Self {
            params,
            robots,
            iron: 0.0,
            radius: params.min_radius,
            owed: 0.0,
            dug: 0.0,
            depth: 0.0,
            at_core: false,
            done: false,
        }
    }

    /// Working area of the pit, m^2: the floor plus the terraced walls,
    /// which reach out about as far as the pit is deep.
    pub fn area(&self) -> f64 {
        let r = self.radius as f64;
        let outer = r + self.depth as f64;
        std::f64::consts::PI * outer * outer
    }

    /// Robots that fit in the pit.
    pub fn capacity(&self) -> u64 {
        (self.area() * self.params.density).max(1.0) as u64
    }

    /// Robots actually digging.
    pub fn working(&self) -> u64 {
        if self.done {
            0
        } else {
            self.robots.min(self.capacity())
        }
    }

    /// Digging rate, kg/s.
    pub fn dig_rate(&self) -> f64 {
        self.working() as f64 * self.params.dig_rate
    }

    /// The pit floor radius the colony wants for the robots it has: big
    /// enough for all of them, never smaller than now.
    pub fn wanted_radius(&self) -> f32 {
        let area = self.robots as f64 / self.params.density;
        let r = (area / std::f64::consts::PI).sqrt() as f32 - self.depth;
        r.clamp(self.radius, self.params.max_radius)
    }

    /// Runs the colony for `dt` seconds: digs, refines trace iron from
    /// what it digs, and builds robots from the iron.
    pub fn step(&mut self, dt: f64) {
        let kg = self.dig_rate() * dt;
        self.owed += kg;
        self.iron += kg * self.params.trace_iron;
        let built = (self.iron / self.params.robot_iron).floor();
        if built >= 1.0 {
            self.iron -= built * self.params.robot_iron;
            self.robots = self.robots.saturating_add(built as u64);
        }
    }

    /// Takes what a pit step actually removed: pays off the digging owed
    /// and returns the ore for the factory.
    pub fn credit(&mut self, removed: &Yield) -> Yield {
        let total = removed.total();
        self.owed -= total;
        self.dug += total;
        let mut ore = Yield::default();
        for r in Resource::ALL {
            if is_ore(r) {
                ore.add(r, removed.get(r));
            }
        }
        ore
    }

    /// Seconds for the swarm to double while it has room.
    pub fn doubling_time(&self) -> f64 {
        self.params.robot_iron * std::f64::consts::LN_2
            / (self.params.dig_rate * self.params.trace_iron)
    }
}

/// Ways to grow a colony with the player's materials, bought level by
/// level at the hub.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Upgrade {
    /// Titanium cutting heads: each level digs 60% faster.
    Cutters,
    /// More fabricators turning iron ingots into robots: each level packs
    /// 50% more robots into the same pit.
    Fabricators,
}

impl Upgrade {
    pub const ALL: [Upgrade; 2] = [Upgrade::Cutters, Upgrade::Fabricators];
    pub const MAX_LEVEL: u8 = 8;

    pub fn name(self) -> &'static str {
        match self {
            Upgrade::Cutters => "Titanium cutters",
            Upgrade::Fabricators => "Robot fabricators",
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }

    /// What the next level costs, kg of its material, or None at the top.
    pub fn cost(self, level: u8) -> Option<f64> {
        if level >= Self::MAX_LEVEL {
            return None;
        }
        let base = match self {
            Upgrade::Cutters => 500.0,
            Upgrade::Fabricators => 2_000.0,
        };
        Some(base * 2.5f64.powi(level as i32))
    }

    /// Multiplier one level gives.
    fn factor(self) -> f64 {
        match self {
            Upgrade::Cutters => 1.6,
            Upgrade::Fabricators => 1.5,
        }
    }
}

/// A colony's upgrade levels, and what's been paid toward the next ones.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Upgrades {
    pub level: [u8; 2],
    pub paid: [f64; 2],
}

impl Upgrades {
    /// Puts up to `kg` toward `u`, buying levels as they're paid for.
    /// Returns how much was used.
    pub fn pay(&mut self, u: Upgrade, kg: f64) -> f64 {
        let i = u.index();
        let mut used = 0.0;
        while let Some(cost) = u.cost(self.level[i]) {
            let put = (cost - self.paid[i]).min(kg - used).max(0.0);
            self.paid[i] += put;
            used += put;
            if self.paid[i] + 1e-9 < cost {
                break;
            }
            self.level[i] += 1;
            self.paid[i] = 0.0;
        }
        used
    }

    /// `base` with these upgrades applied.
    pub fn apply(&self, base: Params) -> Params {
        let f = |u: Upgrade| u.factor().powi(self.level[u.index()] as i32);
        Params {
            dig_rate: base.dig_rate * f(Upgrade::Cutters),
            density: base.density * f(Upgrade::Fabricators),
            ..base
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_are_paid_bit_by_bit_and_compound() {
        let mut u = Upgrades::default();
        assert_eq!(u.pay(Upgrade::Cutters, 300.0), 300.0);
        assert_eq!(u.level[0], 0);
        // 200 finishes level 1, 1250 buys level 2, the rest goes on.
        assert_eq!(u.pay(Upgrade::Cutters, 2_000.0), 2_000.0);
        assert_eq!(u.level[0], 2);
        assert!((u.paid[0] - 550.0).abs() < 1e-9);
        let p = u.apply(Params::default());
        assert!((p.dig_rate - 50.0 * 1.6 * 1.6).abs() < 1e-9);
        assert_eq!(p.density, Params::default().density);
        // Maxed out: nothing more is taken.
        let mut u = Upgrades::default();
        u.pay(Upgrade::Fabricators, 1e12);
        assert_eq!(u.level[1], Upgrade::MAX_LEVEL);
        assert_eq!(u.pay(Upgrade::Fabricators, 10.0), 0.0);
    }

    #[test]
    fn swarm_grows_exponentially_while_it_has_room() {
        let mut c = Colony::new(
            Params {
                max_radius: 1.0e6,
                ..Params::default()
            },
            10,
        );
        let mut t = 0.0;
        while c.robots < 10_000 {
            c.radius = c.wanted_radius();
            c.step(1.0);
            t += 1.0;
            assert!(t < 3600.0, "too slow: {} robots", c.robots);
        }
        // 10 -> 10 000 is about ten doublings.
        let expected = 10.0 * c.doubling_time();
        assert!(
            t > expected * 0.7 && t < expected * 1.6,
            "{t} s vs {expected} s"
        );
    }

    #[test]
    fn a_full_pit_stops_growth_of_the_dig_rate() {
        let mut c = Colony::new(Params::default(), 1);
        c.robots = 10_000_000;
        c.radius = c.wanted_radius();
        assert_eq!(c.radius, c.params.max_radius);
        assert!(c.working() < c.robots);
        assert_eq!(c.working(), c.capacity());
        c.at_core = true;
        assert!(c.dig_rate() > 0.0);
        c.done = true;
        assert_eq!(c.dig_rate(), 0.0);
    }

    #[test]
    fn ore_goes_to_the_factory_not_the_swarm() {
        let mut c = Colony::new(Params::default(), 5);
        let mut y = Yield::default();
        y.add(Resource::IronOre, 1000.0);
        y.add(Resource::Rock, 1000.0);
        c.owed = 2500.0;
        let ore = c.credit(&y);
        assert_eq!(ore.get(Resource::IronOre), 1000.0);
        assert_eq!(ore.get(Resource::Rock), 0.0);
        assert_eq!(c.dug, 2000.0);
        assert_eq!(c.owed, 500.0);
    }
}
