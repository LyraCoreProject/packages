//! Rank selection for the spell families named by a kit or rotation.

use crate::tables::{game_player_spell, game_spell_chain};
use spacetimedb::ReducerContext;

const FAMILY_LIMIT: usize = 16;
const SPELLBOOK_LIMIT: usize = 64;

/// Read bounded rank data in order. Core Gates decide whether prerequisites are satisfied.
/// A spell without imported rank metadata remains a single-spell family.
pub(super) fn family(ctx: &ReducerContext, spell: u32) -> Result<Vec<u32>, String> {
    let Some(root) = ctx.db.game_spell_chain().spell_id().find(spell) else {
        return Ok(vec![spell]);
    };
    let mut rows: Vec<_> = ctx
        .db
        .game_spell_chain()
        .by_first()
        .filter(root.first_spell)
        .take(FAMILY_LIMIT + 1)
        .collect();
    if rows.len() > FAMILY_LIMIT {
        return Err(format!(
            "spell family {} exceeds {FAMILY_LIMIT} ranks",
            root.first_spell
        ));
    }
    rows.sort_by_key(|row| (row.rank, row.spell_id));
    Ok(rows.into_iter().map(|row| row.spell_id).collect())
}

/// Rank definitions are shared by a batch. Knowledge belongs to one bot deciding what to cast.
pub(super) type Families = std::collections::BTreeMap<u32, Result<Vec<u32>, String>>;

pub(super) struct Spellbook<'a> {
    guid: u64,
    families: &'a mut Families,
    known: std::cell::OnceCell<Option<Vec<u32>>>,
}

impl<'a> Spellbook<'a> {
    pub(super) fn new(guid: u64, families: &'a mut Families) -> Self {
        Self {
            guid,
            families,
            known: Default::default(),
        }
    }

    pub(super) fn highest_known(
        &mut self,
        ctx: &ReducerContext,
        spell: u32,
    ) -> Result<u32, String> {
        let ranks = self
            .families
            .entry(spell)
            .or_insert_with(|| family(ctx, spell))
            .as_ref()
            .map_err(Clone::clone)?;
        if ranks.as_slice() == [spell] {
            return Ok(spell);
        }
        let guid = self.guid;
        // Include inactive ranks, as actor::knows_spell does. Fall back to point reads on overflow.
        let known = self.known.get_or_init(|| {
            let spells = ctx
                .db
                .game_player_spell()
                .by_character()
                .filter(guid)
                .take(SPELLBOOK_LIMIT + 1)
                .map(|row| row.spell_id)
                .collect::<Vec<_>>();
            (spells.len() <= SPELLBOOK_LIMIT).then_some(spells)
        });
        Ok(ranks
            .iter()
            .copied()
            .rev()
            .find(|rank| {
                known.as_ref().map_or_else(
                    || crate::actor::knows_spell(ctx, guid, *rank),
                    |spells| spells.contains(rank),
                )
            })
            .unwrap_or(spell))
    }
}
