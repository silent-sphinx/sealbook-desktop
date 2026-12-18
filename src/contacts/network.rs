//! The contact network map's model, ported from sealbook-web's
//! `contactNetwork.ts`: the link graph read from each card's family, friends
//! and colleagues, and the force layout that places it. Pure, so the layout's
//! rules are tested without a window; the controller steps it on a timer and
//! the pane draws what it holds.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::f64::consts::PI;

use sealbook_core::CoreContact;

use super::model::{self, AvatarData};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LinkKind {
    Family,
    Friends,
    Colleagues,
}

impl LinkKind {
    pub const ALL: [LinkKind; 3] = [LinkKind::Family, LinkKind::Friends, LinkKind::Colleagues];

    pub fn label(self) -> &'static str {
        match self {
            LinkKind::Family => "Family",
            LinkKind::Friends => "Friends",
            LinkKind::Colleagues => "Colleagues",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub avatar: AvatarData,
    pub degree: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub id: String,
    pub source: String,
    pub target: String,
    pub kind: LinkKind,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    /// Nodes before the [`MAX_NODES`] cut, for a "showing N of M" note.
    pub total: usize,
}

/// Nodes beyond this many are dropped, the least connected first.
pub const MAX_NODES: usize = 150;

/// Builds the link graph. Links are written on both cards, so a pair is read
/// once per kind; a pair linked in two kinds gets an edge for each. With
/// `include_unlinked`, a card with no links is a node on its own.
pub fn build(contacts: &[&CoreContact], include_unlinked: bool) -> Graph {
    let by_id: BTreeMap<&str, &CoreContact> = contacts
        .iter()
        .filter(|card| !card.archived)
        .map(|card| (card.id.as_str(), *card))
        .collect();

    let mut pair_kinds: BTreeMap<(String, String), BTreeSet<LinkKind>> = BTreeMap::new();
    for card in by_id.values() {
        let Some(profile) = &card.profile else {
            continue;
        };
        for (kind, people) in [
            (LinkKind::Family, &profile.family),
            (LinkKind::Friends, &profile.friends),
            (LinkKind::Colleagues, &profile.colleagues),
        ] {
            for person in people {
                let Some(other) = person.contact_id.as_deref() else {
                    continue;
                };
                if other == card.id || !by_id.contains_key(other) {
                    continue;
                }
                let key = if card.id.as_str() < other {
                    (card.id.clone(), other.to_string())
                } else {
                    (other.to_string(), card.id.clone())
                };
                pair_kinds.entry(key).or_default().insert(kind);
            }
        }
    }

    let mut degree: HashMap<String, usize> = HashMap::new();
    let mut edges = Vec::new();
    for ((source, target), kinds) in &pair_kinds {
        *degree.entry(source.clone()).or_default() += 1;
        *degree.entry(target.clone()).or_default() += 1;
        for kind in kinds {
            edges.push(Edge {
                id: format!("{source}|{target}:{kind:?}"),
                source: source.clone(),
                target: target.clone(),
                kind: *kind,
            });
        }
    }

    let nodes: Vec<Node> = by_id
        .values()
        .filter(|card| include_unlinked || degree.contains_key(&card.id))
        .map(|card| Node {
            id: card.id.clone(),
            name: card.display_name.clone(),
            avatar: model::avatar(card),
            degree: degree.get(&card.id).copied().unwrap_or(0),
        })
        .collect();
    let total = nodes.len();
    if total <= MAX_NODES {
        return Graph {
            nodes,
            edges,
            total,
        };
    }
    let mut by_degree: Vec<&Node> = nodes.iter().collect();
    by_degree.sort_by_key(|node| std::cmp::Reverse(node.degree));
    let kept: HashSet<String> = by_degree
        .iter()
        .take(MAX_NODES)
        .map(|node| node.id.clone())
        .collect();
    Graph {
        nodes: nodes
            .into_iter()
            .filter(|node| kept.contains(&node.id))
            .collect(),
        edges: edges
            .into_iter()
            .filter(|edge| kept.contains(&edge.source) && kept.contains(&edge.target))
            .collect(),
        total,
    }
}

const SPRING_STRENGTH: f64 = 0.02;
const DAMPING: f64 = 0.85;
const MIN_DISTANCE: f64 = 1.0;
const MARGIN: f64 = 20.0;
const SPACING_FACTOR: f64 = 0.6;
const MIN_SPRING_LENGTH: f64 = 60.0;
const MAX_SPRING_LENGTH: f64 = 260.0;
const REPEL_RATIO: f64 = 0.34;
const TARGET_RADIUS_FACTOR: f64 = 0.45;
const MIN_CENTER_STRENGTH: f64 = 0.001;
const MAX_CENTER_STRENGTH: f64 = 0.05;
const MIN_NODE_RADIUS: f64 = 14.0;
const MAX_NODE_RADIUS: f64 = 30.0;
/// Kept clear between avatars, enough for the name written under each.
const NODE_GAP: f64 = 18.0;
/// Kept clear between an avatar and a line that is not its own, so a line
/// never seems to lead to a contact it only passes.
const LINE_GAP: f64 = 10.0;
const LINE_STRENGTH: f64 = 0.06;
/// The room each contact is given. A pane too small for that is laid out
/// larger and drawn zoomed out.
const NODE_AREA: f64 = 110.0 * 110.0;
/// Fresh layouts are tried from several starts and the clearest is kept: up to
/// [`MAX_STARTS`], fewer for a big graph, whose every start costs more.
const MAX_STARTS: usize = 12;
const START_BUDGET: usize = 300;
/// A line behind an avatar misleads, where crossing lines are only untidy.
const COVERED_LINE_COST: usize = 4;
const COLLISION_STRENGTH: f64 = 0.03;
const CLUSTER_PUSH_RATE: f64 = 0.5;
const CLUSTER_PUSH_MAX: f64 = 6.0;
/// Steps a fully heated layout takes to cool to rest.
pub const COOLING_STEPS: usize = 300;
const ALPHA_MIN: f64 = 0.001;
const DRAG_ALPHA: f64 = 0.3;
const RESHAPE_ALPHA: f64 = 0.5;
const RESIZE_ALPHA: f64 = 0.3;
const SEED_SPACING: f64 = 0.5;
const SEED_GAP: f64 = 0.5;
const SEED_PROBE_STEP: f64 = 0.25;
const UNFOLD_ROUNDS: usize = 60;

fn alpha_decay() -> f64 {
    1.0 - ALPHA_MIN.powf(1.0 / COOLING_STEPS as f64)
}

fn golden_angle() -> f64 {
    PI * (3.0 - 5f64.sqrt())
}

/// A node's drawn radius, which the layout also keeps clear.
pub fn node_radius(degree: usize) -> f64 {
    (MIN_NODE_RADIUS + degree as f64 * 3.0).clamp(MIN_NODE_RADIUS, MAX_NODE_RADIUS)
}

#[derive(Clone, Copy)]
struct Footprint {
    x: f64,
    y: f64,
    radius: f64,
}

/// The force layout: nodes repel, edges pull to a rest length, a weak pull
/// keeps the graph centred, and all of it fades as the layout cools, so it
/// comes to rest in bounded time. A dragged node is pinned each frame, which
/// keeps the layout warm so its neighbours follow.
pub struct Simulation {
    /// Which of the possible starting arrangements seeds a new cluster.
    start: usize,
    count: usize,
    pane: (f64, f64),
    /// The layout's own extent: the pane's shape, larger when it is crowded.
    width: f64,
    height: f64,
    positions: Vec<f64>,
    velocities: Vec<f64>,
    forces: Vec<f64>,
    pinned: Vec<bool>,
    radii: Vec<f64>,
    cluster_of: Vec<usize>,
    cluster_count: usize,
    index_by_id: HashMap<String, usize>,
    edge_ids: HashSet<String>,
    edge_pairs: Vec<(usize, usize)>,
    spring_length: f64,
    repel: f64,
    center_strength: f64,
    alpha: f64,
    alpha_target: f64,
}

impl Simulation {
    /// A settled layout of a graph new to the map: the clearest of several starts.
    pub fn arranged(graph: &Graph, width: f64, height: f64) -> Self {
        let starts = (START_BUDGET / graph.nodes.len().max(1)).clamp(1, MAX_STARTS);
        let mut best: Option<(usize, Self)> = None;
        for start in 0..starts {
            let mut sim = Self::from_start(graph, width, height, start);
            sim.settle();
            let flaws = sim.flaws();
            if best.as_ref().is_none_or(|(fewest, _)| flaws < *fewest) {
                best = Some((flaws, sim));
            }
            if flaws == 0 {
                break;
            }
        }
        best.map_or_else(|| Self::from_start(graph, width, height, 0), |(_, sim)| sim)
    }

