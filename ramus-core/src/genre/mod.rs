pub mod mapper;
pub mod markup;
pub mod node;
pub mod parser;

use std::collections::{HashMap, HashSet};

use mapper::GenreMapper;
use node::GenreNode;

/// Narrows each genre's album set to the albums in `allowed`, dropping any
/// genre left with none.
pub fn retain_genre_albums(
    sets: HashMap<String, HashSet<i64>>,
    allowed: &HashSet<i64>,
) -> HashMap<String, HashSet<i64>> {
    sets.into_iter()
        .filter_map(|(name, ids)| {
            let kept: HashSet<i64> = ids.intersection(allowed).copied().collect();
            if kept.is_empty() {
                None
            } else {
                Some((name, kept))
            }
        })
        .collect()
}

/// Number of distinct albums across every genre's set.
pub fn distinct_album_count(sets: &HashMap<String, HashSet<i64>>) -> usize {
    let mut all: HashSet<i64> = HashSet::new();
    for ids in sets.values() {
        all.extend(ids);
    }
    all.len()
}

/// The genre display tree: the mapper's hierarchy when one is loaded, else
/// a flat list of the raw tags sorted case-insensitively.
pub fn display_tree_or_flat(
    mapper: Option<&GenreMapper>,
    sets: &HashMap<String, HashSet<i64>>,
) -> Vec<GenreNode> {
    if let Some(mapper) = mapper {
        return mapper.build_display_tree(sets);
    }
    let mut nodes: Vec<GenreNode> = sets
        .iter()
        .map(|(name, ids)| GenreNode {
            id: name.clone(),
            name: name.clone(),
            short_summary: None,
            children: None,
            album_count: ids.len(),
            deduplicated_total_count: ids.len(),
        })
        .collect();
    nodes.sort_by_key(|n| n.name.to_lowercase());
    nodes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sets(entries: &[(&str, &[i64])]) -> HashMap<String, HashSet<i64>> {
        entries
            .iter()
            .map(|(name, ids)| (name.to_string(), ids.iter().copied().collect()))
            .collect()
    }

    #[test]
    fn retain_drops_genres_left_empty() {
        let allowed: HashSet<i64> = [1, 3].into_iter().collect();
        let kept = retain_genre_albums(sets(&[("Rock", &[1, 2]), ("Jazz", &[2])]), &allowed);
        assert_eq!(kept, sets(&[("Rock", &[1])]));
    }

    #[test]
    fn distinct_count_unions_overlapping_sets() {
        assert_eq!(distinct_album_count(&sets(&[("Rock", &[1, 2]), ("Punk", &[2, 3])])), 3);
    }

    #[test]
    fn flat_fallback_sorts_case_insensitively() {
        let tree = display_tree_or_flat(None, &sets(&[("rock", &[1, 2]), ("Ambient", &[3])]));
        let names: Vec<&str> = tree.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["Ambient", "rock"]);
        assert_eq!(tree[1].album_count, 2);
        assert_eq!(tree[1].deduplicated_total_count, 2);
        assert!(tree.iter().all(|n| n.children.is_none() && n.id == n.name));
    }
}
