//! Solo Target Claims index retained fight work; Recovery owns their lifetime.

use super::decision::Reason;
use super::pkg_playerbots_bot;
use super::recovery::Work;
use super::runner::{pkg_playerbots_runner, Controller, PlayerbotsRunner, RunnerOutcome};
use crate::actor::movement::{inputs, NavigationInputs};
use crate::tables::{game_group_member, game_world_entity, WorldEntity};
use spacetimedb::{ReducerContext, Table};

const OWNER_LIMIT: usize = 16;
const BACKFILL_LIMIT: usize = 16;
const UNINDEXED: u64 = u64::MAX;
const CLAIM_LIFETIME_MICROS: i64 = 30_000_000;

pub(super) enum Availability {
    Available,
    Claimed,
    ReadLimit,
}

/// Populate pre-publish rows before allowing new claims. The sentinel is indexed, so each pass
/// visits only unfinished rows and never resets their progress or action clocks.
pub(super) fn backfill(ctx: &ReducerContext) {
    let rows = ctx.db.pkg_playerbots_runner();
    let pending: Vec<_> = rows
        .by_solo_target()
        .filter(UNINDEXED)
        .take(BACKFILL_LIMIT)
        .collect();
    for mut state in pending {
        state.solo_target_guid = selected(ctx, &state).unwrap_or(0);
        rows.character_guid().update(state);
    }
}

fn grouped(ctx: &ReducerContext, guid: u64) -> bool {
    ctx.db
        .game_group_member()
        .by_character()
        .filter(guid)
        .next()
        .is_some()
}

/// Revalidate authority and retained work before using the indexed claim.
pub(super) fn selected(ctx: &ReducerContext, state: &PlayerbotsRunner) -> Option<u64> {
    selected_for(ctx, state, None)
}

fn selected_for(
    ctx: &ReducerContext,
    state: &PlayerbotsRunner,
    candidate: Option<(&WorldEntity, &TargetClaims)>,
) -> Option<u64> {
    if state.transfer_checkpoint.is_some()
        || !matches!(
            state.last_outcome,
            RunnerOutcome::Accepted
                | RunnerOutcome::Waiting
                | RunnerOutcome::Arrived
                | RunnerOutcome::CastFinished(_)
        )
    {
        return None;
    }
    let recovery = state.recovery.as_ref()?;
    let Work::Fight(target) = recovery.active? else {
        return None;
    };
    let attempt = recovery.attempts.iter().find(|attempt| {
        attempt.work == Work::Fight(target)
            && attempt.objective == state.objective_sequence
            && (matches!(attempt.reason, Reason::Quest | Reason::Grind)
                || (attempt.reason == Reason::Defense && state.solo_target_guid == target))
            && attempt.deferred_until_micros.is_none()
    })?;
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    let elapsed = now.saturating_sub(attempt.last_observed_micros).max(0);
    if attempt.stalled_micros.saturating_add(elapsed) >= CLAIM_LIFETIME_MICROS {
        return None;
    }
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(state.character_guid)
        .next()?;
    if bot.controller != Controller::Cohort
        || (candidate.is_none_or(|(_, claims)| claims.has_groups)
            && grouped(ctx, state.character_guid))
    {
        return None;
    }
    let owner = crate::actor::live_entity(ctx, state.character_guid).ok()?;
    let stored;
    let creature = match candidate {
        Some((unit, _)) if unit.guid == target => unit,
        Some(_) => return None,
        None => {
            stored = ctx.db.game_world_entity().guid().find(target)?;
            &stored
        }
    };
    (!owner.dead
        && owner.health > 0
        && !creature.dead
        && creature.health > 0
        && (owner.map_id, owner.instance_id) == (creature.map_id, creature.instance_id)
        && (attempt.destination.map_id, attempt.destination.instance_id)
            == (owner.map_id, owner.instance_id)
        && attempt.geometry
            == candidate.map_or_else(
                || inputs(ctx, owner.map_id),
                |(_, claims)| claims.geometry(ctx, owner.map_id),
            ))
    .then_some(target)
}

/// Facts shared by all candidates in one target selection, within the current reducer transaction.
pub(super) struct TargetClaims {
    character_guid: u64,
    grouped: bool,
    has_groups: bool,
    geometry: std::cell::Cell<Option<(u32, NavigationInputs)>>,
    own_target: Option<u64>,
    backfill_pending: bool,
}

impl TargetClaims {
    pub(super) fn read(ctx: &ReducerContext, character_guid: u64) -> Self {
        let has_groups = ctx.db.game_group_member().count() != 0;
        let grouped = has_groups && grouped(ctx, character_guid);
        let rows = ctx.db.pkg_playerbots_runner();
        Self {
            character_guid,
            grouped,
            has_groups,
            geometry: std::cell::Cell::new(None),
            own_target: if grouped {
                None
            } else {
                rows.character_guid()
                    .find(character_guid)
                    .and_then(|state| selected(ctx, &state))
            },
            backfill_pending: !grouped && rows.by_solo_target().filter(UNINDEXED).next().is_some(),
        }
    }

    fn geometry(&self, ctx: &ReducerContext, map: u32) -> NavigationInputs {
        if let Some((id, geometry)) = self.geometry.get() {
            if id == map {
                return geometry;
            }
        }
        let geometry = inputs(ctx, map);
        self.geometry.set(Some((map, geometry)));
        geometry
    }

    pub(super) fn availability(
        &self,
        ctx: &ReducerContext,
        creature: &WorldEntity,
    ) -> Availability {
        let target = creature.guid;
        // A retained approach does not yield to a later defensive engagement or stale competing row.
        if self.grouped || self.own_target == Some(target) {
            return Availability::Available;
        }
        if self.backfill_pending {
            return Availability::ReadLimit;
        }
        for (index, state) in ctx
            .db
            .pkg_playerbots_runner()
            .by_solo_target()
            .filter(target)
            .enumerate()
        {
            if index == OWNER_LIMIT {
                return Availability::ReadLimit;
            }
            if state.character_guid != self.character_guid
                && selected_for(ctx, &state, Some((creature, self))) == Some(target)
            {
                return Availability::Claimed;
            }
        }
        Availability::Available
    }
}