    fn from_start(graph: &Graph, width: f64, height: f64, start: usize) -> Self {
        let mut sim = Self {
            start,
            count: 0,
            pane: (width, height),
            width,
            height,
            positions: Vec::new(),
            velocities: Vec::new(),
            forces: Vec::new(),
            pinned: Vec::new(),
            radii: Vec::new(),
            cluster_of: Vec::new(),
            cluster_count: 0,
            index_by_id: HashMap::new(),
            edge_ids: HashSet::new(),
            edge_pairs: Vec::new(),
            spring_length: MIN_SPRING_LENGTH,
            repel: 0.0,
            center_strength: MIN_CENTER_STRENGTH,
            alpha: 0.0,
            alpha_target: 0.0,
        };
        sim.set_graph(graph);
        sim
    }

    fn retune(&mut self) {
        let count = self.count.max(1) as f64;
        let (width, height) = self.pane;
        let stretch = (count * NODE_AREA / (width * height).max(1.0))
            .sqrt()
            .max(1.0);
        self.width = width * stretch;
        self.height = height * stretch;
        let spacing = ((self.width * self.height) / count).sqrt() * SPACING_FACTOR;
        self.spring_length = spacing.clamp(MIN_SPRING_LENGTH, MAX_SPRING_LENGTH);
        self.repel = self.spring_length * self.spring_length * REPEL_RATIO;
        let target = (self.width.min(self.height) * TARGET_RADIUS_FACTOR).max(1.0);
        let strength = (count * self.repel) / target.powi(3);
        self.center_strength = strength.clamp(MIN_CENTER_STRENGTH, MAX_CENTER_STRENGTH);
    }

    fn heat(&mut self, alpha: f64) {
        self.alpha = self.alpha.max(alpha);
    }

    /// Whether the layout is still moving.
    pub fn warm(&self) -> bool {
        self.alpha >= ALPHA_MIN || self.alpha_target >= ALPHA_MIN
    }

    /// Takes on a changed graph. One whose linked contacts are mostly new, such as
    /// the first cards to arrive after signing in, is laid out afresh.
    pub fn adopt(&mut self, graph: &Graph) {
        let linked = graph.nodes.iter().filter(|node| node.degree > 0);
        let (known, new): (Vec<&Node>, Vec<&Node>) =
            linked.partition(|node| self.index_by_id.contains_key(&node.id));
        if new.len() > known.len() && !self.pinned.contains(&true) {
            *self = Self::arranged(graph, self.pane.0, self.pane.1);
        } else {
            self.set_graph(graph);
        }
    }

    /// The view that shows the whole layout, clear of the pane's controls.
    pub fn fit(&self) -> View {
        if self.count == 0 {
            return DEFAULT_VIEW;
        }
        let (mut left, mut top) = (f64::INFINITY, f64::INFINITY);
        let (mut right, mut bottom) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for i in 0..self.count {
            let ((x, y), radius) = (self.position(i), self.radii[i]);
            left = left.min(x - radius);
            right = right.max(x + radius);
            top = top.min(y - radius);
            bottom = bottom.max(y + radius);
        }
        let (width, height) = self.pane;
        let room = (
            (width - FIT_SIDE * 2.0).max(1.0),
            (height - FIT_TOP - FIT_BOTTOM).max(1.0),
        );
        let scale = (room.0 / (right - left))
            .min(room.1 / (bottom - top))
            .clamp(MIN_ZOOM, MAX_FIT_ZOOM);
        View {
            scale,
            x: FIT_SIDE + room.0 / 2.0 - (left + right) / 2.0 * scale,
            y: FIT_TOP + room.1 / 2.0 - (top + bottom) / 2.0 * scale,
        }
    }

    /// Adopts a new graph, keeping the place of every node that survives and
    /// seeding the rest. Only a change in nodes or links warms it up again.
    pub fn set_graph(&mut self, graph: &Graph) {
        let count = graph.nodes.len();
        let mut positions = vec![0.0; count * 2];
        let mut velocities = vec![0.0; count * 2];
        let mut pinned = vec![false; count];
        let mut placed = vec![false; count];
        let mut radii = vec![0.0; count];
        let mut index_by_id = HashMap::new();
        let mut kept = 0;
        for (index, node) in graph.nodes.iter().enumerate() {
            index_by_id.insert(node.id.clone(), index);
            radii[index] = node_radius(node.degree);
            let Some(&previous) = self.index_by_id.get(&node.id) else {
                continue;
            };
            kept += 1;
            placed[index] = true;
            positions[index * 2] = self.positions[previous * 2];
            positions[index * 2 + 1] = self.positions[previous * 2 + 1];
            velocities[index * 2] = self.velocities[previous * 2];
            velocities[index * 2 + 1] = self.velocities[previous * 2 + 1];
            pinned[index] = self.pinned[previous];
        }
        let edge_pairs: Vec<(usize, usize)> = graph
            .edges
            .iter()
            .filter_map(|edge| {
                Some((
                    *index_by_id.get(&edge.source)?,
                    *index_by_id.get(&edge.target)?,
                ))
            })
            .collect();

        let mut parent: Vec<usize> = (0..count).collect();
        fn find(parent: &mut [usize], mut i: usize) -> usize {
            while parent[i] != i {
                parent[i] = parent[parent[i]];
                i = parent[i];
            }
            i
        }
        for &(a, b) in &edge_pairs {
            let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
            parent[ra] = rb;
        }
        let mut cluster_ids: HashMap<usize, usize> = HashMap::new();
        let mut cluster_of = vec![0; count];
        for (i, slot) in cluster_of.iter_mut().enumerate() {
            let root = find(&mut parent, i);
            let next = cluster_ids.len();
            *slot = *cluster_ids.entry(root).or_insert(next);
        }

        let edge_ids: HashSet<String> = graph.edges.iter().map(|edge| edge.id.clone()).collect();
        let reshaped = kept < count || kept < self.count || edge_ids != self.edge_ids;

        self.radii = radii;
        self.cluster_of = cluster_of;
        self.cluster_count = cluster_ids.len();
        self.count = count;
        self.positions = positions;
        self.velocities = velocities;
        self.forces = vec![0.0; count * 2];
        self.alpha_target = if pinned.contains(&true) {
            DRAG_ALPHA
        } else {
            0.0
        };
        self.pinned = pinned;
        self.index_by_id = index_by_id;
        self.edge_ids = edge_ids;
        self.edge_pairs = edge_pairs;
        self.retune();
        self.seed(&mut placed);
        if reshaped {
            self.heat(if kept == 0 { 1.0 } else { RESHAPE_ALPHA });
        }
    }

