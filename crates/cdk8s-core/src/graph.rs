//! Stable topological ordering of objects.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Orders `0..len` so that for every `(dependent, dependency)` edge the
/// dependency comes first. Among nodes that are ready at the same time, the
/// lowest index wins, so without edges the order is insertion order.
///
/// On a cycle, returns the indices that could not be ordered, ascending.
pub(crate) fn stable_toposort(len: usize, edges: &[(usize, usize)]) -> Result<Vec<usize>, Vec<usize>> {
    let mut dependents = vec![Vec::new(); len];
    let mut pending = vec![0usize; len];
    for &(dependent, dependency) in edges {
        dependents[dependency].push(dependent);
        pending[dependent] += 1;
    }

    let mut ready: BinaryHeap<Reverse<usize>> = (0..len).filter(|&i| pending[i] == 0).map(Reverse).collect();
    let mut order = Vec::with_capacity(len);
    while let Some(Reverse(node)) = ready.pop() {
        order.push(node);
        for &dependent in &dependents[node] {
            pending[dependent] -= 1;
            if pending[dependent] == 0 {
                ready.push(Reverse(dependent));
            }
        }
    }

    if order.len() == len { Ok(order) } else { Err((0..len).filter(|&i| pending[i] > 0).collect()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_edges_keeps_insertion_order() {
        assert_eq!(stable_toposort(4, &[]), Ok(vec![0, 1, 2, 3]));
    }

    #[test]
    fn dependency_moves_before_dependent() {
        // 0 depends on 2.
        assert_eq!(stable_toposort(3, &[(0, 2)]), Ok(vec![1, 2, 0]));
    }

    #[test]
    fn chain_and_duplicate_edges() {
        let edges = [(0, 1), (1, 2), (0, 1)];
        assert_eq!(stable_toposort(3, &edges), Ok(vec![2, 1, 0]));
    }

    #[test]
    fn cycle_is_reported() {
        let edges = [(0, 1), (1, 2), (2, 1)];
        assert_eq!(stable_toposort(4, &edges), Err(vec![0, 1, 2]));
    }
}
