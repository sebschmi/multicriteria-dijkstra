//! Tests of the [`ParetoPruneList`] against a brute-force enumeration of all paths in random DAGs.

use std::cell::RefCell;

use crate::{
    MulticriteriaDijkstra, MulticriteriaDijkstraContext,
    node::{
        DominationRelation, MulticriteriaDijkstraCost, MulticriteriaDijkstraIdentifier,
        MulticriteriaDijkstraNode,
    },
    pareto_prune_list::{ParetoCost, ParetoPruneList},
    prune_list::{
        IndexedNode, MulticriteriaDijkstraPruneList, NodeWithIsTarget,
        NodeWithOptionalPredecessorAndIsTarget,
    },
};

const DIMENSIONS: usize = 3;

/// How [`Cost::key`] is computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyMode {
    /// The sum of the components, a monotone linear extension of the domination relation.
    Sum,
    /// The first component and then the sum, also a monotone linear extension.
    FirstThenSum,
    /// A constant, which makes the open list FIFO (label-correcting).
    Constant,
    /// The negated sum, which pops dominated nodes first (label-correcting, worst case).
    NegatedSum,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cost {
    values: [u32; DIMENSIONS],
    key_mode: KeyMode,
}

impl MulticriteriaDijkstraCost for Cost {
    fn dominates(&self, other: &Self) -> bool {
        self.values
            .iter()
            .zip(&other.values)
            .all(|(own, other)| own <= other)
    }
}

impl ParetoCost for Cost {
    type Key = (i64, i64);