    /// Gives every unplaced node a start: beside a placed neighbour, or, for a
    /// cluster new to the map, a patch of free space of its own.
    fn seed(&mut self, placed: &mut [bool]) {
        if placed.iter().all(|done| *done) {
            return;
        }
        let count = self.count;
        let mut neighbours: Vec<Vec<usize>> = vec![Vec::new(); count];
        for &(a, b) in &self.edge_pairs {
            if a != b {
                neighbours[a].push(b);
                neighbours[b].push(a);
            }
        }
        let mut members: Vec<Vec<usize>> = vec![Vec::new(); self.cluster_count];
        for i in 0..count {
            members[self.cluster_of[i]].push(i);
        }
        let spacing = self.spring_length * SEED_SPACING;
        let mut taken: Vec<Footprint> = Vec::new();
        let mut fresh: Vec<usize> = Vec::new();
        let mut turn = 0usize;

        for (cluster, nodes) in members.iter().enumerate() {
            let mut queue: Vec<usize> = nodes.iter().copied().filter(|i| placed[*i]).collect();
            if queue.is_empty() {
                fresh.push(cluster);
                continue;
            }
            let mut q = 0;
            while q < queue.len() {
                let from = queue[q];
                for &to in &neighbours[from] {
                    if placed[to] {
                        continue;
                    }
                    let angle = turn as f64 * golden_angle();
                    turn += 1;
                    let (x, y) = (self.positions[from * 2], self.positions[from * 2 + 1]);
                    self.place(to, x + spacing * angle.cos(), y + spacing * angle.sin());
                    placed[to] = true;
                    queue.push(to);
                }
                q += 1;
            }
            taken.push(self.footprint_of(nodes));
        }

        fresh.sort_by(|a, b| members[*b].len().cmp(&members[*a].len()).then(a.cmp(b)));
        let mut resume = (-1.0, 0usize);
        for cluster in fresh {
            let mut order = breadth_first(&members[cluster], &neighbours);
            shuffle(&mut order, self.start);
            let radius = spacing * (order.len() as f64).sqrt();
            let from = if radius == resume.0 { resume.1 } else { 0 };
            let (x, y, probe) = self.free_spot(radius, &taken, from);
            resume = (radius, probe);
            for (k, &node) in order.iter().enumerate() {
                let r = spacing * (k as f64).sqrt();
                let angle = k as f64 * golden_angle();
                self.place(node, x + r * angle.cos(), y + r * angle.sin());
            }
            self.unfold(&order, &neighbours);
            taken.push(self.footprint_of(&order));
        }
    }

    /// Spreads a cluster so contacts sit as far apart as the links between them
    /// are many, which undoes tangles the forces alone would settle into.
    fn unfold(&mut self, nodes: &[usize], neighbours: &[Vec<usize>]) {
        let hops: Vec<Vec<f64>> = nodes
            .iter()
            .map(|&from| hops_from(from, nodes, neighbours))
            .collect();
        for _ in 0..UNFOLD_ROUNDS {
            for (i, &node) in nodes.iter().enumerate() {
                let (x, y) = self.position(node);
                let (mut sum_x, mut sum_y, mut weights) = (0.0, 0.0, 0.0);
                for (j, &other) in nodes.iter().enumerate() {
                    if i == j {
                        continue;
                    }
                    let (ox, oy) = self.position(other);
                    let (dx, dy) = (x - ox, y - oy);
                    let distance = dx.hypot(dy).max(MIN_DISTANCE);
                    let wanted = hops[i][j] * self.spring_length;
                    let weight = 1.0 / (hops[i][j] * hops[i][j]);
                    sum_x += weight * (ox + dx / distance * wanted);
                    sum_y += weight * (oy + dy / distance * wanted);
                    weights += weight;
                }
                if weights > 0.0 {
                    self.positions[node * 2] = sum_x / weights;
                    self.positions[node * 2 + 1] = sum_y / weights;
                }
            }
        }
        for &node in nodes {
            let (x, y) = self.position(node);
            self.place(node, x, y);
        }
    }

    fn place(&mut self, index: usize, x: f64, y: f64) {
        self.positions[index * 2] = x.clamp(MARGIN, (self.width - MARGIN).max(MARGIN));
        self.positions[index * 2 + 1] = y.clamp(MARGIN, (self.height - MARGIN).max(MARGIN));
    }

    fn footprint_of(&self, nodes: &[usize]) -> Footprint {
        let n = nodes.len().max(1) as f64;
        let x = nodes.iter().map(|i| self.positions[i * 2]).sum::<f64>() / n;
        let y = nodes.iter().map(|i| self.positions[i * 2 + 1]).sum::<f64>() / n;
        let radius = nodes
            .iter()
            .map(|&i| {
                (self.positions[i * 2] - x).hypot(self.positions[i * 2 + 1] - y) + self.radii[i]
            })
            .fold(0.0, f64::max);
        Footprint { x, y, radius }
    }

    /// The spot nearest the centre where a footprint of `radius` fits clear of
    /// the taken ones, searched on a spiral stretched to the pane's shape; the
    /// roomiest tried when none fits. The third value is where on the spiral a
    /// clear spot was found, or 0.
    fn free_spot(&self, radius: f64, taken: &[Footprint], from: usize) -> (f64, f64, usize) {
        let (width, height) = (self.width, self.height);
        let (cx, cy) = (width / 2.0, height / 2.0);
        let short = width.min(height).max(1.0);
        let (sx, sy) = (width / short, height / short);
        let step = self.spring_length * SEED_PROBE_STEP;
        let gap = self.spring_length * SEED_GAP;
        let reach = width.hypot(height) / 2.0;
        let mut best = (cx, cy, 0);
        let mut best_room = f64::NEG_INFINITY;
        let mut t = from;
        while step * (t as f64).sqrt() <= reach {
            let r = step * (t as f64).sqrt();
            let angle = t as f64 * golden_angle();
            let (x, y) = (cx + r * angle.cos() * sx, cy + r * angle.sin() * sy);
            let mut room = (x - MARGIN)
                .min(width - MARGIN - x)
                .min(y - MARGIN)
                .min(height - MARGIN - y)
                - radius;
            for other in taken {
                if room <= best_room {
                    break;
                }
                room = room.min((x - other.x).hypot(y - other.y) - other.radius - radius - gap);
            }
            if room >= 0.0 {
                return (x, y, t);
            }
            if room > best_room {
                best_room = room;
                best = (x, y, 0);
            }
            t += 1;
        }
        best
    }

