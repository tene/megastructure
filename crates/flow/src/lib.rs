//! Rate-based factory network.
//!
//! Materials move as continuous amounts (kilograms), never as individual
//! items. Every machine has small input and output buffers; each tick,
//! machines convert input to output at up to their recipe rate, and conveyors
//! move material from one machine's output to the next one's input at up to
//! their capacity. Backpressure, start-up and shortages fall out of the
//! buffers filling and emptying, and steady-state rates emerge on their own.
//! Cost per tick is proportional to the number of machines and conveyors, not
//! to the amount of material, so it scales to very large factories.
//!
//! No Bevy types: the game wraps this in thin systems. Extraction from the
//! ground (drills) is done by the game, which pushes what it digs into a
//! source machine with [`Factory::inject`].

use std::collections::BTreeMap;

/// A kind of material.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Item {
    IronOre,
    Ilmenite,
    WaterIce,
    IronIngot,
    Titanium,
    Water,
}

impl Item {
    pub const ALL: [Item; 6] = [
        Item::IronOre,
        Item::Ilmenite,
        Item::WaterIce,
        Item::IronIngot,
        Item::Titanium,
        Item::Water,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Item::IronOre => "Iron ore",
            Item::Ilmenite => "Ilmenite",
            Item::WaterIce => "Water ice",
            Item::IronIngot => "Iron ingots",
            Item::Titanium => "Titanium",
            Item::Water => "Water",
        }
    }
}

/// Converts `input` into `output`: `yield_` kg of output per kg of input, at
/// up to `rate` kg of input per second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Recipe {
    pub input: Item,
    pub output: Item,
    pub yield_: f64,
    pub rate: f64,
}

/// Smelter recipes. Yields roughly follow the metal content of the ores
/// (magnetite is ~70% iron, ilmenite ~30% titanium).
pub const SMELTER_RECIPES: [Recipe; 3] = [
    Recipe {
        input: Item::IronOre,
        output: Item::IronIngot,
        yield_: 0.6,
        rate: 400.0,
    },
    Recipe {
        input: Item::Ilmenite,
        output: Item::Titanium,
        yield_: 0.3,
        rate: 300.0,
    },
    Recipe {
        input: Item::WaterIce,
        output: Item::Water,
        yield_: 1.0,
        rate: 600.0,
    },
];

/// Amounts of material by item, in kg.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stock(BTreeMap<Item, f64>);

impl Stock {
    pub fn get(&self, item: Item) -> f64 {
        self.0.get(&item).copied().unwrap_or(0.0)
    }

    pub fn total(&self) -> f64 {
        self.0.values().sum()
    }

