//! Which component goes to which crate. Components follow each other in
//! dependency order, so an edge always points to a smaller index.
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub struct Graph {
    pub names: Vec<String>,
    pub size: Vec<usize>,
    pub deps: Vec<BTreeSet<usize>>,
}

type Groups = BTreeMap<usize, BTreeSet<usize>>;

fn edges(g: &Graph, of: &[usize]) -> HashMap<usize, BTreeSet<usize>> {
    let mut e: HashMap<usize, BTreeSet<usize>> = of.iter().map(|x| (*x, BTreeSet::new())).collect();
    for (i, deps) in g.deps.iter().enumerate() {
        for d in deps {
            if of[*d] != of[i] {
                e.get_mut(&of[i]).unwrap().insert(of[*d]);
            }
        }
    }
    e
}

/// Groups in dependency order, or nothing if they need each other in a ring.
pub fn ordered(g: &Graph, of: &[usize]) -> Option<Vec<(usize, BTreeSet<usize>)>> {
    let mut left: BTreeMap<_, _> = edges(g, of).into_iter().collect();
    let mut done = BTreeSet::new();
    let mut out = Vec::new();
    while !left.is_empty() {
        let next = *left.iter().find(|(_, d)| d.is_subset(&done))?.0;
        out.push((next, left.remove(&next).unwrap()));
        done.insert(next);
    }
    Some(out)
}

fn reach(from: usize, e: &HashMap<usize, BTreeSet<usize>>) -> BTreeSet<usize> {
    let (mut seen, mut todo) = (BTreeSet::new(), vec![from]);
    while let Some(x) = todo.pop() {
        for y in &e[&x] {
            if seen.insert(*y) {
                todo.push(*y);
            }
        }
    }
    seen
}

/// Merge small components until `count` crates are left. The price of a merge
/// is the code that will be compiled in vain after an edit.
pub fn make(g: &Graph, count: usize, limit: usize) -> Vec<usize> {
    let mut of: Vec<usize> = (0..g.names.len()).collect();
    loop {
        let mut groups = Groups::new();
        for (i, x) in of.iter().enumerate() {
            groups.entry(*x).or_default().insert(i);
        }
        if groups.len() <= count {
            return of;
        }
        let size: HashMap<usize, usize> =
            groups.iter().map(|(k, v)| (*k, v.iter().map(|i| g.size[*i]).sum())).collect();
        let down = edges(g, &of);
        let mut up: HashMap<usize, BTreeSet<usize>> = size.keys().map(|k| (*k, BTreeSet::new())).collect();
        for (k, v) in &down {
            for d in v {
                up.get_mut(d).unwrap().insert(*k);
            }
        }
        let below: HashMap<_, _> = size.keys().map(|k| (*k, reach(*k, &down))).collect();
        let above: HashMap<_, _> = size.keys().map(|k| (*k, reach(*k, &up))).collect();
        let weight = |s: &BTreeSet<usize>| s.iter().map(|x| size[x]).sum::<usize>() as f64;
        let mut best: Option<(f64, usize, usize)> = None;
        let mut small: Vec<usize> = size.keys().copied().collect();
        small.sort_by_key(|k| (size[k], *k));
        for a in small.iter().take(12) {
            for b in &small {
                if a == b || size[a] + size[b] > limit {
                    continue;
                }
                // a crate between the two would close a ring
                if above[a].intersection(&below[b]).next().is_some()
                    || above[b].intersection(&below[a]).next().is_some()
                {
                    continue;
                }
                let (sa, sb) = (size[a] as f64, size[b] as f64);
                let mut joint = &above[a] | &above[b];
                joint.extend([*a, *b]);
                let before = sa * (sa + weight(&above[a])) + sb * (sb + weight(&above[b]));
                let price = (sa + sb) * weight(&joint) - before;
                if best.is_none_or(|x| (price, *a, *b) < x) {
                    best = Some((price, *a, *b));
                }
            }
        }
        let Some((_, a, b)) = best else { return of };
        for x in &mut of {
            if *x == a {
                *x = b;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_merge_never_closes_a_ring() {
        // 0 <- 1 <- 2, and 3 stands alone
        let g = Graph {
            names: ["a", "b", "c", "d"].map(String::from).to_vec(),
            size: vec![1, 100, 1, 1],
            deps: vec![[].into(), [0].into(), [1].into(), [].into()],
        };
        for count in 1..4 {
            assert!(ordered(&g, &make(&g, count, 1000)).is_some());
        }
        assert!(ordered(&g, &[0, 1, 0, 3]).is_none());
    }
}