    /// Follows the pane's centre through a resize.
    pub fn resize(&mut self, width: f64, height: f64) {
        if (width, height) == self.pane {
            return;
        }
        let before = (self.width, self.height);
        self.pane = (width, height);
        self.retune();
        let (dx, dy) = (
            (self.width - before.0) / 2.0,
            (self.height - before.1) / 2.0,
        );
        for i in 0..self.count {
            if !self.pinned[i] {
                self.positions[i * 2] += dx;
                self.positions[i * 2 + 1] += dy;
            }
        }
        self.heat(RESIZE_ALPHA);
    }

    /// Runs the layout until it cools, so it is drawn in place.
    pub fn settle(&mut self) {
        for _ in 0..COOLING_STEPS {
            if !self.step() {
                return;
            }
        }
    }

    /// Holds a node at a point, such as the pointer during a drag.
    pub fn pin(&mut self, id: &str, x: f64, y: f64) {
        let Some(&index) = self.index_by_id.get(id) else {
            return;
        };
        self.positions[index * 2] = x;
        self.positions[index * 2 + 1] = y;
        self.velocities[index * 2] = 0.0;
        self.velocities[index * 2 + 1] = 0.0;
        self.pinned[index] = true;
        self.alpha_target = DRAG_ALPHA;
        self.heat(DRAG_ALPHA);
    }

    pub fn unpin(&mut self, id: &str) {
        let Some(&index) = self.index_by_id.get(id) else {
            return;
        };
        self.pinned[index] = false;
        if !self.pinned.contains(&true) {
            self.alpha_target = 0.0;
        }
    }

    pub fn position(&self, index: usize) -> (f64, f64) {
        (self.positions[index * 2], self.positions[index * 2 + 1])
    }

    #[cfg(test)]
    pub fn position_of(&self, id: &str) -> Option<(f64, f64)> {
        self.index_by_id.get(id).map(|&index| self.position(index))
    }

    /// One step. Returns whether the layout is still warm enough to move.
    pub fn step(&mut self) -> bool {
        if self.alpha < ALPHA_MIN && self.alpha_target < ALPHA_MIN {
            return false;
        }
        self.alpha += (self.alpha_target - self.alpha) * alpha_decay();
        let alpha = self.alpha;
        let count = self.count;
        let repel = self.repel * alpha;
        self.forces.iter_mut().for_each(|force| *force = 0.0);

        for i in 0..count {
            let (ax, ay) = (self.positions[i * 2], self.positions[i * 2 + 1]);
            let (mut fax, mut fay) = (0.0, 0.0);
            for j in i + 1..count {
                let dx = ax - self.positions[j * 2];
                let dy = ay - self.positions[j * 2 + 1];
                let distance = (dx * dx + dy * dy).sqrt().max(MIN_DISTANCE);
                let mut scale = repel / (distance * distance * distance);
                let min_gap = self.radii[i] + self.radii[j] + NODE_GAP;
                if distance < min_gap {
                    scale += ((min_gap - distance) * COLLISION_STRENGTH) / distance;
                }
                let (fx, fy) = (dx * scale, dy * scale);
                fax += fx;
                fay += fy;
                self.forces[j * 2] -= fx;
                self.forces[j * 2 + 1] -= fy;
            }
            self.forces[i * 2] += fax;
            self.forces[i * 2 + 1] += fay;
        }

        let spring = SPRING_STRENGTH * alpha;
        for &(a, b) in &self.edge_pairs {
            let dx = self.positions[b * 2] - self.positions[a * 2];
            let dy = self.positions[b * 2 + 1] - self.positions[a * 2 + 1];
            let distance = (dx * dx + dy * dy).sqrt().max(MIN_DISTANCE);
            let scale = ((distance - self.spring_length) * spring) / distance;
            let (fx, fy) = (dx * scale, dy * scale);
            self.forces[a * 2] += fx;
            self.forces[a * 2 + 1] += fy;
            self.forces[b * 2] -= fx;
            self.forces[b * 2 + 1] -= fy;
        }

        self.clear_lines();

        let (cx, cy) = (self.width / 2.0, self.height / 2.0);
        let (max_x, max_y) = (
            (self.width - MARGIN).max(MARGIN),
            (self.height - MARGIN).max(MARGIN),
        );
        let center = self.center_strength * alpha;
        for i in 0..count {
            if self.pinned[i] {
                continue;
            }
            let fx = self.forces[i * 2] + (cx - self.positions[i * 2]) * center;
            let fy = self.forces[i * 2 + 1] + (cy - self.positions[i * 2 + 1]) * center;
            let vx = (self.velocities[i * 2] + fx) * DAMPING;
            let vy = (self.velocities[i * 2 + 1] + fy) * DAMPING;
            self.velocities[i * 2] = vx;
            self.velocities[i * 2 + 1] = vy;
            self.positions[i * 2] = (self.positions[i * 2] + vx).clamp(MARGIN, max_x);
            self.positions[i * 2 + 1] = (self.positions[i * 2 + 1] + vy).clamp(MARGIN, max_y);
        }

        self.separate_clusters();
        self.alpha >= ALPHA_MIN
    }

    /// Pushes avatars off the lines that pass behind them, and the lines off the avatars.
    /// Grows as the layout cools: a hot layout must be free to pass avatars
    /// through lines, or it could not untangle.
    fn clear_lines(&mut self) {
        let strength = LINE_STRENGTH * (1.0 - self.alpha).powi(2);
        for &(a, b) in &self.edge_pairs {
            for node in 0..self.count {
                if node == a || node == b {
                    continue;
                }
                let Some((dx, dy, along)) = self.off_line(node, a, b) else {
                    continue;
                };
                let distance = dx.hypot(dy);
                let overlap = self.radii[node] + LINE_GAP - distance;
                if overlap <= 0.0 {
                    continue;
                }
                let (ux, uy) = if distance < MIN_DISTANCE {
                    let (ex, ey) = (
                        self.positions[b * 2] - self.positions[a * 2],
                        self.positions[b * 2 + 1] - self.positions[a * 2 + 1],
                    );
                    let length = ex.hypot(ey).max(MIN_DISTANCE);
                    (-ey / length, ex / length)
                } else {
                    (dx / distance, dy / distance)
                };
                let push = overlap * strength;
                for (index, share) in [(node, 1.0), (a, along - 1.0), (b, -along)] {
                    self.forces[index * 2] += ux * push * share;
                    self.forces[index * 2 + 1] += uy * push * share;
                }
            }
        }
    }

