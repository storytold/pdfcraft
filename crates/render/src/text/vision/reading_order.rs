//! D2RO local-global structural decoding from Cui et al., PaddleOCR-VL-1.8,
//! section 2.2.3 (arXiv:2612.04209). The pinned export already reconciles the
//! relative logits with successor evidence, so only structural decoding runs here.

use std::collections::BTreeSet;

use super::{MAX_REGIONS, VisionError, VisionSuccessor};

const MAX_CYCLE_REMOVALS: usize = 4 * MAX_REGIONS;

pub(super) fn decode(queries: &[usize], relative: &[f32], successor: &[f32]) -> Result<(Vec<usize>, Vec<VisionSuccessor>), VisionError> {
    let count = queries.len();
    let mut next = vec![Vec::new(); count];
    let mut votes = vec![0.0; count * count];
    let mut predecessors = vec![0.0; count];
    for (i, &from) in queries.iter().enumerate() {
        for (j, &to) in queries.iter().enumerate().filter(|&(j, _)| i != j) {
            let at = from * MAX_REGIONS + to;
            let order = relative[at];
            let direct = successor[at];
            if !order.is_finite() || !direct.is_finite() {
                return Err(VisionError::Output);
            }
            let vote = sigmoid(order);
            votes[i * count + j] = vote;
            predecessors[j] += vote;
            // Probabilities strictly above 0.5. The logit preserves edge ordering.
            if direct > 0.0 {
                next[i].push((j, direct));
            }
        }
    }
    for removed in 0..=MAX_CYCLE_REMOVALS {
        let Some((from, edge)) = weakest_cycle_edge(&next) else { break };
        if removed == MAX_CYCLE_REMOVALS {
            return Err(VisionError::Output);
        }
        next[from].remove(edge);
    }
    let mut parents = vec![Vec::new(); count];
    for (i, edges) in next.iter().enumerate() {
        for &(j, _) in edges {
            parents[j].push(i);
        }
    }
    let mut assigned = vec![false; count];
    let mut components = Vec::new();
    for root in 0..count {
        if assigned[root] {
            continue;
        }
        assigned[root] = true;
        let mut members = vec![root];
        let mut cursor = 0;
        while let Some(&current) = members.get(cursor) {
            for other in next[current].iter().map(|&(j, _)| j).chain(parents[current].iter().copied()) {
                if !assigned[other] {
                    assigned[other] = true;
                    members.push(other);
                }
            }
            cursor += 1;
        }
        let vote = members.iter().map(|&i| predecessors[i]).sum::<f64>() / members.len() as f64;
        components.push((root, vote, members));
    }
    components.sort_by(|(a, x, _), (b, y, _)| x.total_cmp(y).then(a.cmp(b)));

    let mut order = Vec::with_capacity(count);
    let mut indegree: Vec<_> = parents.iter().map(Vec::len).collect();
    for (_, _, members) in components {
        let mut ready: BTreeSet<_> = members.iter().copied().filter(|&i| indegree[i] == 0).collect();
        let mut score = vec![0.0; count];
        for &i in &ready {
            score[i] = ready.iter().map(|&j| votes[i * count + j]).sum();
        }
        while let Some(pick) = ready.iter().copied().max_by(|&a, &b| score[a].total_cmp(&score[b]).then(b.cmp(&a))) {
            ready.remove(&pick);
            for &i in &ready {
                score[i] -= votes[i * count + pick];
            }
            order.push(pick);
            for &(j, _) in &next[pick] {
                indegree[j] -= 1;
                if indegree[j] == 0 {
                    score[j] = 0.0;
                    for &i in &ready {
                        score[j] += votes[j * count + i];
                        score[i] += votes[i * count + j];
                    }
                    ready.insert(j);
                }
            }
        }
    }
    let mut rank = vec![0; count];
    for (i, &detection) in order.iter().enumerate() {
        rank[detection] = i;
    }
    let mut edges = Vec::new();
    for &i in &order {
        edges.extend(next[i].iter().map(|&(j, logit)| VisionSuccessor { from: rank[i], to: rank[j], probability: sigmoid(logit) as f32 }));
    }
    edges.sort_by_key(|edge| (edge.from, edge.to));
    Ok((order, edges))
}

fn sigmoid(logit: f32) -> f64 {
    1.0 / (1.0 + f64::from(-logit).exp())
}

/// A DFS back edge closes a cycle on the active path. Remove the weakest edge of
/// that cycle and repeat. Visits and exact score ties follow detection order.
fn weakest_cycle_edge(next: &[Vec<(usize, f32)>]) -> Option<(usize, usize)> {
    let mut state = vec![0; next.len()];
    let mut parent = vec![(0, 0); next.len()];
    for start in 0..next.len() {
        if state[start] != 0 {
            continue;
        }
        state[start] = 1;
        let mut stack = vec![(start, 0)];
        while let Some((from, edge)) = stack.last_mut() {
            let Some(&(to, weight)) = next[*from].get(*edge) else {
                state[*from] = 2;
                stack.pop();
                continue;
            };
            let current = (*from, *edge);
            *edge += 1;
            match state[to] {
                0 => {
                    state[to] = 1;
                    parent[to] = current;
                    stack.push((to, 0));
                }
                1 => {
                    let mut weakest = current;
                    let mut low = weight;
                    let mut node = current.0;
                    while node != to {
                        let (p, e) = parent[node];
                        let candidate = next[p][e].1;
                        if candidate < low || (candidate == low && (p, e) < weakest) {
                            weakest = (p, e);
                            low = candidate;
                        }
                        node = p;
                    }
                    return Some(weakest);
                }
                _ => {}
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_query_indices_removes_the_weakest_cycle_edge_and_orders_components() -> Result<(), VisionError> {
        let ids = [7, 42, 3, 5];
        let mut relative = vec![0.0; MAX_REGIONS * MAX_REGIONS];
        let mut successor = vec![-10.0; relative.len()];
        let at = |i, j| i * MAX_REGIONS + j;
        for a in [7, 42, 3] {
            relative[at(a, 5)] = 6.0;
            relative[at(5, a)] = -6.0;
        }
        successor[at(42, 3)] = 4.0;
        successor[at(3, 7)] = 3.0;
        successor[at(7, 42)] = 1.0;
        let (order, edges) = decode(&ids, &relative, &successor)?;
        assert_eq!(order, [1, 2, 0, 3]);
        assert_eq!(edges.iter().map(|edge| (edge.from, edge.to)).collect::<Vec<_>>(), [(0, 1), (1, 2)]);
        successor[at(3, 7)] = f32::NAN;
        assert!(matches!(decode(&ids, &relative, &successor), Err(VisionError::Output)));
        Ok(())
    }
}