    fn key(&self) -> Self::Key {
        let sum = self
            .values
            .iter()
            .map(|&value| i64::from(value))
            .sum::<i64>();
        match self.key_mode {
            KeyMode::Sum => (sum, 0),
            KeyMode::FirstThenSum => (i64::from(self.values[0]), sum),
            KeyMode::Constant => (0, 0),
            KeyMode::NegatedSum => (-sum, 0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Identifier(usize);

impl MulticriteriaDijkstraIdentifier for Identifier {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Node {
    identifier: Identifier,
    cost: Cost,
}

impl MulticriteriaDijkstraNode for Node {
    type Identifier = Identifier;
    type Cost = Cost;

    fn identifier(&self) -> &Self::Identifier {
        &self.identifier
    }

    fn cost(&self) -> &Self::Cost {
        &self.cost
    }
}

/// A random DAG on the vertices `0..vertex_count`, rooted at vertex 0.
#[derive(Debug, Clone)]
struct Graph {
    vertex_count: usize,
    /// Edges `(from, to, weight)` with `from < to`; parallel edges are allowed.
    edges: Vec<(usize, usize, [u32; DIMENSIONS])>,
    targets: Vec<bool>,
}

struct Context {
    graph: Graph,
    key_mode: KeyMode,
    /// The nodes in the order in which they were closed.
    closed: RefCell<Vec<Node>>,
}

impl MulticriteriaDijkstraContext for Context {
    type Node = Node;

    fn generate_root_nodes(&self, output: &mut impl Extend<NodeWithIsTarget<Self::Node>>) {
        output.extend(std::iter::once(NodeWithIsTarget {
            node: Node {
                identifier: Identifier(0),
                cost: Cost {
                    values: [0; DIMENSIONS],
                    key_mode: self.key_mode,
                },
            },
            is_target: self.graph.targets[0],
        }));
    }

    fn generate_successors<Index: Copy>(
        &self,
        IndexedNode { node, index }: IndexedNode<Self::Node, Index>,
        output: &mut impl Extend<NodeWithOptionalPredecessorAndIsTarget<Self::Node, Index>>,
    ) {
        self.closed.borrow_mut().push(node);
        for &(from, to, weight) in &self.graph.edges {
            if from == node.identifier.0 {
                let mut values = node.cost.values;
                for (value, weight) in values.iter_mut().zip(weight) {
                    *value += weight;
                }
                output.extend(std::iter::once(NodeWithOptionalPredecessorAndIsTarget {
                    node: Node {
                        identifier: Identifier(to),
                        cost: Cost {
                            values,
                            key_mode: self.key_mode,
                        },
                    },
                    predecessor_index: Some(index),
                    is_target: self.graph.targets[to],
                }));
            }
        }
    }

    fn is_target(&self, node: &Self::Node) -> bool {
        self.graph.targets[node.identifier.0]
    }
}

/// A small deterministic pseudo-random number generator (splitmix64).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

fn random_graph(random: &mut Random, with_targets: bool) -> Graph {
    let vertex_count = 2 + random.below(7) as usize;
    let max_weight = 1 + random.below(4) as u32;
    let mut edges = Vec::new();
    for from in 0..vertex_count {
        for to in from + 1..vertex_count {
            // Between zero and two parallel edges.
            for _ in 0..random.below(3) {
                let mut weight = [0; DIMENSIONS];
                for value in &mut weight {
                    *value = random.below(u64::from(max_weight) + 1) as u32;
                }
                edges.push((from, to, weight));
            }
        }
    }
    let targets = (0..vertex_count)
        .map(|_| with_targets && random.below(4) == 0)
        .collect();

    Graph {
        vertex_count,
        edges,
        targets,
    }
}

/// The costs of all paths from vertex 0 to each vertex, by brute-force enumeration.
fn all_path_costs(graph: &Graph) -> Vec<Vec<[u32; DIMENSIONS]>> {
    let mut costs = vec![Vec::new(); graph.vertex_count];
    costs[0].push([0; DIMENSIONS]);
    // Edges go from smaller to larger vertices, so this is a topological order.
    for from in 0..graph.vertex_count {
        for &(edge_from, to, weight) in &graph.edges {
            if edge_from == from {
                let extended: Vec<_> = costs[from]
                    .iter()
                    .map(|cost: &[u32; DIMENSIONS]| {
                        let mut cost = *cost;
                        for (value, weight) in cost.iter_mut().zip(weight) {
                            *value += weight;
                        }
                        cost
                    })
                    .collect();
                costs[to].extend(extended);
            }
        }
    }
    costs
}

fn dominates(a: &[u32; DIMENSIONS], b: &[u32; DIMENSIONS]) -> bool {
    a.iter().zip(b).all(|(a, b)| a <= b)
}

/// The distinct costs that are not strictly dominated by another cost, sorted.
fn pareto_minima(costs: &[[u32; DIMENSIONS]]) -> Vec<[u32; DIMENSIONS]> {
    let mut minima: Vec<_> = costs
        .iter()
        .filter(|cost| {
            !costs
                .iter()
                .any(|other| other != *cost && dominates(other, cost))
        })
        .copied()
        .collect();
    minima.sort();
    minima.dedup();
    minima
}

type Search = MulticriteriaDijkstra<ParetoPruneList<Node>, Context>;

fn search(graph: &Graph, key_mode: KeyMode) -> Search {
    let mut dijkstra = Search::new(Context {
        graph: graph.clone(),
        key_mode,
        closed: RefCell::new(Vec::new()),
    });
    dijkstra.search();
    dijkstra
}

/// The sorted costs at the given vertex, checking that they are distinct.
fn found_costs(dijkstra: &Search, vertex: usize) -> Vec<[u32; DIMENSIONS]> {
    let mut costs: Vec<_> = dijkstra
        .iter_costs(&Identifier(vertex))
        .map(|cost| cost.values)
        .collect();
    costs.sort();
    let len = costs.len();
    costs.dedup();
    assert_eq!(len, costs.len(), "duplicate costs at vertex {vertex}");
    costs
}

/// Checks that every path returned by backtracking consists of edges of the graph and ends with the node's cost.
fn check_backtracking(dijkstra: &Search, graph: &Graph) {
    for vertex in 0..graph.vertex_count {
        let paths = dijkstra.backtrack(&Identifier(vertex)).unwrap();
        assert_eq!(paths.len(), found_costs(dijkstra, vertex).len());
        for path in paths {
            assert_eq!(path[0].identifier, Identifier(0));
            assert_eq!(path[0].cost.values, [0; DIMENSIONS]);
            assert_eq!(path.last().unwrap().identifier, Identifier(vertex));
            for pair in path.windows(2) {
                let (from, to) = (pair[0], pair[1]);
                assert!(
                    graph.edges.iter().any(|&(edge_from, edge_to, weight)| {
                        edge_from == from.identifier.0
                            && edge_to == to.identifier.0
                            && (0..DIMENSIONS)
                                .all(|d| from.cost.values[d] + weight[d] == to.cost.values[d])
                    }),
                    "backtracked step {from:?} -> {to:?} is not an edge"
                );
            }
        }
    }
}

const ALL_KEY_MODES: [KeyMode; 4] = [
    KeyMode::Sum,
    KeyMode::FirstThenSum,
    KeyMode::Constant,
    KeyMode::NegatedSum,
];

#[test]
fn random_dags_without_targets_match_brute_force() {
    let mut random = Random(1);
    for case in 0..500 {
        let graph = random_graph(&mut random, false);
        let expected = all_path_costs(&graph);
        for key_mode in ALL_KEY_MODES {
            let dijkstra = search(&graph, key_mode);
            for (vertex, expected) in expected.iter().enumerate() {
                assert_eq!(
                    found_costs(&dijkstra, vertex),
                    pareto_minima(expected),
                    "case {case}, key mode {key_mode:?}, vertex {vertex}, graph {graph:?}"
                );
            }
            check_backtracking(&dijkstra, &graph);
        }
    }
}

#[test]
fn random_dags_are_label_setting_with_monotone_linear_extension_key() {
    let mut random = Random(2);
    for case in 0..500 {
        let graph = random_graph(&mut random, false);
        for key_mode in [KeyMode::Sum, KeyMode::FirstThenSum] {
            let dijkstra = search(&graph, key_mode);
            let closed = dijkstra.context().closed.borrow();

            // Closed in increasing order of keys.
            assert!(
                closed
                    .windows(2)
                    .all(|pair| pair[0].cost.key() <= pair[1].cost.key()),
                "case {case}, key mode {key_mode:?}"
            );

            // No closed node is pruned later, i.e. all closed nodes are in the final fronts.
            for node in closed.iter() {
                assert!(
                    found_costs(&dijkstra, node.identifier.0).contains(&node.cost.values),
                    "case {case}, key mode {key_mode:?}: closed node {node:?} was pruned later"
                );
            }

            // Each label is closed at most once.
            assert_eq!(
                closed.len(),
                (0..graph.vertex_count)
                    .map(|vertex| found_costs(&dijkstra, vertex).len())
                    .sum::<usize>(),
                "case {case}, key mode {key_mode:?}"
            );
        }
    }
}

#[test]
fn random_dags_with_targets_match_brute_force() {
    let mut random = Random(3);
    let mut cases_with_targets = 0;
    for case in 0..1000 {
        let graph = random_graph(&mut random, true);
        cases_with_targets += usize::from(graph.targets.contains(&true));
        let path_costs = all_path_costs(&graph);
        let target_costs: Vec<_> = (0..graph.vertex_count)
            .filter(|&vertex| graph.targets[vertex])
            .flat_map(|vertex| path_costs[vertex].iter().copied())
            .collect();
        let target_minima = pareto_minima(&target_costs);

        for key_mode in ALL_KEY_MODES {
            let dijkstra = search(&graph, key_mode);
            let message = format!("case {case}, key mode {key_mode:?}, graph {graph:?}");

            // The found target costs are exactly the Pareto minima of all target costs.
            let found_target_costs: Vec<_> = (0..graph.vertex_count)
                .filter(|&vertex| graph.targets[vertex])
                .flat_map(|vertex| found_costs(&dijkstra, vertex))
                .collect();
            assert_eq!(
                pareto_minima(&found_target_costs),
                target_minima,
                "{message}"
            );
            assert_eq!(found_target_costs.len(), target_minima.len(), "{message}");

            for (vertex, path_costs) in path_costs.iter().enumerate() {
                let minima = pareto_minima(path_costs);
                let found = found_costs(&dijkstra, vertex);

                // Only Pareto minima are found.
                for cost in &found {
                    assert!(minima.contains(cost), "{message}, vertex {vertex}");
                }

                // All Pareto minima that are not dominated by a target cost are found.
                for cost in &minima {
                    if !target_minima.iter().any(|target| dominates(target, cost)) {
                        assert!(found.contains(cost), "{message}, vertex {vertex}");
                    }
                }
            }

            check_backtracking(&dijkstra, &graph);
        }
    }
    assert!(cases_with_targets > 100);
}

#[test]
fn search_until_stops_at_the_first_closed_node_of_a_vertex() {
    let mut random = Random(4);
    for case in 0..300 {
        let graph = random_graph(&mut random, false);
        let last = graph.vertex_count - 1;
        let minima = pareto_minima(&all_path_costs(&graph)[last]);

        let mut dijkstra = Search::new(Context {
            graph: graph.clone(),
            key_mode: KeyMode::Sum,
            closed: RefCell::new(Vec::new()),
        });
        let mut stopped_at = None;
        dijkstra.search_until(|_, node| {
            let stop = node.identifier.0 == last;
            if stop {
                stopped_at = Some(*node);
            }
            stop
        });

        match stopped_at {
            None => assert!(minima.is_empty(), "case {case}"),
            Some(node) => {
                // The first closed node at a vertex has the smallest key.
                let min_sum = minima.iter().map(|cost| cost.iter().sum::<u32>()).min();
                assert_eq!(
                    Some(node.cost.values.iter().sum::<u32>()),
                    min_sum,
                    "case {case}"
                );
                // The node was not expanded.
                assert!(
                    !dijkstra
                        .context()
                        .closed
                        .borrow()
                        .iter()
                        .any(|closed| closed.identifier.0 == last),
                    "case {case}"
                );
            }
        }
    }
}

#[test]
fn reset_reuses_the_prune_list() {
    let mut random = Random(5);
    let graphs: Vec<_> = (0..50).map(|_| random_graph(&mut random, true)).collect();
    let mut dijkstra = Search::new(Context {
        graph: graphs[0].clone(),
        key_mode: KeyMode::Sum,
        closed: RefCell::new(Vec::new()),
    });

    for graph in &graphs {
        dijkstra.reset(|context| {
            context.graph = graph.clone();
            context.closed.borrow_mut().clear();
        });
        dijkstra.search();

        let fresh = search(graph, KeyMode::Sum);
        for vertex in 0..graph.vertex_count {
            assert_eq!(
                found_costs(&dijkstra, vertex),
                found_costs(&fresh, vertex),
                "vertex {vertex}"
            );
        }
        assert_eq!(dijkstra.prune_list().len(), fresh.prune_list().len());
    }
}

#[test]
fn equal_costs_keep_the_first_node() {
    let mut list = ParetoPruneList::<Node>::default();
    let node = |vertex, values| Node {
        identifier: Identifier(vertex),
        cost: Cost {
            values,
            key_mode: KeyMode::Sum,
        },
    };
    let insert = |list: &mut ParetoPruneList<Node>, node| {
        list.insert(NodeWithOptionalPredecessorAndIsTarget {
            node,
            predecessor_index: None,
            is_target: false,
        })
    };

    assert!(list.is_empty());
    assert_eq!(insert(&mut list, node(1, [1, 2, 3])), Some(0));
    assert_eq!(insert(&mut list, node(1, [1, 2, 3])), None);
    assert_eq!(insert(&mut list, node(1, [2, 2, 3])), None);
    assert_eq!(insert(&mut list, node(1, [3, 1, 3])), Some(1));
    // Dominates both previous nodes.
    assert_eq!(insert(&mut list, node(1, [1, 1, 1])), Some(2));
    assert_eq!(insert(&mut list, node(2, [5, 5, 5])), Some(3));

    assert_eq!(list.len(), 4);
    assert_eq!(list.identifier_count(), 2);
    let mut sizes: Vec<_> = list.iter_front_sizes().collect();
    sizes.sort();
    assert_eq!(sizes, [1, 1]);

    // Pruned nodes are skipped by `next`, in key order.
    let mut closed = Vec::new();
    while let Some(IndexedNode { node, index }) = list.next() {
        closed.push((node.identifier.0, index));
    }
    assert_eq!(closed, [(1, 2), (2, 3)]);
}

/// Component-wise domination of the first `dimensions` components only.
///
/// A domination relation with a parameter that is not stored in the costs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PrefixDomination {
    dimensions: usize,
}

impl Default for PrefixDomination {
    fn default() -> Self {
        Self {
            dimensions: DIMENSIONS,
        }
    }
}

impl DominationRelation<Cost> for PrefixDomination {
    fn dominates(&self, a: &Cost, b: &Cost) -> bool {
        dominates_prefix(&a.values, &b.values, self.dimensions)
    }
}

fn dominates_prefix(a: &[u32; DIMENSIONS], b: &[u32; DIMENSIONS], dimensions: usize) -> bool {
    a[..dimensions]
        .iter()
        .zip(&b[..dimensions])
        .all(|(a, b)| a <= b)
}

type PrefixSearch = MulticriteriaDijkstra<ParetoPruneList<Node, PrefixDomination>, Context>;

#[test]
fn random_dags_with_custom_domination_relation() {
    let mut random = Random(6);
    for case in 0..300 {
        let graph = random_graph(&mut random, false);
        let path_costs = all_path_costs(&graph);
        for dimensions in 1..=DIMENSIONS {
            for key_mode in ALL_KEY_MODES {
                let domination = PrefixDomination { dimensions };
                let mut dijkstra = PrefixSearch::with_prune_list(
                    Context {
                        graph: graph.clone(),
                        key_mode,
                        closed: RefCell::new(Vec::new()),
                    },
                    ParetoPruneList::with_domination(domination),
                );
                dijkstra.search();
                assert_eq!(dijkstra.prune_list().domination(), &domination);
                let message = format!(
                    "case {case}, dimensions {dimensions}, key mode {key_mode:?}, graph {graph:?}"
                );

                for (vertex, path_costs) in path_costs.iter().enumerate() {
                    let found: Vec<_> = dijkstra
                        .iter_costs(&Identifier(vertex))
                        .map(|cost| cost.values)
                        .collect();

                    // The found costs are costs of paths.
                    for cost in &found {
                        assert!(path_costs.contains(cost), "{message}, vertex {vertex}");
                    }
                    // The found costs are pairwise non-dominated.
                    for (i, a) in found.iter().enumerate() {
                        for (j, b) in found.iter().enumerate() {
                            assert!(
                                i == j || !dominates_prefix(a, b, dimensions),
                                "{message}, vertex {vertex}"
                            );
                        }
                    }
                    // Every path cost is dominated by a found cost.
                    for cost in path_costs {
                        assert!(
                            found
                                .iter()
                                .any(|found| dominates_prefix(found, cost, dimensions)),
                            "{message}, vertex {vertex}"
                        );
                    }
                    // With all dimensions, this is the default relation.
                    if dimensions == DIMENSIONS {
                        let mut found = found;
                        found.sort();
                        assert_eq!(
                            found,
                            pareto_minima(path_costs),
                            "{message}, vertex {vertex}"
                        );
                    }
                }
            }
        }
    }
}
