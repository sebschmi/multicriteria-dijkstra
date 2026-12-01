/// A node in the multicriteria Dijkstra algorithm.
///
/// The domination relation is specified by the domination relation of the cost.
/// It is reflexive and transitive, but not antisymmetric.
/// Specifically, two equal nodes must dominate each other.
pub trait MulticriteriaDijkstraNode: Clone {
    /// The identifier of the node.
    ///
    /// The identifier of the node specifies which graph node this node is at.
    /// Due to the nature of the multicriteria search, multiple Dijkstra nodes can exist for the same graph node.
    type Identifier: MulticriteriaDijkstraIdentifier;

    /// The cost of the node.
    ///
    /// This can have multiple dimensions.
    type Cost: MulticriteriaDijkstraCost;

    /// Returns the identifier of this node.
    fn identifier(&self) -> &Self::Identifier;

    /// Returns the cost of this node.
    fn cost(&self) -> &Self::Cost;

    /// Returns true if this node dominates the other node, based on the node costs.
    fn dominates(&self, other: &Self) -> bool {
        self.cost().dominates(other.cost())
    }
}

pub trait MulticriteriaDijkstraIdentifier: Eq {}

pub trait MulticriteriaDijkstraCost {
    /// Returns true if this cost dominates the other cost.
    /// It is reflexive and transitive, but not antisymmetric.
    /// Specifically, two equal nodes must dominate each other.
    fn dominates(&self, other: &Self) -> bool;
}

/// A domination relation on costs that may depend on data that is not stored in the costs.
///
/// This allows to keep parameters of the relation that are the same for all costs (e.g. cost parameters of the search)
/// out of the costs, such that they do not need to be stored in every node.
///
/// Like [`MulticriteriaDijkstraCost::dominates`], the relation is reflexive and transitive, but not antisymmetric.
///
/// The default relation [`CostDomination`] forwards to [`MulticriteriaDijkstraCost::dominates`].
pub trait DominationRelation<Cost> {
    /// Returns true if cost `a` dominates cost `b`.
    fn dominates(&self, a: &Cost, b: &Cost) -> bool;
}

/// The domination relation given by [`MulticriteriaDijkstraCost::dominates`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CostDomination;

impl<Cost: MulticriteriaDijkstraCost> DominationRelation<Cost> for CostDomination {
    #[inline]
    fn dominates(&self, a: &Cost, b: &Cost) -> bool {
        a.dominates(b)
    }
}