    pub fn add(&mut self, item: Item, kg: f64) {
        let v = self.0.entry(item).or_insert(0.0);
        *v += kg;
        if *v <= 1e-9 {
            self.0.remove(&item);
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (Item, f64)> + '_ {
        self.0.iter().map(|(&i, &v)| (i, v))
    }

    /// Removes up to `kg` of `item` and returns how much was taken.
    pub fn take(&mut self, item: Item, kg: f64) -> f64 {
        let got = self.get(item).min(kg.max(0.0));
        self.add(item, -got);
        got
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EdgeId(pub u32);

#[derive(Clone, Debug, PartialEq)]
pub enum NodeKind {
    /// Holds whatever is injected into it (a drill). Output only.
    Source,
    /// Converts input to output with the first recipe it has input for.
    Converter { recipes: Vec<Recipe> },
    /// One shared inventory that conveyors can both fill and drain.
    Storage,
    /// Takes in only the listed items (kept in its input, for the game to
    /// use) and offers what is injected into its output (a swarm hub).
    Depot { accepts: Vec<Item> },
}

#[derive(Clone, Debug)]
pub struct Node {
    pub kind: NodeKind,
    pub input: Stock,
    pub output: Stock,
    /// Most each buffer may hold, in kg.
    pub input_capacity: f64,
    pub output_capacity: f64,
    /// Recent rate of output production, kg/s (smoothed).
    pub produced_rate: f64,
    /// The recipe last used, if a converter.
    pub active_recipe: Option<Recipe>,
}

impl Node {
    fn is_storage(&self) -> bool {
        matches!(self.kind, NodeKind::Storage)
    }

    /// What a conveyor can take from this node.
    fn outbox(&mut self) -> &mut Stock {
        if self.is_storage() {
            &mut self.input
        } else {
            &mut self.output
        }
    }

    fn input_space(&self) -> f64 {
        (self.input_capacity - self.input.total()).max(0.0)
    }

    /// Whether this node would accept `item` as input.
    pub fn accepts(&self, item: Item) -> bool {
        match &self.kind {
            NodeKind::Source => false,
            NodeKind::Storage => true,
            NodeKind::Converter { recipes } => recipes.iter().any(|r| r.input == item),
            NodeKind::Depot { accepts } => accepts.contains(&item),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Edge {
    pub from: NodeId,
    pub to: NodeId,
    /// Most it can carry, kg/s.
    pub capacity: f64,
    /// Recent flow, kg/s (smoothed), and the item that moved most recently.
    pub rate: f64,
    pub last_item: Option<Item>,
}

/// Smoothing time constant for displayed rates, seconds.
const RATE_SMOOTHING: f64 = 2.0;

#[derive(Default)]
pub struct Factory {
    nodes: Vec<Option<Node>>,
    edges: Vec<Option<Edge>>,
    /// Rotates which conveyor goes first each tick, so splits are fair.
    tick_count: u64,
}

impl Factory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_node(
        &mut self,
        kind: NodeKind,
        input_capacity: f64,
        output_capacity: f64,
    ) -> NodeId {
        self.nodes.push(Some(Node {
            kind,
            input: Stock::default(),
            output: Stock::default(),
            input_capacity,
            output_capacity,
            produced_rate: 0.0,
            active_recipe: None,
        }));
        NodeId(self.nodes.len() as u32 - 1)
    }

    pub fn source(&mut self, capacity: f64) -> NodeId {
        self.add_node(NodeKind::Source, 0.0, capacity)
    }

    pub fn smelter(&mut self) -> NodeId {
        self.add_node(
            NodeKind::Converter {
                recipes: SMELTER_RECIPES.to_vec(),
            },
            2000.0,
            2000.0,
        )
    }

    pub fn depot(&mut self, accepts: &[Item], input: f64, output: f64) -> NodeId {
        self.add_node(
            NodeKind::Depot {
                accepts: accepts.to_vec(),
            },
            input,
            output,
        )
    }

    pub fn storage(&mut self, capacity: f64) -> NodeId {
        self.add_node(NodeKind::Storage, capacity, 0.0)
    }

    /// Removes a node and every conveyor touching it. Returns what it held.
    pub fn remove_node(&mut self, id: NodeId) -> Option<Node> {
        let node = self.nodes.get_mut(id.0 as usize)?.take()?;
        for e in self.edges.iter_mut() {
            if e.as_ref().is_some_and(|e| e.from == id || e.to == id) {
                *e = None;
            }
        }
        Some(node)
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.0 as usize)?.as_ref()
    }

    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id.0 as usize)?.as_mut()
    }

    /// Connects `from`'s output to `to`'s input. Refuses self-loops, missing
    /// nodes and sources as destinations.
    pub fn connect(&mut self, from: NodeId, to: NodeId, capacity: f64) -> Option<EdgeId> {
        if from == to
            || self.node(from).is_none()
            || matches!(self.node(to)?.kind, NodeKind::Source)
        {
            return None;
        }
        self.edges.push(Some(Edge {
            from,
            to,
            capacity,
            rate: 0.0,
            last_item: None,
        }));
        Some(EdgeId(self.edges.len() as u32 - 1))
    }

    pub fn remove_edge(&mut self, id: EdgeId) -> Option<Edge> {
        self.edges.get_mut(id.0 as usize)?.take()
    }

    pub fn edge(&self, id: EdgeId) -> Option<&Edge> {
        self.edges.get(id.0 as usize)?.as_ref()
    }

    pub fn edges(&self) -> impl Iterator<Item = (EdgeId, &Edge)> {
        self.edges
            .iter()
            .enumerate()
            .filter_map(|(i, e)| Some((EdgeId(i as u32), e.as_ref()?)))
    }

    /// Free output space of a source, kg: how much a drill may still push.
    pub fn source_space(&self, id: NodeId) -> f64 {
        self.node(id)
            .map_or(0.0, |n| (n.output_capacity - n.output.total()).max(0.0))
    }

    /// Pushes material into a node's output (a drill's hopper). Returns how
    /// much fit.
    pub fn inject(&mut self, id: NodeId, item: Item, kg: f64) -> f64 {
        let space = self.source_space(id);
        let Some(n) = self.node_mut(id) else {
            return 0.0;
        };
        let moved = kg.min(space).max(0.0);
        n.output.add(item, moved);
        moved
    }

    /// Total material held anywhere in the network, by item.
    pub fn total_stock(&self) -> Stock {
        let mut s = Stock::default();
        for n in self.nodes.iter().flatten() {
            for (i, v) in n.input.iter().chain(n.output.iter()) {
                s.add(i, v);
            }
        }
        s
    }

    /// Advances the network by `dt` seconds.
    pub fn tick(&mut self, dt: f64) {
        if dt <= 0.0 {
            return;
        }
        let smooth = 1.0 - (-dt / RATE_SMOOTHING).exp();

        // 1. Machines convert input to output.
        for n in self.nodes.iter_mut().flatten() {
            let NodeKind::Converter { recipes } = &n.kind else {
                continue;
            };
            let out_space = (n.output_capacity - n.output.total()).max(0.0);
            let mut produced = 0.0;
            let mut used = None;
            for r in recipes {
                let have = n.input.get(r.input);
                if have <= 0.0 {
                    continue;
                }
                let amount = (r.rate * dt).min(have).min(out_space / r.yield_);
                if amount > 0.0 {
                    n.input.add(r.input, -amount);
                    n.output.add(r.output, amount * r.yield_);
                    produced = amount * r.yield_ / dt;
                    used = Some(*r);
                }
                break;
            }
            n.active_recipe = used.or(n.active_recipe);
            n.produced_rate += (produced - n.produced_rate) * smooth;
        }

        // 2. Conveyors move material, starting at a rotating offset so that
        // several conveyors sharing a source or destination share fairly
        // over time.
        let count = self.edges.len();
        if count > 0 {
            let start = (self.tick_count as usize) % count;
            for k in 0..count {
                let ei = (start + k) % count;
                let Some(edge) = self.edges[ei].clone() else {
                    continue;
                };
                let moved = self.move_along(&edge, dt);
                let e = self.edges[ei].as_mut().unwrap();
                if let Some((item, kg)) = moved {
                    e.last_item = Some(item);
                    e.rate += (kg / dt - e.rate) * smooth;
                } else {
                    e.rate += (0.0 - e.rate) * smooth;
                }
            }
        }
        self.tick_count += 1;
    }

    /// Moves material along one conveyor for one tick. Returns the main item
    /// moved and the total amount.
    fn move_along(&mut self, edge: &Edge, dt: f64) -> Option<(Item, f64)> {
        let (fi, ti) = (edge.from.0 as usize, edge.to.0 as usize);
        let to_space = self.nodes.get(ti)?.as_ref()?.input_space();
        let budget = (edge.capacity * dt).min(to_space);
        if budget <= 1e-12 {
            return None;
        }
        let to = self.nodes[ti].as_ref()?;
        let from = self.nodes.get(fi)?.as_ref()?;
        let from_box = if from.is_storage() {
            &from.input
        } else {
            &from.output
        };
        // Items the destination wants, split evenly over what's available.
        let wanted: Vec<(Item, f64)> = from_box.iter().filter(|&(i, _)| to.accepts(i)).collect();
        if wanted.is_empty() {
            return None;
        }
        let mut left = budget;
        let mut plan = Vec::new();
        let mut remaining: Vec<(Item, f64)> = wanted;
        while left > 1e-12 && !remaining.is_empty() {
            let share = left / remaining.len() as f64;
            let mut next = Vec::new();
            for (item, avail) in remaining {
                let take = share.min(avail);
                plan.push((item, take));
                left -= take;
                if avail - take > 1e-12 {
                    next.push((item, avail - take));
                }
            }
            remaining = next;
        }
        let mut total = 0.0;
        let mut main: Option<(Item, f64)> = None;
        for (item, kg) in plan {
            if kg <= 0.0 {
                continue;
            }
            self.nodes[fi].as_mut()?.outbox().add(item, -kg);
            self.nodes[ti].as_mut()?.input.add(item, kg);
            total += kg;
            if main.is_none_or(|(_, m)| kg > m) {
                main = Some((item, kg));
            }
        }
        main.map(|(i, _)| (i, total))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn depots_take_only_what_they_accept_and_offer_their_output() {
        let mut f = Factory::new();
        let smelter = f.smelter();
        let hub = f.depot(&[Item::Titanium], 1000.0, 1000.0);
        let silo = f.storage(1e6);
        f.connect(smelter, hub, 100.0).unwrap();
        f.connect(hub, silo, 100.0).unwrap();
        f.node_mut(smelter)
            .unwrap()
            .output
            .add(Item::Titanium, 50.0);
        f.node_mut(smelter).unwrap().output.add(Item::Water, 50.0);
        f.inject(hub, Item::IronOre, 30.0);
        run(&mut f, 5.0, |_| {});
        let h = f.node(hub).unwrap();
        assert!((h.input.get(Item::Titanium) - 50.0).abs() < 1e-6);
        assert_eq!(h.input.get(Item::Water), 0.0);
        assert!((f.node(silo).unwrap().input.get(Item::IronOre) - 30.0).abs() < 1e-6);
    }

    #[test]
    fn stock_take_is_clamped() {
        let mut s = Stock::default();
        s.add(Item::Titanium, 10.0);
        assert_eq!(s.take(Item::Titanium, 4.0), 4.0);
        assert_eq!(s.take(Item::Titanium, 40.0), 6.0);
        assert_eq!(s.take(Item::Water, 1.0), 0.0);
        assert_eq!(s.total(), 0.0);
    }

    use super::*;

    fn run(f: &mut Factory, seconds: f64, mut each: impl FnMut(&mut Factory)) {
        let dt = 0.05;
        for _ in 0..(seconds / dt) as usize {
            each(f);
            f.tick(dt);
        }
    }

    #[test]
    fn drill_smelter_storage_reaches_steady_state() {
        let mut f = Factory::new();
        let drill = f.source(1000.0);
        let smelter = f.smelter();
        let store = f.storage(1e9);
        let belt1 = f.connect(drill, smelter, 1000.0).unwrap();
        let belt2 = f.connect(smelter, store, 1000.0).unwrap();
        // The drill digs 250 kg/s of iron ore, under the smelter's 400 limit.
        run(&mut f, 60.0, |f| {
            f.inject(drill, Item::IronOre, 250.0 * 0.05);
        });
        let e1 = f.edge(belt1).unwrap().rate;
        let e2 = f.edge(belt2).unwrap().rate;
        assert!((e1 - 250.0).abs() < 5.0, "ore belt {e1}");
        assert!((e2 - 150.0).abs() < 5.0, "ingot belt {e2}");
        assert!(f.node(store).unwrap().input.get(Item::IronIngot) > 0.0);
    }

    #[test]
    fn backpressure_limits_the_drill() {
        let mut f = Factory::new();
        let drill = f.source(1000.0);
        let smelter = f.smelter();
        let store = f.storage(1e9);
        f.connect(drill, smelter, 5000.0).unwrap();
        f.connect(smelter, store, 5000.0).unwrap();
        // The drill could dig 1000 kg/s but the smelter takes only 400.
        let mut accepted = 0.0;
        run(&mut f, 120.0, |f| {
            accepted += f.inject(drill, Item::IronOre, 1000.0 * 0.05);
        });
        let avg = accepted / 120.0;
        assert!(avg < 440.0 && avg > 380.0, "drill averaged {avg} kg/s");
        assert!(
            f.source_space(drill) < 50.0,
            "drill hopper should be (nearly) full"
        );
    }

    #[test]
    fn conveyor_capacity_limits_flow() {
        let mut f = Factory::new();
        let drill = f.source(1e6);
        let store = f.storage(1e9);
        let belt = f.connect(drill, store, 50.0).unwrap();
        f.inject(drill, Item::WaterIce, 1e5);
        run(&mut f, 30.0, |_| {});
        let r = f.edge(belt).unwrap().rate;
        assert!((r - 50.0).abs() < 1.0, "{r}");
        assert!((f.node(store).unwrap().input.get(Item::WaterIce) - 1500.0).abs() < 1.0);
    }

    #[test]
    fn mass_is_conserved_apart_from_smelting_losses() {
        let mut f = Factory::new();
        let drill = f.source(500.0);
        let a = f.storage(1e9);
        let b = f.storage(1e9);
        f.connect(drill, a, 100.0).unwrap();
        f.connect(a, b, 30.0).unwrap();
        let mut injected = 0.0;
        run(&mut f, 20.0, |f| {
            injected += f.inject(drill, Item::Ilmenite, 10.0)
        });
        let held = f.total_stock().get(Item::Ilmenite);
        assert!((held - injected).abs() < 1e-6, "{held} vs {injected}");
        assert!(f.node(b).unwrap().input.get(Item::Ilmenite) > 0.0);
    }

    #[test]
    fn converters_ignore_items_they_cannot_use() {
        let mut f = Factory::new();
        let store = f.storage(1e9);
        let smelter = f.smelter();
        f.connect(store, smelter, 100.0).unwrap();
        f.node_mut(store).unwrap().input.add(Item::IronIngot, 500.0);
        run(&mut f, 5.0, |_| {});
        assert_eq!(f.node(smelter).unwrap().input.total(), 0.0);
        assert!(f.connect(smelter, smelter, 1.0).is_none());
        assert!(f.connect(store, NodeId(999), 1.0).is_none());
    }

    #[test]
    fn removing_a_node_drops_its_conveyors() {
        let mut f = Factory::new();
        let a = f.source(10.0);
        let b = f.storage(10.0);
        let e = f.connect(a, b, 1.0).unwrap();
        f.remove_node(b);
        assert!(f.edge(e).is_none());
        assert!(f.connect(a, b, 1.0).is_none());
    }
}