    /// From the line between `a` and `b` to `node`, and how far along the line
    /// that is, from 0 to 1; none where the node is past either end.
    fn off_line(&self, node: usize, a: usize, b: usize) -> Option<(f64, f64, f64)> {
        let ((ax, ay), (bx, by)) = (self.position(a), self.position(b));
        let (x, y) = self.position(node);
        let (ex, ey) = (bx - ax, by - ay);
        let along = ((x - ax) * ex + (y - ay) * ey) / (ex * ex + ey * ey).max(MIN_DISTANCE);
        (0.0..=1.0)
            .contains(&along)
            .then_some((x - ax - ex * along, y - ay - ey * along, along))
    }

    /// Lines that pass behind an avatar that is not theirs.
    fn covered_lines(&self) -> usize {
        self.edge_pairs
            .iter()
            .map(|&(a, b)| {
                (0..self.count)
                    .filter(|&node| node != a && node != b)
                    .filter(|&node| {
                        self.off_line(node, a, b)
                            .is_some_and(|(dx, dy, _)| dx.hypot(dy) < self.radii[node])
                    })
                    .count()
            })
            .sum()
    }

    fn crossings(&self) -> usize {
        let side = |a: usize, b: usize, c: usize| {
            let ((ax, ay), (bx, by), (cx, cy)) =
                (self.position(a), self.position(b), self.position(c));
            (bx - ax) * (cy - ay) - (by - ay) * (cx - ax) > 0.0
        };
        let mut crossings = 0;
        for (index, &(a, b)) in self.edge_pairs.iter().enumerate() {
            for &(c, d) in &self.edge_pairs[index + 1..] {
                if a != c
                    && a != d
                    && b != c
                    && b != d
                    && side(a, b, c) != side(a, b, d)
                    && side(c, d, a) != side(c, d, b)
                {
                    crossings += 1;
                }
            }
        }
        crossings
    }

    /// How hard the layout is to read; lower is clearer.
    fn flaws(&self) -> usize {
        self.covered_lines() * COVERED_LINE_COST + self.crossings()
    }

    /// Moves a whole cluster off another whose avatars it touches.
    fn separate_clusters(&mut self) {
        if self.cluster_count < 2 {
            return;
        }
        let mut px = vec![0.0; self.cluster_count];
        let mut py = vec![0.0; self.cluster_count];
        for i in 0..self.count {
            for j in i + 1..self.count {
                let (a, b) = (self.cluster_of[i], self.cluster_of[j]);
                if a == b {
                    continue;
                }
                let mut dx = self.positions[i * 2] - self.positions[j * 2];
                let mut dy = self.positions[i * 2 + 1] - self.positions[j * 2 + 1];
                let reach = self.radii[i] + self.radii[j] + NODE_GAP;
                if dx * dx + dy * dy >= reach * reach {
                    continue;
                }
                let mut distance = (dx * dx + dy * dy).sqrt();
                let overlap = reach - distance;
                if distance < MIN_DISTANCE {
                    (dx, dy, distance) = (1.0, 0.0, 1.0);
                }
                let push = (overlap / 2.0 * CLUSTER_PUSH_RATE).min(CLUSTER_PUSH_MAX);
                let (fx, fy) = (dx / distance * push, dy / distance * push);
                px[a] += fx;
                py[a] += fy;
                px[b] -= fx;
                py[b] -= fy;
            }
        }
        let (max_x, max_y) = (
            (self.width - MARGIN).max(MARGIN),
            (self.height - MARGIN).max(MARGIN),
        );
        for i in 0..self.count {
            if self.pinned[i] {
                continue;
            }
            let c = self.cluster_of[i];
            if px[c] == 0.0 && py[c] == 0.0 {
                continue;
            }
            self.velocities[i * 2] = 0.0;
            self.velocities[i * 2 + 1] = 0.0;
            self.positions[i * 2] = (self.positions[i * 2] + px[c]).clamp(MARGIN, max_x);
            self.positions[i * 2 + 1] = (self.positions[i * 2 + 1] + py[c]).clamp(MARGIN, max_y);
        }
    }
}

/// A cluster in breadth-first order from its best-connected member.
fn breadth_first(nodes: &[usize], neighbours: &[Vec<usize>]) -> Vec<usize> {
    let Some(mut hub) = nodes.first().copied() else {
        return Vec::new();
    };
    for &node in nodes {
        if neighbours[node].len() > neighbours[hub].len() {
            hub = node;
        }
    }
    let mut seen = HashSet::from([hub]);
    let mut order = vec![hub];
    let mut q = 0;
    while q < order.len() {
        for &next in &neighbours[order[q]] {
            if seen.insert(next) {
                order.push(next);
            }
        }
        q += 1;
    }
    order
}

/// How many links lead from one member of a cluster to each of the others.
fn hops_from(from: usize, nodes: &[usize], neighbours: &[Vec<usize>]) -> Vec<f64> {
    let mut hops = HashMap::from([(from, 0.0)]);
    let mut queue = vec![from];
    let mut q = 0;
    while q < queue.len() {
        let next = hops[&queue[q]] + 1.0;
        for &to in &neighbours[queue[q]] {
            if let std::collections::hash_map::Entry::Vacant(slot) = hops.entry(to) {
                slot.insert(next);
                queue.push(to);
            }
        }
        q += 1;
    }
    nodes.iter().map(|node| hops[node]).collect()
}

/// Reorders a cluster's seeding, the same way each time for the same `start`;
/// start 0 leaves it as it is.
fn shuffle(order: &mut [usize], start: usize) {
    if start == 0 {
        return;
    }
    let mut state = start as u64;
    for i in (1..order.len()).rev() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        order.swap(i, (state >> 33) as usize % (i + 1));
    }
}

/// The pan and zoom the map is drawn at: a point `p` of the layout is drawn at
/// `p * scale + (x, y)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub x: f64,
    pub y: f64,
    pub scale: f64,
}

pub const DEFAULT_VIEW: View = View {
    x: 0.0,
    y: 0.0,
    scale: 1.0,
};
pub const MIN_ZOOM: f64 = 0.3;
pub const MAX_ZOOM: f64 = 4.0;
/// A small map is not blown up past this to fill the pane.
const MAX_FIT_ZOOM: f64 = 1.25;
const FIT_SIDE: f64 = 44.0;
/// Below the switch and zoom buttons' first row.
const FIT_TOP: f64 = 52.0;
/// Room for the name under the lowest avatar.
const FIT_BOTTOM: f64 = 30.0;

