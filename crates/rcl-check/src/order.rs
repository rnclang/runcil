//! Dependency order for names of a declaration group. Use explicit stacks
//! so that a long chain of names needs no extra call stack.

use std::collections::BTreeSet;

pub(super) struct Order {
    /// Each acyclic entry, after its dependencies. Prefer earlier entries
    /// in the source whenever several of them can be evaluated.
    pub ready: Vec<usize>,
    /// The first entry in source order of each cyclic component.
    pub cycles: Vec<usize>,
    /// Equal for two declarations exactly when they reach each other.
    pub component: Vec<usize>,
}

pub(super) fn order(reads: &[Vec<usize>]) -> Order {
    let n = reads.len();
    let mut readers = vec![Vec::new(); n];
    for (i, deps) in reads.iter().enumerate() {
        for &j in deps {
            readers[j].push(i);
        }
    }

    // Visit the reverse graph in decreasing order of finish time in the
    // original graph. Each walk then finds one strongly connected component.
    let mut seen = vec![false; n];
    let mut finish = Vec::with_capacity(n);
    let mut stack = Vec::new();
    for root in 0..n {
        stack.push((root, false));
        while let Some((i, leaving)) = stack.pop() {
            if leaving {
                finish.push(i);
            } else if !std::mem::replace(&mut seen[i], true) {
                stack.push((i, true));
                stack.extend(reads[i].iter().map(|&j| (j, false)));
            }
        }
    }
    let mut cyclic = vec![false; n];
    let mut cycles = Vec::new();
    let mut groups = vec![0; n];
    let mut component = Vec::new();
    let mut todo = Vec::new();
    for &root in finish.iter().rev() {
        if !seen[root] {
            continue;
        }
        component.clear();
        todo.push(root);
        while let Some(i) = todo.pop() {
            if std::mem::replace(&mut seen[i], false) {
                component.push(i);
                groups[i] = root;
                todo.extend(&readers[i]);
            }
        }
        if component.len() > 1 || reads[root].contains(&root) {
            cycles.push(
                *component
                    .iter()
                    .min()
                    .expect("a component contains its root"),
            );
            for &i in &component {
                cyclic[i] = true;
            }
        }
    }
    cycles.sort_unstable();

    // Cycles already have a diagnostic. Check the surrounding declarations
    // too, without waiting forever for a member of the cycle.
    let mut remaining: Vec<usize> = reads
        .iter()
        .map(|deps| deps.iter().filter(|&&d| !cyclic[d]).count())
        .collect();
    let mut next: BTreeSet<_> = (0..n)
        .filter(|&i| !cyclic[i] && remaining[i] == 0)
        .collect();
    let mut ready = Vec::new();
    while let Some(i) = next.pop_first() {
        ready.push(i);
        for &r in &readers[i] {
            remaining[r] -= 1;
            if !cyclic[r] && remaining[r] == 0 {
                next.insert(r);
            }
        }
    }
    Order {
        ready,
        cycles,
        component: groups,
    }
}

#[cfg(test)]
mod tests {
    use super::order;

    #[test]
    fn report_one_name_per_cycle_and_choose_the_first_ready_entry() {
        let o = order(&[
            vec![1, 1],
            vec![2],
            vec![],
            vec![],
            vec![5],
            vec![4],
            vec![6],
            vec![6],
        ]);
        assert_eq!(o.ready, [2, 1, 0, 3, 7]);
        assert_eq!(o.cycles, [4, 6]);
    }

    #[test]
    fn a_long_chain_uses_no_recursion() {
        let mut deps: Vec<_> = (1..=20000).map(|i| vec![i]).collect();
        deps.push(Vec::new());
        let o = order(&deps);
        assert!(o.cycles.is_empty());
        assert_eq!(o.ready, (0..=20000).rev().collect::<Vec<_>>());
    }
}
