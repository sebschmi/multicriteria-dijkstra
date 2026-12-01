//! A prune list for an arbitrary domination relation, with label-setting order of the open nodes.
//!
//! See [`ParetoPruneList`].

use std::{cmp::Reverse, collections::BinaryHeap, hash::Hash};

use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::{
    node::{
        CostDomination, DominationRelation, MulticriteriaDijkstraCost, MulticriteriaDijkstraNode,
    },
    prune_list::{
        IndexedNode, MulticriteriaDijkstraPruneList, NodeWithIsTarget, NodeWithOptionalPredecessor,
        NodeWithOptionalPredecessorAndIsTarget,
    },
};

#[cfg(test)]
mod tests;

/// A cost with a total order key that is compatible with its domination relation.
///
/// The [`ParetoPruneList`] returns open nodes in increasing order of their keys.
///
/// # Requirements
///
/// * **Linear extension (required for good performance):** if `a` dominates `b` but `b` does not dominate `a`,
///   then `a.key() < b.key()`.
///   For example, for component-wise domination of non-negative vectors, the sum of the components is such a key,
///   and so is `(first component, sum of the components)`.
/// * **Monotonicity (required for good performance):** the key of a successor is at least the key of its predecessor.
///
/// If both hold, then the search is *label-setting*, like Dijkstra's algorithm:
/// a node that is returned by [`next`](MulticriteriaDijkstraPruneList::next) is never dominated by a node that is inserted later.
/// Hence, no node gets expanded that is pruned afterwards.
///
/// Here, "dominates" refers to the domination relation of the [`ParetoPruneList`],
/// which is [`MulticriteriaDijkstraCost::dominates`] by default, see [`DominationRelation`].
///
/// The [`ParetoPruneList`] stays correct if the key does not fulfil these requirements,
/// but then it may expand nodes that get pruned later (it becomes *label-correcting*).
pub trait ParetoCost: MulticriteriaDijkstraCost {
    /// The key by which the open nodes are ordered.
    type Key: Ord + Copy;

    /// Returns the key of this cost.
    fn key(&self) -> Self::Key;
}

type Index = usize;

/// The number of entries of a Pareto front that are stored without allocating.
const INLINE_FRONT_ENTRIES: usize = 4;

/// A prune list for an arbitrary domination relation.
///
/// Unlike a prune list specialised to two criteria, this does not require the costs to be totally ordered in each criterion.
/// It only uses the domination relation and the [`ParetoCost::key`].
///
/// The domination relation is given by the type parameter `Domination`.
/// By default, this is [`CostDomination`], which uses [`MulticriteriaDijkstraCost::dominates`].
/// A relation that depends on additional data (e.g. on parameters of the search that are the same for all nodes)
/// can be passed with [`with_domination`](Self::with_domination).
/// Then the prune list can be given to [`MulticriteriaDijkstra::with_prune_list`](crate::MulticriteriaDijkstra::with_prune_list).
///
/// The domination relation is kept by [`clear`](MulticriteriaDijkstraPruneList::clear).
/// [`Default`] creates the prune list with the default value of the relation.
/// Since [`MulticriteriaDijkstraPruneList`] requires [`Default`], the relation must implement [`Default`] as well,
/// even if the prune list is always created with [`with_domination`](Self::with_domination).
///
/// * Each identifier stores its Pareto front of pairwise non-dominated nodes in a small vector.
///   Domination checks scan the front linearly, so this is suitable for small fronts.
///   The costs are stored in the front, so that a scan does not access the nodes.
/// * Target nodes are kept in a global front.
///   Pruning of nodes dominated by targets is done lazily:
///   a node is considered pruned if it is dominated by a target node other than itself.
/// * Open nodes are kept in a binary heap ordered by [`ParetoCost::key`] and then by insertion order,
///   with lazy deletion of pruned nodes.
///   If the key is a monotone linear extension of the domination relation, the search is label-setting, see [`ParetoCost`].
/// * All inserted nodes are kept for backtracking, including pruned ones,
///   since they may be predecessors of non-pruned nodes.
/// * [`clear`](MulticriteriaDijkstraPruneList::clear) keeps the memory of all buffers for reuse,
///   including the entry vectors of the fronts of all identifiers.
pub struct ParetoPruneList<Node: MulticriteriaDijkstraNode, Domination = CostDomination>
where
    Node::Cost: ParetoCost,
{
    nodes: Vec<StoredNode<Node>>,
    fronts: FxHashMap<Node::Identifier, ParetoFront<Node::Cost>>,
    /// Empty fronts of cleared identifiers, kept to reuse their memory.
    spare_fronts: Vec<ParetoFront<Node::Cost>>,
    targets: ParetoFront<Node::Cost>,
    open: BinaryHeap<Reverse<(<Node::Cost as ParetoCost>::Key, Index)>>,
    domination: Domination,
}

struct StoredNode<Node> {
    node: Node,
    predecessor_index: Option<Index>,
    /// True if the node was removed from the Pareto front of its identifier.
    ///
    /// Domination by targets is not tracked by this flag, but evaluated lazily.
    pruned: bool,
}