impl View {
    /// Zooms by `factor` about the pane point `(px, py)`, which stays put.
    pub fn zoom_about(self, factor: f64, px: f64, py: f64) -> View {
        let scale = (self.scale * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        let k = scale / self.scale;
        View {
            scale,
            x: px * (1.0 - k) + k * self.x,
            y: py * (1.0 - k) + k * self.y,
        }
    }

    /// The layout point under a pane point.
    pub fn to_layout(self, px: f64, py: f64) -> (f64, f64) {
        ((px - self.x) / self.scale, (py - self.y) / self.scale)
    }

    pub fn to_pane(self, x: f64, y: f64) -> (f64, f64) {
        (x * self.scale + self.x, y * self.scale + self.y)
    }
}

/// How far apart parallel lines are drawn when a pair shares several kinds.
const EDGE_OFFSET_GAP: f64 = 4.0;

/// Each edge's sideways offset, so a pair linked in two kinds draws two
/// parallel lines rather than one over the other.
pub fn edge_offsets(edges: &[Edge]) -> Vec<f64> {
    let mut sizes: HashMap<(&str, &str), usize> = HashMap::new();
    for edge in edges {
        *sizes.entry((&edge.source, &edge.target)).or_default() += 1;
    }
    let mut seen: HashMap<(&str, &str), usize> = HashMap::new();
    edges
        .iter()
        .map(|edge| {
            let key = (edge.source.as_str(), edge.target.as_str());
            let index = seen.entry(key).or_default();
            let offset = (*index as f64 - (sizes[&key] as f64 - 1.0) / 2.0) * EDGE_OFFSET_GAP;
            *index += 1;
            offset
        })
        .collect()
}

/// Path commands for a line from `a` to `b`, cut into dashes of `on` drawn and
/// `off` skipped (Slint paths have no dash style). `on` of 0 draws it whole.
pub fn dashed(a: (f64, f64), b: (f64, f64), on: f64, off: f64, out: &mut String) {
    use std::fmt::Write;
    let length = (b.0 - a.0).hypot(b.1 - a.1);
    if length < 0.5 {
        return;
    }
    if on <= 0.0 {
        let _ = write!(out, "M {:.1} {:.1} L {:.1} {:.1} ", a.0, a.1, b.0, b.1);
        return;
    }
    let (ux, uy) = ((b.0 - a.0) / length, (b.1 - a.1) / length);
    let mut at = 0.0;
    while at < length {
        let end = (at + on).min(length);
        let _ = write!(
            out,
            "M {:.1} {:.1} L {:.1} {:.1} ",
            a.0 + ux * at,
            a.1 + uy * at,
            a.0 + ux * end,
            a.1 + uy * end
        );
        at = end + off;
    }
}

/// The colour of each kind's lines, as the web's `--color-link-*`.
pub fn kind_colour(kind: LinkKind) -> u32 {
    match kind {
        LinkKind::Family => 0x5a7fcf,
        LinkKind::Friends => 0xba7f2e,
        LinkKind::Colleagues => 0x6a9d5a,
    }
}

/// A kind's dash pattern in layout units, drawn and skipped; family is solid.
fn dash(kind: LinkKind) -> (f64, f64) {
    match kind {
        LinkKind::Family => (0.0, 0.0),
        LinkKind::Friends => (4.0, 3.0),
        LinkKind::Colleagues => (1.5, 4.0),
    }
}

/// Opacity of lines and avatars away from the hovered contact.
const DIMMED_EDGE_OPACITY: f64 = 0.12;
const RESTING_EDGE_OPACITY: f64 = 0.75;

/// Names are written at one size whatever the zoom, so zooming in makes room for more.
const LABEL_GAP: f64 = 3.0;
const LABEL_HEIGHT: f64 = 15.0;
/// A generous guess at a letter's width, as the model cannot measure text.
const LABEL_LETTER: f64 = 6.2;
/// The widest a name is written, as the pane's elided `Text`.
const LABEL_MAX_WIDTH: f64 = 120.0;
const LABEL_MAX_WIDTH_HOVERED: f64 = 280.0;

/// Where one node is drawn, in pane pixels: its centre and diameter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameNode {
    pub x: f64,
    pub y: f64,
    pub size: f64,
    /// Outside the hovered contact's neighbourhood.
    pub dim: bool,
    /// Whether its name is written under it.
    pub named: bool,
    /// Under the pointer, so its name is written in full.
    pub hovered: bool,
}

/// All the lines of one kind at one emphasis, as path commands in pane pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct FramePath {
    pub kind: LinkKind,
    /// Touching the hovered contact.
    pub strong: bool,
    pub commands: String,
    pub width: f64,
    pub opacity: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub nodes: Vec<FrameNode>,
    /// Always six: each kind, plain then strong, so the pane's list keeps its shape.
    pub paths: Vec<FramePath>,
}

struct Area {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

impl Area {
    fn of_name(node: &Node, drawn: &FrameNode) -> Self {
        let widest = if drawn.hovered {
            LABEL_MAX_WIDTH_HOVERED
        } else {
            LABEL_MAX_WIDTH
        };
        let width = (node.name.chars().count() as f64 * LABEL_LETTER).min(widest);
        let top = drawn.y + drawn.size / 2.0 + LABEL_GAP;
        Self {
            left: drawn.x - width / 2.0,
            top,
            right: drawn.x + width / 2.0,
            bottom: top + LABEL_HEIGHT,
        }
    }

    fn meets(&self, other: &Area) -> bool {
        self.left < other.right
            && other.left < self.right
            && self.top < other.bottom
            && other.top < self.bottom
    }

    fn meets_avatar(&self, drawn: &FrameNode) -> bool {
        let dx = drawn.x - drawn.x.clamp(self.left, self.right);
        let dy = drawn.y - drawn.y.clamp(self.top, self.bottom);
        dx.hypot(dy) < drawn.size / 2.0
    }
}

/// Writes every name there is room for: the hovered contact's always, then the
/// best connected first. Dimmed contacts go without.
fn name_nodes(graph: &Graph, nodes: &mut [FrameNode]) {
    let mut order: Vec<usize> = (0..nodes.len()).filter(|&i| !nodes[i].dim).collect();
    order.sort_by_key(|&i| (!nodes[i].hovered, std::cmp::Reverse(graph.nodes[i].degree)));
    let mut written: Vec<Area> = Vec::new();
    for index in order {
        let area = Area::of_name(&graph.nodes[index], &nodes[index]);
        let clear = !written.iter().any(|other| area.meets(other))
            && !nodes
                .iter()
                .enumerate()
                .any(|(other, drawn)| other != index && !drawn.dim && area.meets_avatar(drawn));
        if clear || nodes[index].hovered {
            nodes[index].named = true;
            written.push(area);
        }
    }
}

/// What one frame draws: the layout's positions through the pan and zoom, and
/// the hovered contact's neighbourhood brought forward.
pub fn frame(graph: &Graph, sim: &Simulation, view: View, hovered: Option<&str>) -> Frame {
    let hovered = hovered.and_then(|id| graph.nodes.iter().position(|node| node.id == id));
    let hovered_id = hovered.map(|index| graph.nodes[index].id.as_str());
    let near: HashSet<&str> = match hovered_id {
        Some(id) => graph
            .edges
            .iter()
            .filter_map(|edge| {
                if edge.source == id {
                    Some(edge.target.as_str())
                } else if edge.target == id {
                    Some(edge.source.as_str())
                } else {
                    None
                }
            })
            .chain([id])
            .collect(),
        None => HashSet::new(),
    };
    let mut nodes: Vec<FrameNode> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| {
            let (x, y) = view.to_pane(sim.position(index).0, sim.position(index).1);
            FrameNode {
                x,
                y,
                size: node_radius(node.degree) * 2.0 * view.scale,
                dim: hovered.is_some() && !near.contains(node.id.as_str()),
                named: false,
                hovered: Some(index) == hovered,
            }
        })
        .collect();
    name_nodes(graph, &mut nodes);

