//! Range scans return this call's writes before saved rows. A limit applies to their combined order.

/// Keep ties in scan order so writes still precede saved rows within the same key.
pub(super) fn first<T, K: Ord>(
    rows: impl Iterator<Item = T>,
    limit: usize,
    key: impl Fn(&T) -> K,
) -> Vec<T> {
    let mut first = Vec::new();
    for row in rows {
        first.push(row);
        // Bound the space even in a crowded cell or with a large overdue roster.
        if first.len() == 2 * limit {
            first.sort_by_key(&key);
            first.truncate(limit);
        }
    }
    first.sort_by_key(key);
    first.truncate(limit);
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_write_cannot_push_a_saved_target_past_the_limit() {
        let writes = [(3, 97), (4, 98)];
        let saved = (1..=95).map(|id| (1, id)).chain([(2, 96)]);
        let found = first(writes.into_iter().chain(saved), 96, |row| row.0);
        assert_eq!(found.last(), Some(&(2, 96)));
    }

    #[test]
    fn an_earlier_saved_key_wins_but_a_write_wins_the_tie() {
        let writes = [(1, 3), (2, 4), (3, 5), (4, 6)];
        let saved = [(0, 1), (1, 2)];
        let found = first(writes.into_iter().chain(saved), 2, |row| row.0);
        assert_eq!(found, [(0, 1), (1, 3)]);
    }
}