/// A set of pairwise non-dominated costs.
///
/// If two costs dominate each other, only the one that was inserted first is kept.
struct ParetoFront<Cost> {
    entries: SmallVec<[FrontEntry<Cost>; INLINE_FRONT_ENTRIES]>,
}

struct FrontEntry<Cost> {
    cost: Cost,
    index: Index,
}

impl<Cost> ParetoFront<Cost> {
    fn new() -> Self {
        Self {
            entries: SmallVec::new(),
        }
    }

    fn is_dominated(&self, cost: &Cost, domination: &impl DominationRelation<Cost>) -> bool {
        self.entries
            .iter()
            .any(|entry| domination.dominates(&entry.cost, cost))
    }

    /// Returns true if the given cost is dominated by an entry with a different index.
    fn is_dominated_by_other(
        &self,
        cost: &Cost,
        index: Index,
        domination: &impl DominationRelation<Cost>,
    ) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.index != index && domination.dominates(&entry.cost, cost))
    }

    /// Inserts the given cost and removes all entries dominated by it.
    /// Calls `on_removed` with the index of each removed entry.
    ///
    /// The cost must not be dominated by any entry.
    fn insert(
        &mut self,
        cost: Cost,
        index: Index,
        domination: &impl DominationRelation<Cost>,
        mut on_removed: impl FnMut(Index),
    ) {
        debug_assert!(!self.is_dominated(&cost, domination));

        self.entries.retain(|entry| {
            let dominated = domination.dominates(&cost, &entry.cost);
            if dominated {
                on_removed(entry.index);
            }
            !dominated
        });
        self.entries.push(FrontEntry { cost, index });
    }

    fn iter(&self) -> impl Iterator<Item = &FrontEntry<Cost>> {
        self.entries.iter()
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

impl<Node: MulticriteriaDijkstraNode, Domination> ParetoPruneList<Node, Domination>
where
    Node::Cost: ParetoCost,
{
    /// Creates an empty prune list with the given domination relation.
    pub fn with_domination(domination: Domination) -> Self {
        Self {
            nodes: Vec::new(),
            fronts: FxHashMap::default(),
            spare_fronts: Vec::new(),
            targets: ParetoFront {
                entries: SmallVec::new(),
            },
            open: BinaryHeap::new(),
            domination,
        }
    }

    /// Returns the domination relation.
    pub fn domination(&self) -> &Domination {
        &self.domination
    }

    /// Returns the number of nodes that were inserted, including nodes that were pruned later.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns true if no node was inserted since the last [`clear`](MulticriteriaDijkstraPruneList::clear).
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Returns the number of identifiers that have a Pareto front.
    pub fn identifier_count(&self) -> usize {
        self.fronts.len()
    }

    /// Iterate over the sizes of the Pareto fronts of all identifiers.
    ///
    /// The sizes include nodes that are dominated by a target node, since target domination is evaluated lazily.
    pub fn iter_front_sizes(&self) -> impl Iterator<Item = usize> {
        self.fronts.values().map(ParetoFront::len)
    }
}

impl<Node: MulticriteriaDijkstraNode, Domination: DominationRelation<Node::Cost>>
    ParetoPruneList<Node, Domination>
where
    Node::Cost: ParetoCost + Clone,
{
    /// Returns true if the given cost of the node with the given index is dominated by a target node other than itself.
    fn is_dominated_by_target(&self, cost: &Node::Cost, index: Index) -> bool {
        self.targets
            .is_dominated_by_other(cost, index, &self.domination)
    }

    /// Iterate over the Pareto fronts of all identifiers.
    ///
    /// The nodes of each front are in insertion order.
    /// Nodes dominated by a target node other than themselves are skipped.
    pub fn iter_fronts(
        &self,
    ) -> impl Iterator<Item = (&Node::Identifier, impl Iterator<Item = &Node>)> {
        self.fronts.iter().map(|(identifier, front)| {
            (
                identifier,
                front
                    .iter()
                    .filter(|entry| !self.is_dominated_by_target(&entry.cost, entry.index))
                    .map(|entry| &self.nodes[entry.index].node),
            )
        })
    }
}

impl<Node: MulticriteriaDijkstraNode, Domination: DominationRelation<Node::Cost>>
    ParetoPruneList<Node, Domination>
where
    Node::Cost: ParetoCost + Clone,
    Node::Identifier: Hash + Clone,
{
    /// See [`MulticriteriaDijkstraPruneList::insert`].
    ///
    /// This does not require the domination relation to implement [`Default`].
    #[inline]
    fn insert_node(
        &mut self,
        NodeWithOptionalPredecessorAndIsTarget {
            node,
            predecessor_index,
            is_target,
        }: NodeWithOptionalPredecessorAndIsTarget<Node, Index>,
    ) -> Option<Index> {
        let cost = node.cost();

        // Check if node is dominated.
        if self.targets.is_dominated(cost, &self.domination)
            || self
                .fronts
                .get(node.identifier())
                .is_some_and(|front| front.is_dominated(cost, &self.domination))
        {
            return None;
        }

        let index = self.nodes.len();

        // Insert into the front of the identifier, pruning what it dominates.
        let nodes = &mut self.nodes;
        let spare_fronts = &mut self.spare_fronts;
        self.fronts
            .entry(node.identifier().clone())
            .or_insert_with(|| spare_fronts.pop().unwrap_or_else(ParetoFront::new))
            .insert(cost.clone(), index, &self.domination, |removed| {
                nodes[removed].pruned = true;
            });

        // Open nodes at other identifiers that are dominated by a target are pruned lazily.
        // Targets dominated by the new target are removed from the target front,
        // but their nodes stay in the fronts of their identifiers.
        if is_target {
            self.targets
                .insert(cost.clone(), index, &self.domination, |_| {});
        }

        self.open.push(Reverse((cost.key(), index)));
        self.nodes.push(StoredNode {
            node,
            predecessor_index,
            pruned: false,
        });

        Some(index)
    }
}

impl<Node: MulticriteriaDijkstraNode, Domination: DominationRelation<Node::Cost> + Default>
    MulticriteriaDijkstraPruneList for ParetoPruneList<Node, Domination>
where
    Node::Cost: ParetoCost + Clone,
    Node::Identifier: Hash + Clone,
{
    type Node = Node;

    type Index = Index;

    fn insert(
        &mut self,
        node: NodeWithOptionalPredecessorAndIsTarget<Self::Node, Self::Index>,
    ) -> Option<Self::Index> {
        self.insert_node(node)
    }

    fn next(&mut self) -> Option<IndexedNode<&Self::Node, Self::Index>> {
        while let Some(Reverse((_, index))) = self.open.pop() {
            let stored = &self.nodes[index];
            if stored.pruned || self.is_dominated_by_target(stored.node.cost(), index) {
                continue;
            }

            return Some(IndexedNode {
                node: &self.nodes[index].node,
                index,
            });
        }

        None
    }

    fn get(
        &self,
        index: Self::Index,
    ) -> Option<NodeWithOptionalPredecessor<&Self::Node, Self::Index>> {
        // Pruned nodes are returned as well, since they may be predecessors of non-pruned nodes.
        self.nodes
            .get(index)
            .map(|node| NodeWithOptionalPredecessor {
                node: &node.node,
                predecessor_index: node.predecessor_index,
            })
    }

    fn iter_nodes_with_predecessor_at_identifier<'this, 'identifier>(
        &'this self,
        identifier: &'identifier <Self::Node as MulticriteriaDijkstraNode>::Identifier,
    ) -> impl use<'this, Node, Domination>
    + Iterator<Item = NodeWithOptionalPredecessor<&'this Self::Node, Self::Index>>
    where
        Self::Node: 'this,
    {
        self.fronts
            .get(identifier)
            .into_iter()
            .flat_map(ParetoFront::iter)
            .filter(|entry| !self.is_dominated_by_target(&entry.cost, entry.index))
            .map(|entry| {
                let node = &self.nodes[entry.index];
                NodeWithOptionalPredecessor {
                    node: &node.node,
                    predecessor_index: node.predecessor_index,
                }
            })
    }

    fn clear(&mut self) {
        self.nodes.clear();
        self.spare_fronts
            .extend(self.fronts.drain().map(|(_, mut front)| {
                front.clear();
                front
            }));
        self.targets.clear();
        self.open.clear();
    }

    fn supports_backtracking(&self) -> bool {
        true
    }
}

impl<Node: MulticriteriaDijkstraNode, Domination: Default> Default
    for ParetoPruneList<Node, Domination>
where
    Node::Cost: ParetoCost,
{
    fn default() -> Self {
        Self::with_domination(Domination::default())
    }
}

impl<Node: MulticriteriaDijkstraNode, Domination: DominationRelation<Node::Cost>>
    Extend<NodeWithOptionalPredecessorAndIsTarget<Node, Index>>
    for ParetoPruneList<Node, Domination>
where
    Node::Cost: ParetoCost + Clone,
    Node::Identifier: Hash + Clone,
{
    fn extend<T: IntoIterator<Item = NodeWithOptionalPredecessorAndIsTarget<Node, Index>>>(
        &mut self,
        iter: T,
    ) {
        for node in iter {
            self.insert_node(node);
        }
    }
}

impl<Node: MulticriteriaDijkstraNode, Domination: DominationRelation<Node::Cost>>
    Extend<NodeWithIsTarget<Node>> for ParetoPruneList<Node, Domination>
where
    Node::Cost: ParetoCost + Clone,
    Node::Identifier: Hash + Clone,
{
    fn extend<T: IntoIterator<Item = NodeWithIsTarget<Node>>>(&mut self, iter: T) {
        for NodeWithIsTarget { node, is_target } in iter {
            self.insert_node(NodeWithOptionalPredecessorAndIsTarget {
                node,
                predecessor_index: None,
                is_target,
            });
        }
    }
}