    let mut paths: Vec<FramePath> = LinkKind::ALL
        .iter()
        .flat_map(|kind| {
            [false, true].map(|strong| FramePath {
                kind: *kind,
                strong,
                commands: String::new(),
                width: if strong { 2.5 } else { 1.5 } * view.scale,
                opacity: match (strong, hovered.is_some()) {
                    (true, _) => 1.0,
                    (false, true) => DIMMED_EDGE_OPACITY,
                    (false, false) => RESTING_EDGE_OPACITY,
                },
            })
        })
        .collect();
    let index_of: HashMap<&str, usize> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.as_str(), index))
        .collect();
    for (edge, offset) in graph.edges.iter().zip(edge_offsets(&graph.edges)) {
        let (Some(&a), Some(&b)) = (
            index_of.get(edge.source.as_str()),
            index_of.get(edge.target.as_str()),
        ) else {
            continue;
        };
        let ((x1, y1), (x2, y2)) = (sim.position(a), sim.position(b));
        let length = (x2 - x1).hypot(y2 - y1).max(1.0);
        let (ux, uy) = ((x2 - x1) / length, (y2 - y1) / length);
        let (nx, ny) = (-uy * offset, ux * offset);
        // Rim to rim, or a dimmed avatar would show the line behind it.
        let (from, to) = (sim.radii[a], length - sim.radii[b]);
        if from >= to {
            continue;
        }
        let strong = hovered_id.is_some_and(|id| edge.source == id || edge.target == id);
        let slot = LinkKind::ALL
            .iter()
            .position(|kind| *kind == edge.kind)
            .unwrap_or(0)
            * 2
            + usize::from(strong);
        let (on, off) = dash(edge.kind);
        dashed(
            view.to_pane(x1 + ux * from + nx, y1 + uy * from + ny),
            view.to_pane(x1 + ux * to + nx, y1 + uy * to + ny),
            on * view.scale,
            off * view.scale,
            &mut paths[slot].commands,
        );
    }

    Frame { nodes, paths }
}

/// The kinds the graph has lines for, in legend order.
pub fn kinds_shown(graph: &Graph) -> Vec<LinkKind> {
    LinkKind::ALL
        .into_iter()
        .filter(|kind| graph.edges.iter().any(|edge| edge.kind == *kind))
        .collect()
}

/// The words under the map when the graph was cut to [`MAX_NODES`].
pub fn cut_note(graph: &Graph, every_contact: bool) -> String {
    if graph.nodes.len() >= graph.total {
        return String::new();
    }
    let noun = if every_contact {
        "contacts"
    } else {
        "linked contacts"
    };
    format!(
        "Showing the {} most-connected of {} {noun}.",
        graph.nodes.len(),
        graph.total
    )
}

/// What an empty map says.
pub fn empty_text(every_contact: bool) -> &'static str {
    if every_contact {
        "Add a contact to see them here."
    } else {
        "Link a family member, friend, or colleague on a contact's detail page to see them here."
    }
}

#[cfg(test)]
mod tests {
    use sealbook_core::contact_parse;
    use serde_json::json;

    use super::*;

    fn card(id: &str, name: &str, links: &[(&str, &str)]) -> CoreContact {
        let mut profile = serde_json::Map::new();
        for (kind, other) in links {
            let list = profile
                .entry(kind.to_string())
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .unwrap();
            list.push(json!({"id": format!("{id}-{other}"), "name": other, "contactId": other}));
        }
        contact_parse(
            id,
            &json!({
                "@type": "Card", "name": {"full": name},
                "sealbook:profile": profile,
            })
            .to_string(),
        )
    }

    fn cards() -> Vec<CoreContact> {
        vec![
            card(
                "a",
                "Ada",
                &[("family", "b"), ("friends", "c"), ("colleagues", "c")],
            ),
            card("b", "Ben", &[("family", "a")]),
            card("c", "Cat", &[("friends", "a"), ("colleagues", "a")]),
            card("d", "Dan", &[]),
        ]
    }

    #[test]
    fn links_become_edges_read_once_per_pair_and_kind() {
        let cards = cards();
        let refs: Vec<&CoreContact> = cards.iter().collect();
        let graph = build(&refs, false);
        let ids: Vec<&str> = graph.nodes.iter().map(|node| node.id.as_str()).collect();
        assert_eq!(ids, ["a", "b", "c"]);
        assert_eq!(graph.edges.len(), 3, "{:?}", graph.edges);
        let a = graph.nodes.iter().find(|node| node.id == "a").unwrap();
        assert_eq!(a.degree, 2, "two neighbours, whatever the kinds");
        let offsets = edge_offsets(&graph.edges);
        assert_eq!(offsets.iter().filter(|offset| **offset != 0.0).count(), 2);

        let every = build(&refs, true);
        assert_eq!(every.nodes.len(), 4);
    }

    #[test]
    fn archived_cards_and_links_to_cards_not_given_are_left_out() {
        let mut cards = cards();
        cards[1].archived = true;
        let refs: Vec<&CoreContact> = cards.iter().filter(|card| card.id != "c").collect();
        let graph = build(&refs, false);
        assert!(graph.nodes.is_empty());
        assert!(graph.edges.is_empty());
    }

    fn sim(width: f64, height: f64) -> (Graph, Simulation) {
        let cards = cards();
        let refs: Vec<&CoreContact> = cards.iter().collect();
        let graph = build(&refs, true);
        let sim = Simulation::from_start(&graph, width, height, 0);
        (graph, sim)
    }

    #[test]
    fn a_settled_layout_is_at_rest_inside_the_pane_with_avatars_apart() {
        let (graph, mut sim) = sim(600.0, 400.0);
        sim.settle();
        assert!(!sim.step(), "settled means no further steps");
        for i in 0..graph.nodes.len() {
            let (x, y) = sim.position(i);
            assert!(
                (MARGIN..=600.0 - MARGIN).contains(&x) && (MARGIN..=400.0 - MARGIN).contains(&y)
            );
            for j in i + 1..graph.nodes.len() {
                let (x2, y2) = sim.position(j);
                let reach = node_radius(graph.nodes[i].degree) + node_radius(graph.nodes[j].degree);
                assert!((x - x2).hypot(y - y2) >= reach, "{i} and {j} overlap");
            }
        }
    }

    #[test]
    fn dragging_pins_a_node_and_keeps_the_layout_warm_until_let_go() {
        let (_, mut sim) = sim(600.0, 400.0);
        sim.settle();
        sim.pin("a", 100.0, 120.0);
        for _ in 0..50 {
            assert!(sim.step());
        }
        assert_eq!(sim.position_of("a"), Some((100.0, 120.0)));
        sim.unpin("a");
        sim.settle();
        assert!(!sim.warm());
    }

    #[test]
    fn an_unchanged_graph_stays_still_and_a_new_node_warms_it() {
        let (graph, mut sim) = sim(600.0, 400.0);
        sim.settle();
        let before = sim.position_of("a");
        sim.set_graph(&graph);
        assert!(!sim.warm());
        assert_eq!(sim.position_of("a"), before);

        let mut bigger = graph.clone();
        bigger.nodes.push(Node {
            id: "e".into(),
            name: "Eve".into(),
            avatar: bigger.nodes[0].avatar.clone(),
            degree: 0,
        });
        sim.set_graph(&bigger);
        assert!(sim.warm());
        assert_eq!(sim.position_of("a"), before, "survivors keep their place");
    }

    #[test]
    fn hovering_brings_a_neighbourhood_forward_and_dims_the_rest() {
        let (graph, mut sim) = sim(600.0, 400.0);
        sim.settle();
        let resting = frame(&graph, &sim, DEFAULT_VIEW, None);
        assert_eq!(resting.paths.len(), 6);
        assert!(resting.nodes.iter().all(|node| !node.dim));
        assert!(resting
            .paths
            .iter()
            .all(|path| !path.strong || path.commands.is_empty()));
        assert!(
            resting.nodes.iter().all(|node| node.named),
            "room for every name"
        );

        let ben = frame(&graph, &sim, DEFAULT_VIEW, Some("b"));
        let dimmed: Vec<&str> = graph
            .nodes
            .iter()
            .zip(&ben.nodes)
            .filter(|(_, drawn)| drawn.dim)
            .map(|(node, _)| node.id.as_str())
            .collect();
        assert_eq!(dimmed, ["c", "d"], "Ben's only neighbour is Ada");
        let strong_family = ben
            .paths
            .iter()
            .find(|path| path.kind == LinkKind::Family && path.strong)
            .unwrap();
        assert!(!strong_family.commands.is_empty());
        assert!(
            ben.nodes.iter().all(|node| node.named != node.dim),
            "only the neighbourhood is named"
        );
    }

    /// Two clusters and a pair, with a ring and a foursome all linked to each other.
    fn tangled() -> Graph {
        let links = [
            "ab", "ac", "ad", "ae", "af", "ag", "ah", "ai", "gh", "hj", "kl", "mn", "ln", "lo",
            "pq", "pr", "ps", "qs", "qr", "rs", "pt", "tu", "op", "pv", "nw", "ux", "uy", "uz",
            "u0", "12",
        ];
        let mut people: BTreeMap<char, Vec<(&str, &str)>> = BTreeMap::new();
        for link in links {
            let from = link.chars().next().unwrap();
            people.entry(from).or_default().push(("family", &link[1..]));
            people.entry(link.chars().nth(1).unwrap()).or_default();
        }
        let cards: Vec<CoreContact> = people
            .iter()
            .map(|(id, links)| card(&id.to_string(), &format!("Person {id}"), links))
            .collect();
        build(&cards.iter().collect::<Vec<_>>(), false)
    }

    #[test]
    fn an_arranged_layout_is_untangled_with_no_line_behind_an_avatar() {
        let graph = tangled();
        for (width, height) in [(795.0, 710.0), (480.0, 700.0)] {
            let sim = Simulation::arranged(&graph, width, height);
            assert!(!sim.warm());
            assert_eq!(sim.covered_lines(), 0, "at {width} by {height}");
            assert!(sim.crossings() <= 2, "{} crossings", sim.crossings());
        }
    }

    #[test]
    fn fitting_shows_every_avatar_even_when_the_layout_outgrows_the_pane() {
        let graph = tangled();
        let (width, height) = (360.0, 420.0);
        let sim = Simulation::arranged(&graph, width, height);
        assert!(sim.width > width);
        for node in frame(&graph, &sim, sim.fit(), None).nodes {
            let reach = node.size / 2.0;
            assert!(node.x - reach >= 0.0 && node.x + reach <= width);
            assert!(node.y - reach >= 0.0 && node.y + reach <= height);
        }
    }

    #[test]
    fn names_never_overlap_and_the_hovered_one_is_always_written() {
        let graph = tangled();
        let sim = Simulation::arranged(&graph, 360.0, 420.0);
        let shown = frame(&graph, &sim, sim.fit(), None);
        let areas: Vec<Area> = graph
            .nodes
            .iter()
            .zip(&shown.nodes)
            .filter(|(_, drawn)| drawn.named)
            .map(|(node, drawn)| Area::of_name(node, drawn))
            .collect();
        assert!(!areas.is_empty() && areas.len() < graph.nodes.len());
        for (index, area) in areas.iter().enumerate() {
            assert!(!areas[index + 1..].iter().any(|other| area.meets(other)));
        }
        for (index, node) in graph.nodes.iter().enumerate() {
            assert!(frame(&graph, &sim, sim.fit(), Some(&node.id)).nodes[index].named);
        }
    }

    #[test]
    fn mostly_new_contacts_are_laid_out_afresh_and_a_few_join_in_place() {
        let graph = tangled();
        let mut sim = Simulation::arranged(&Graph::default(), 795.0, 710.0);
        sim.adopt(&graph);
        assert!(!sim.warm(), "drawn in place");
        assert_eq!(sim.covered_lines(), 0);

        let mut fewer = graph.clone();
        fewer.nodes.retain(|node| node.id != "0");
        fewer.edges.retain(|edge| edge.source != "0");
        let mut sim = Simulation::arranged(&fewer, 795.0, 710.0);
        let before = sim.position_of("a");
        sim.adopt(&graph);
        assert_eq!(sim.position_of("a"), before);
        assert!(sim.warm());
    }

    #[test]
    fn a_cut_graph_says_so() {
        let mut graph = Graph::default();
        assert_eq!(cut_note(&graph, false), "");
        graph.total = 200;
        assert_eq!(
            cut_note(&graph, false),
            "Showing the 0 most-connected of 200 linked contacts."
        );
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let view = DEFAULT_VIEW.zoom_about(2.0, 100.0, 50.0);
        assert_eq!(view.to_pane(100.0, 50.0), (100.0, 50.0));
        assert_eq!(DEFAULT_VIEW.zoom_about(100.0, 0.0, 0.0).scale, MAX_ZOOM);
        let (x, y) = view.to_layout(300.0, 250.0);
        assert_eq!(view.to_pane(x, y), (300.0, 250.0));
    }

    #[test]
    fn dashes_cover_the_line_in_pieces() {
        let mut out = String::new();
        dashed((0.0, 0.0), (20.0, 0.0), 4.0, 3.0, &mut out);
        assert_eq!(out.matches('M').count(), 3);
        let mut whole = String::new();
        dashed((0.0, 0.0), (20.0, 0.0), 0.0, 0.0, &mut whole);
        assert_eq!(whole.trim(), "M 0.0 0.0 L 20.0 0.0");
    }
}
