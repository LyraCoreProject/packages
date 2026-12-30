//! One controller, one retained objective, and one foreground action per bot.

use super::actions;
use super::decision::{
    self, Action, ActionNode, Candidate, CastAction, DecisionRefusal, MoveTarget, Readiness,
    Reason, Strategy, Trigger,
};
use super::orders::pkg_playerbots_companion_order;
use super::{
    pkg_playerbots_bot, pkg_playerbots_personality, pkg_playerbots_rotation, PlayerbotsBot,
    PlayerbotsRotation,
};
use crate::tables::game_bot_transfer_intent;
use crate::tables::{
    game_character_quest, game_creature_spline, game_gameobject, game_melee_attack, game_spell,
    game_world_entity,
};
use spacetimedb::{reducer, table, ReducerContext, Table};

mod movement;

pub const BATCH_LIMIT: usize = 256;
const DUE_SCAN_LIMIT: usize = 1_024;
const COMPANION_BATCH_LIMIT: usize = 16;
const COMBAT_BATCH_LIMIT: usize = 64;
const CONTROLLER_MIGRATION_BATCH_LIMIT: usize = 16;
const INTERVAL: i64 = 1_000_000;
const DUE_TOLERANCE_MICROS: i64 = 50_000;
const OBJECTIVE_LIFETIME: i64 = 120_000_000;
const DEFER_INTERVAL: i64 = 30_000_000;
const HISTORY_LIMIT: usize = 8;
const RECOVERY_SCAN_LIMIT: usize = 24;
const FAILURE_LIMIT: usize = 4;
const CATALOG_REVISION: u64 = 1;
const DEFENSE_PRIORITY: i32 = 600;

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Controller {
    Legacy,
    RecordOnly,
    Cohort,
    Frozen,
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug, PartialEq)]
#[sats(name = "PlayerbotsDestination")]
pub struct Destination {
    pub map_id: u32,
    pub instance_id: u64,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub geometry_revision: Option<u64>,
}

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectiveKind {
    ReturnHome,
    Companion,
    Quest,
}

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectiveStage {
    Travelling,
    Completed,
    Deferred,
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub struct Objective {
    pub identity: u64,
    pub kind: ObjectiveKind,
    pub destination: Destination,
    pub stage: ObjectiveStage,
    pub deadline_micros: i64,
    pub last_verified_progress_micros: Option<i64>,
    pub started_micros: i64,
    pub catalog_revision: u64,
}

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    NoMovement,
    DestinationUnavailable,
    Deadline,
    CastLost,
    ActionRefused(crate::actor::ActionRefusalKind),
    CastRefused(crate::actor::CastRefusalKind),
    Decision(DecisionRefusal),
    PartyFactsUnavailable,
    PartyReadUnavailable(crate::actor::PartyFactsUnavailableReason),
    RoleFactsUnavailable(super::companion::RoleReadError),
    QuestTargetMissing,
    QuestReadLimit,
    QuestRespawn,
    MissingImportedCoverage,
    RecoveryCapacity,
    QuestControlled,
    ControlReadLimit,
    TransferRouteUnavailable,
    TransferArrivalUnavailable,
    TransferDestinationChanged,
    TransferPurposeChanged,
    GrindReadLimit,
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub struct FailureRecord {
    pub reason: Failure,
    pub at_micros: i64,
}

#[derive(Clone, Copy)]
pub(super) struct RangeRetry {
    pub id: decision::CandidateId,
    pub moved: bool,
}

impl RangeRetry {
    fn is_approach(self, candidate: Candidate) -> bool {
        let target = match self.id.action {
            Action::AcceptQuest(step) | Action::TurnInQuest(step) | Action::UseGameObject(step) => {
                step.target
            }
            Action::LootCreature(step) | Action::LootGameObject(step) => step.target,
            _ => return false,
        };
        candidate.id.reason == Reason::Quest
            && candidate.id.objective == self.id.objective
            && matches!(candidate.id.action,
                Action::Move(MoveTarget::Entity(guid) | MoveTarget::GameObject(guid)) if guid == target)
    }
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub struct DeferredDestination {
    pub destination: Destination,
    pub until_micros: i64,
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub struct MovementRun {
    pub destination: Destination,
    pub from_x: f32,
    pub from_y: f32,
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub enum Running {
    Movement(MovementRun),
    Cast(crate::actor::CastHandle),
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub struct Foreground {
    pub candidate: Candidate,
    pub generation: u64,
    pub map_id: u32,
    pub instance_id: u64,
    pub started_micros: i64,
    pub running: Running,
}

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug)]
pub struct CompanionTransferPurpose {
    pub member_guid: u64,
    pub stalled_micros: i64,
    pub approach: u8,
    pub deferred_micros: i64,
}

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug)]
pub struct QuestTransferPurpose {
    pub quest: u32,
    pub objective_index: u8,
    pub executor: super::quest_catalog::ObjectiveExecutor,
    pub source_entry: u32,
    pub stalled_micros: i64,
    pub approach: u8,
    pub deferred_micros: i64,
}

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug)]
pub enum TransferPurpose {
    Companion(CompanionTransferPurpose),
    Quest(QuestTransferPurpose),
}

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug)]
pub struct TransferCheckpoint {
    pub intent_id: u64,
    pub controller_generation: u64,
    pub source_map: u32,
    pub source_instance: u64,
    pub destination_map: u32,
    pub destination_instance: u64,
    pub objective_identity: u64,
    pub arrival_started_micros: i64,
    pub purpose: Option<TransferPurpose>,
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub struct MovementProgress {
    pub observed_micros: i64,
    pub x: f32,
    pub y: f32,
    pub arrived: bool,
}
#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub struct CombatProgress {
    pub observed_micros: i64,
    pub target: u64,
    pub health: u32,
}
#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub struct CastProgress {
    pub observed_micros: i64,
    pub scheduled_id: u64,
    pub spell: u32,
    pub target: u64,
}
#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub struct QuestProgress {
    pub observed_micros: i64,
    pub quest: u32,
    pub credit: u64,
    pub rewarded: bool,
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub enum RunnerOutcome {
    Initial,
    Recorded,
    Waiting,
    Arrived,
    Accepted,
    CastFinished(crate::actor::CastFinish),
    Refused(Failure),
    Cancelled,
    Frozen,
    Provisioning,
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub struct Transition {
    pub at_micros: i64,
    pub chosen: Option<Candidate>,
    pub outcome: RunnerOutcome,
}

/// Backfilled for at most BATCH_LIMIT due bots per pass. Legacy goals keep their stored meaning.
/// The public row is the explanation read; ages are relative to observed_micros.
#[table(accessor = pkg_playerbots_runner, public,
    index(accessor = by_movement_due, btree(columns = [movement_due_micros, character_guid])),
    index(accessor = by_solo_target, btree(columns = [solo_target_guid])),
    index(accessor = by_path_due, btree(columns = [path_pending, movement_due_micros, character_guid])))]
pub struct PlayerbotsRunner {
    #[primary_key]
    pub character_guid: u64,
    pub generation: u64,
    pub objective_sequence: u64,
    pub objective: Option<Objective>,
    pub foreground: Option<Foreground>,
    pub chosen: Option<Candidate>,
    pub candidate_order: Vec<Candidate>,
    pub last_outcome: RunnerOutcome,
    pub observed_micros: i64,
    pub progress_age_micros: Option<i64>,
    pub retry_count: u8,
    pub next_eligible_micros: i64,
    pub retry_candidate: Option<decision::CandidateId>,
    pub failures: Vec<FailureRecord>,
    pub deferred_destinations: Vec<DeferredDestination>,
    pub movement_progress: Option<MovementProgress>,
    pub combat_progress: Option<CombatProgress>,
    pub cast_progress: Option<CastProgress>,
    pub quest_progress: Vec<QuestProgress>,
    pub history: Vec<Transition>,
    pub last_stall_check_micros: i64,
    pub last_target_health: Option<CombatProgress>,
    pub defense_target: Option<u64>,
    pub transitions: u32,
    pub route_expansions: u32,
    pub route_budget: u32,
    /// The stable party leader identity. A moving leader only refreshes the companion destination.
    #[default(None::<u64>)]
    pub companion_leader_guid: Option<u64>,
    /// The injured party member retained from CastingPosition movement through cast completion.
    #[default(None::<u64>)]
    pub companion_heal_target_guid: Option<u64>,
    /// The engaged enemy retained until it dies, disappears, becomes controlled, or the leader
    /// designates another engaged enemy.
    #[default(None::<u64>)]
    pub companion_fight_target_guid: Option<u64>,
    /// The party member retained while a between-fight buff repairs its casting position.
    #[default(None::<u64>)]
    pub companion_buff_target_guid: Option<u64>,

    #[default(None::<super::recovery::Recovery>)]
    pub recovery: Option<super::recovery::Recovery>,
    #[default(0u64)]
    pub companion_order_revision: u64,

    /// Semantic work retained across a Shard Boundary. Source-local targets and routes are cleared
    /// before this row is exported and rebuilt from destination facts on the first live pass.
    #[default(None::<TransferCheckpoint>)]
    pub transfer_checkpoint: Option<TransferCheckpoint>,
    /// Retained for additive migration. Saving moves a finite due time to pkg_playerbots_movement.
    #[default(i64::MAX)]
    pub movement_due_micros: i64,
    /// Zero means no claim; MAX marks a pre-publish row awaiting the bounded index backfill.
    #[default(u64::MAX)]
    pub solo_target_guid: u64,
    /// Pending searches keep their own due order while existing paths continue.
    #[default(false)]
    pub path_pending: bool,
}

crate::character_owned!(delete, fn sweep_delete_pkg_playerbots_runner(ctx, character_guid) {
    ctx.db.pkg_playerbots_runner().character_guid().delete(character_guid);
});
crate::character_owned!(transfer, fn sweep_transfer_pkg_playerbots_runner(ctx, character_guid, io) {
    table = pkg_playerbots_runner,
    primary_key = character_guid,
});

/// Movement polling must not rewrite the retained decision and history.
#[table(accessor = pkg_playerbots_movement, public,
    index(accessor = by_path_due, btree(columns = [path_pending, due_micros, character_guid])))]
pub struct PlayerbotsMovement {
    #[primary_key]
    pub character_guid: u64,
    pub due_micros: i64,
    pub path_pending: bool,
}

crate::character_owned!(delete, fn sweep_delete_pkg_playerbots_movement(ctx, character_guid) {
    ctx.db.pkg_playerbots_movement().character_guid().delete(character_guid);
});
crate::character_owned!(not_transported, fn sweep_transfer_pkg_playerbots_movement());

#[table(accessor = pkg_playerbots_scheduler, public)]
pub struct PlayerbotsScheduler {
    #[primary_key]
    pub id: u8,
    pub observed_micros: i64,
    pub processed: u32,
    pub processed_guids: Vec<u64>,
    pub excess_due: bool,
    pub oldest_deferred_lag_micros: i64,
}

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanStage {
    Pending,
    Complete,
}

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryResult {
    Pending,
    Missing,
    Rotation(u64),
}

enum RecoveryLookup {
    Pending,
    Missing,
    Spell(PlayerbotsRotation),
}

/// Each pass scans at most RECOVERY_SCAN_LIMIT indexed rows and checks at most two retained rows.
/// Completed scans restart on the next pass; their result remains usable while rescanning.
/// Transfer restarts the scan against the destination's current rotations and spellbook.
#[table(accessor = pkg_playerbots_recovery_scan, public)]
pub struct PlayerbotsRecoveryScan {
    #[primary_key]
    pub character_guid: u64,
    pub class: u8,
    pub role: u8,
    pub stage: ScanStage,
    pub after_rotation_id: u64,
    pub best_rotation_id: Option<u64>,
    pub result: RecoveryResult,
    pub rows_scanned: u32,
}

crate::character_owned!(delete, fn sweep_delete_pkg_playerbots_recovery_scan(ctx, character_guid) {
    ctx.db.pkg_playerbots_recovery_scan().character_guid().delete(character_guid);
});
crate::character_owned!(not_transported, fn sweep_transfer_pkg_playerbots_recovery_scan());

fn recovery_spell(
    ctx: &ReducerContext,
    bot: &PlayerbotsBot,
    rotation: &mut super::class_behavior::Rotation<'_>,
) -> RecoveryLookup {
    let scans = ctx.db.pkg_playerbots_recovery_scan();
    let existing = scans.character_guid().find(bot.character_guid);
    let replacing = existing.is_some();
    let mut scan = existing
        .filter(|s| (s.class, s.role) == (bot.class, bot.role))
        .unwrap_or(PlayerbotsRecoveryScan {
            character_guid: bot.character_guid,
            class: bot.class,
            role: bot.role,
            stage: ScanStage::Pending,
            after_rotation_id: 0,
            best_rotation_id: None,
            result: RecoveryResult::Pending,
            rows_scanned: 0,
        });
    let rotations = ctx.db.pkg_playerbots_rotation();
    let valid = |row: &PlayerbotsRotation| {
        (row.class, row.role, row.condition)
            == (bot.class, bot.role, super::cond::ALLY_HP_BELOW_PCT)
            && crate::actor::knows_spell(ctx, bot.character_guid, row.spell_id)
            && ctx
                .db
                .game_spell()
                .spell_id()
                .find(row.spell_id)
                .is_some_and(|spell| spell.cast_flags & crate::actor::SPELL_ATTR_CHANNELED == 0)
    };
    if scan.stage == ScanStage::Complete {
        scan.after_rotation_id = 0;
        scan.best_rotation_id = None;
    }
    let mut best = scan
        .best_rotation_id
        .and_then(|id| rotations.id().find(id))
        .filter(&valid);
    let rows = rotation
        .recovery_rows(scan.after_rotation_id)
        .unwrap_or_else(|| {
            rotations
                .by_recovery_scan()
                .filter((
                    bot.class,
                    bot.role,
                    super::cond::ALLY_HP_BELOW_PCT,
                    (
                        std::ops::Bound::Excluded(scan.after_rotation_id),
                        std::ops::Bound::Unbounded,
                    ),
                ))
                .take(RECOVERY_SCAN_LIMIT)
                .collect()
        });
    scan.rows_scanned = rows.len() as u32;
    scan.stage = if rows.len() < RECOVERY_SCAN_LIMIT {
        ScanStage::Complete
    } else {
        ScanStage::Pending
    };
    for row in rows {
        scan.after_rotation_id = row.id;
        if valid(&row)
            && best.as_ref().is_none_or(|b| {
                (row.priority, row.spell_id, row.id) < (b.priority, b.spell_id, b.id)
            })
        {
            best = Some(row);
        }
    }
    scan.best_rotation_id = best.as_ref().map(|r| r.id);
    if scan.stage == ScanStage::Complete {
        scan.result = scan
            .best_rotation_id
            .map_or(RecoveryResult::Missing, RecoveryResult::Rotation);
    }
    let lookup = match scan.result {
        RecoveryResult::Pending => RecoveryLookup::Pending,
        RecoveryResult::Missing => RecoveryLookup::Missing,
        RecoveryResult::Rotation(id) => match best
            .filter(|row| row.id == id)
            .or_else(|| rotations.id().find(id).filter(valid))
        {
            Some(mut row) => match rotation.book.highest_known(ctx, row.spell_id) {
                Ok(spell) => {
                    row.spell_id = spell;
                    RecoveryLookup::Spell(row)
                }
                Err(_) => RecoveryLookup::Missing,
            },
            None => {
                scan.result = RecoveryResult::Missing;
                RecoveryLookup::Missing
            }
        },
    };
    if replacing {
        scans.character_guid().update(scan);
    } else {
        scans.insert(scan);
    }
    lookup
}

fn defense_target(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    target_guid: u64,
) -> Result<Option<crate::tables::WorldEntity>, crate::actor::ControlReadError> {
    let Ok(target) = crate::actor::attack_target_gate(ctx, me, target_guid) else {
        return Ok(None);
    };
    if crate::actor::control_status(ctx, target.guid, 64)?.is_some() {
        return Ok(None);
    }
    Ok(Some(target))
}

impl PlayerbotsRunner {
    pub(super) fn load(ctx: &ReducerContext, guid: u64) -> Option<Self> {
        let mut state = ctx.db.pkg_playerbots_runner().character_guid().find(guid)?;
        if state.movement_due_micros == i64::MAX {
            if let Some(queued) = ctx.db.pkg_playerbots_movement().character_guid().find(guid) {
                state.movement_due_micros = queued.due_micros;
            }
        }
        Some(state)
    }

    fn initial(guid: u64, now: i64) -> Self {
        Self {
            character_guid: guid,
            generation: 0,
            objective_sequence: 0,
            objective: None,
            foreground: None,
            chosen: None,
            candidate_order: vec![],
            last_outcome: RunnerOutcome::Initial,
            observed_micros: now,
            progress_age_micros: None,
            retry_count: 0,
            next_eligible_micros: now,
            retry_candidate: None,
            failures: vec![],
            deferred_destinations: vec![],
            movement_progress: None,
            combat_progress: None,
            cast_progress: None,
            quest_progress: vec![],
            history: vec![],
            last_stall_check_micros: now,
            last_target_health: None,
            defense_target: None,
            transitions: 0,
            route_expansions: 0,
            route_budget: 0,
            companion_leader_guid: None,
            companion_heal_target_guid: None,
            companion_fight_target_guid: None,
            companion_buff_target_guid: None,

            recovery: None,
            companion_order_revision: 0,

            transfer_checkpoint: None,
            movement_due_micros: i64::MAX,
            solo_target_guid: 0,
            path_pending: false,
        }
    }

    fn failure(&mut self, reason: Failure, now: i64) {
        self.retry_count = self.retry_count.saturating_add(1).min(3);
        bounded_push(
            &mut self.failures,
            FailureRecord {
                reason,
                at_micros: now,
            },
            FAILURE_LIMIT,
        );
        self.last_outcome = RunnerOutcome::Refused(reason);
    }

    pub(super) fn range_retry(&self) -> Option<RangeRetry> {
        let id = self.retry_candidate?;
        let failure = self.failures.last()?;
        (id.reason == Reason::Quest
            && id.objective == self.objective_sequence
            && failure.reason
                == Failure::ActionRefused(crate::actor::ActionRefusalKind::OutOfRange))
        .then(|| RangeRetry {
            id,
            moved: self
                .movement_progress
                .as_ref()
                .is_some_and(|progress| progress.observed_micros > failure.at_micros),
        })
    }

    fn travel_ready(&self, now: i64) -> bool {
        // A slightly early turn must not replace ordinary travel with Hold. Keep explicit waits.
        self.next_eligible_micros <= now
            || (self.next_eligible_micros == self.observed_micros.saturating_add(INTERVAL)
                && self.next_eligible_micros <= due_through(now))
    }

    fn refusal_retry_at(&mut self, reason: Failure, now: i64) -> i64 {
        if let Some(retry_at) = self
            .failures
            .iter()
            .rev()
            .find(|failure| failure.reason == reason)
            .map(|failure| failure.at_micros.saturating_add(DEFER_INTERVAL))
            .filter(|retry_at| *retry_at > now)
        {
            self.last_outcome = RunnerOutcome::Waiting;
            return retry_at;
        }
        self.failure(reason, now);
        now.saturating_add(DEFER_INTERVAL)
    }

    fn select_quest_read_limit(&mut self, candidate: Candidate, now: i64) {
        let action_retry = self
            .retry_candidate
            .map(|_| (self.retry_count, self.next_eligible_micros));
        self.chosen = Some(candidate);
        let quest_retry_at = self.refusal_retry_at(Failure::QuestReadLimit, now);
        if let Some((retry_count, next_eligible_micros)) = action_retry {
            self.retry_count = retry_count;
            self.next_eligible_micros = next_eligible_micros;
        } else {
            self.next_eligible_micros = quest_retry_at;
        }
    }

    fn completed_quest_wait_expired(&self, now: i64) -> bool {
        self.objective.as_ref().is_some_and(|objective| {
            objective.kind == ObjectiveKind::Quest
                && objective.stage == ObjectiveStage::Completed
                && now.saturating_sub(
                    objective
                        .last_verified_progress_micros
                        .unwrap_or(objective.started_micros),
                ) >= OBJECTIVE_LIFETIME
        })
    }

    /// Drops what names a unit, a cast or a route around the body that the Character has left. The
    /// objective stays, and the first decision in the next body plans for it again.
    pub(super) fn forget_surroundings(&mut self) {
        self.foreground = None;
        self.chosen = None;
        self.candidate_order.clear();
        self.movement_progress = None;
        self.combat_progress = None;
        self.cast_progress = None;
        self.quest_progress.clear();
        self.last_target_health = None;
        self.defense_target = None;
        self.companion_heal_target_guid = None;
        self.companion_fight_target_guid = None;
        self.companion_buff_target_guid = None;
        self.transitions = 0;
        self.route_expansions = 0;
        self.route_budget = 0;
        self.retry_candidate = None;
        self.deferred_destinations.clear();
        self.recovery = None;
        self.solo_target_guid = 0;
    }

    pub(super) fn save(mut self, ctx: &ReducerContext) {
        self.solo_target_guid = super::target_claims::selected(ctx, &self).unwrap_or(0);
        self.observed_micros = ctx.timestamp.to_micros_since_unix_epoch();
        self.next_eligible_micros = self
            .next_eligible_micros
            .max(self.observed_micros.saturating_add(INTERVAL));
        self.progress_age_micros = self.objective.as_ref().map(|o| {
            self.observed_micros
                .saturating_sub(o.last_verified_progress_micros.unwrap_or(o.started_micros))
        });
        let changed = self.history.last().is_none_or(|t| {
            t.chosen != self.chosen
                || std::mem::discriminant(&t.outcome) != std::mem::discriminant(&self.last_outcome)
        });
        if changed {
            let transition = Transition {
                at_micros: self.observed_micros,
                chosen: self.chosen,
                outcome: self.last_outcome.clone(),
            };
            bounded_push(&mut self.history, transition, HISTORY_LIMIT);
        }
        movement::persist_due(ctx, &mut self);
        let rows = ctx.db.pkg_playerbots_runner();
        if rows.character_guid().find(self.character_guid).is_some() {
            rows.character_guid().update(self);
        } else {
            rows.insert(self);
        }
    }
}

fn bounded_push<T>(values: &mut Vec<T>, value: T, limit: usize) {
    if values.len() >= limit {
        values.remove(0);
    }
    values.push(value);
}

pub(super) fn legacy_controls(ctx: &ReducerContext, guid: u64) -> bool {
    ctx.db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .is_some_and(|bot| bot.controller == Controller::Legacy)
        && crate::actor::sessionless_action_gate(ctx, guid).is_ok()
}

enum LegacyPass {
    Goals,
    Wait,
    Transfer { return_home: bool },
}

fn legacy_pass(
    ctx: &ReducerContext,
    bot: &PlayerbotsBot,
    state: &PlayerbotsRunner,
    now: i64,
) -> LegacyPass {
    if state.transfer_checkpoint.is_some() {
        return LegacyPass::Transfer {
            return_home: state
                .transfer_checkpoint
                .is_some_and(|checkpoint| checkpoint.purpose.is_none()),
        };
    }
    let Some(me) = super::goals::body(ctx, bot, now) else {
        return LegacyPass::Goals;
    };
    if me.dead {
        return LegacyPass::Goals;
    }
    let party = match super::companion::party(ctx, bot.character_guid, false) {
        Ok(party) => party,
        Err(_) => return LegacyPass::Transfer { return_home: false },
    };
    let remote = party
        .as_ref()
        .and_then(super::companion::Party::leader_partition);
    match super::goals::plan_crossing(
        (me.map_id, me.instance_id),
        remote.map(|partition| (partition.map_id, partition.instance_id)),
        (bot.home_map, 0),
        super::goals::legacy_stranded_for(ctx, bot.character_guid, now),
    ) {
        super::goals::Crossing::Stay => LegacyPass::Goals,
        super::goals::Crossing::Wait => LegacyPass::Wait,
        super::goals::Crossing::Join(_) => LegacyPass::Transfer { return_home: false },
        super::goals::Crossing::GoHome => LegacyPass::Transfer { return_home: true },
    }
}

fn due_through(now: i64) -> i64 {
    now.saturating_add(DUE_TOLERANCE_MICROS)
}

fn next_think(planned: i64, now: i64) -> i64 {
    // Skip missed turns without moving the bot's one-second cadence to the pass start.
    let elapsed = due_through(now).saturating_sub(planned).max(0);
    let intervals = elapsed / INTERVAL + 1;
    planned.saturating_add(intervals.saturating_mul(INTERVAL))
}

fn due_batch(ctx: &ReducerContext, now: i64) -> Vec<PlayerbotsBot> {
    let mut companions = Vec::with_capacity(COMPANION_BATCH_LIMIT);
    let mut combat = Vec::with_capacity(COMBAT_BATCH_LIMIT);
    let mut background = Vec::with_capacity(BATCH_LIMIT);
    let due = ctx
        .db
        .pkg_playerbots_bot()
        .by_due()
        .filter(..=due_through(now));
    for bot in super::ordered::first(due, DUE_SCAN_LIMIT, |bot| (bot.next_think_micros, bot.id)) {
        let companion = companions.len() < COMPANION_BATCH_LIMIT
            && bot.controller == Controller::Cohort
            && ctx
                .db
                .pkg_playerbots_companion_order()
                .character_guid()
                .find(bot.character_guid)
                .is_some_and(|order| order.active);
        if companion {
            companions.push(bot);
        } else if combat.len() < COMBAT_BATCH_LIMIT
            && bot.controller == Controller::Cohort
            && crate::actor::live_entity(ctx, bot.character_guid).is_ok_and(|me| {
                me.unit_flags & lyracore_shared::constants::unit_flags::IN_COMBAT != 0
            })
        {
            combat.push(bot);
        } else if background.len() < BATCH_LIMIT {
            background.push(bot);
        }
    }
    let remaining = BATCH_LIMIT - companions.len() - combat.len();
    companions.extend(combat);
    companions.extend(background.into_iter().take(remaining));
    companions
}

// Each bot comes back to the body that a restart took from it at its next decision, in `pass`.
crate::game_hook!(on_shard_start, fn playerbots_shard_started(ctx, _payload) {
    for bot in ctx.db.pkg_playerbots_bot().iter() {
        if let Some(mut state) = PlayerbotsRunner::load(ctx, bot.character_guid) {
            let row = |state: &PlayerbotsRunner| spacetimedb::sats::bsatn::to_vec(state).ok();
            let before = row(&state);
            if state.foreground.is_some() {
                state.last_outcome = RunnerOutcome::Cancelled;
            }
            state.forget_surroundings();
            // A save counts as an observation, and a bot that kept nothing was not observed.
            if row(&state) != before {
                state.save(ctx);
            }
        }
        actions::forget(ctx, bot.character_guid);
    }
});

#[derive(Default)]
struct Batch {
    catalog: super::quest_catalog::Catalog,
    kits: super::provisioning::Kits,
    rotations: super::class_behavior::Rotations,
    grind: super::quest_loop::GrindTargets,
    #[cfg(feature = "debug_reducers")]
    timing: std::cell::OnceCell<bool>,
    #[cfg(feature = "debug_reducers")]
    profile: std::cell::OnceCell<bool>,
}

pub(super) fn pass(ctx: &ReducerContext) {
    super::ensure_defaults(ctx);
    if super::capacity::require_capacity(ctx).is_err() {
        let active: Vec<_> = ctx
            .db
            .pkg_playerbots_bot()
            .iter()
            .filter(|bot| bot.controller != Controller::Frozen)
            .take(BATCH_LIMIT)
            .collect();
        for bot in active {
            if let Err(error) = transition_controller(ctx, bot.character_guid, Controller::Frozen) {
                spacetimedb::log::error!(
                    "could not suspend playerbot {}: {error}",
                    bot.character_guid
                );
            }
        }
        return;
    }
    super::target_claims::backfill(ctx);
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    let bots = ctx.db.pkg_playerbots_bot();
    let due = due_batch(ctx, now);
    let mut guids = Vec::with_capacity(due.len());
    let mut batch = Batch::default();
    for mut bot in due {
        let mut state = PlayerbotsRunner::load(ctx, bot.character_guid)
            .unwrap_or_else(|| PlayerbotsRunner::initial(bot.character_guid, now));
        // The first turn has an explicit start time. Only recurring turns tolerate jitter.
        if bot.next_think_micros > now && state.chosen.is_none() {
            continue;
        }
        guids.push(bot.character_guid);
        if crate::actor::sessionless_action_gate(ctx, bot.character_guid).is_err() {
            if matches!(bot.controller, Controller::Legacy | Controller::Cohort) {
                stop(ctx, bot.character_guid, &mut state);
            }
            state.chosen = Some(Candidate {
                id: decision::CandidateId {
                    action: Action::Hold,
                    reason: Reason::Restricted,
                    objective: state.objective_sequence,
                },
                priority: 1000,
            });
            state.last_outcome = RunnerOutcome::Waiting;
            state.save(ctx);
        } else {
            match bot.controller {
                Controller::Legacy => match legacy_pass(ctx, &bot, &state, now) {
                    LegacyPass::Goals => {
                        if state.foreground.is_some() {
                            stop(ctx, bot.character_guid, &mut state);
                        }
                        state.save(ctx);
                        super::goals::think(ctx, &bot, now);
                    }
                    LegacyPass::Wait => {
                        if state.foreground.is_some() {
                            stop(ctx, bot.character_guid, &mut state);
                        }
                        state.chosen = Some(Candidate {
                            id: decision::CandidateId {
                                action: Action::Hold,
                                reason: Reason::Transfer,
                                objective: state.objective_sequence,
                            },
                            priority: 700,
                        });
                        state.last_outcome = RunnerOutcome::Waiting;
                        super::goals::record_legacy_wait(ctx, bot.character_guid, now);
                        state.save(ctx);
                    }
                    LegacyPass::Transfer { return_home } => run(
                        ctx,
                        &mut batch,
                        &bot,
                        state,
                        now,
                        return_home,
                        ctx.db.game_world_entity().guid().find(bot.character_guid),
                    ),
                },
                Controller::RecordOnly | Controller::Cohort => {
                    let body = super::goals::body(ctx, &bot, now);
                    run(ctx, &mut batch, &bot, state, now, false, body);
                }
                Controller::Frozen => {
                    state.save(ctx);
                }
            }
        }
        bot.scheduler_lag_micros = now.saturating_sub(bot.next_think_micros).max(0);
        bot.next_think_micros = if bot.controller == Controller::Frozen {
            i64::MAX
        } else {
            next_think(bot.next_think_micros, now)
        };
        bots.id().update(bot);
    }
    movement::pass(ctx, now);
    let deferred = bots
        .by_due()
        .filter(..=now)
        .map(|bot| bot.next_think_micros)
        .min();
    let row = PlayerbotsScheduler {
        id: 0,
        observed_micros: now,
        processed: guids.len() as u32,
        processed_guids: guids,
        excess_due: deferred.is_some(),
        oldest_deferred_lag_micros: deferred.map_or(0, |due| now.saturating_sub(due).max(0)),
    };
    let rows = ctx.db.pkg_playerbots_scheduler();
    if rows.id().find(0).is_some() {
        rows.id().update(row);
    } else {
        rows.insert(row);
    }
}

/// Supported selection is idempotent. A changed controller cancels work before the new generation
/// can act. Legacy remains a stored value during cutover but cannot be selected again.
#[reducer]
pub fn playerbots_select_controller(
    ctx: &ReducerContext,
    guid: u64,
    controller: Controller,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if controller == Controller::Legacy {
        return Err("Legacy controller selection is retired; select Cohort instead".to_string());
    }
    transition_controller(ctx, guid, controller)
}

pub(super) fn transition_controller(
    ctx: &ReducerContext,
    guid: u64,
    controller: Controller,
) -> Result<(), String> {
    if controller != Controller::Frozen {
        super::capacity::require_capacity(ctx)?;
    }
    let mut bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    crate::actor::set_sessionless_action_consent(
        ctx,
        guid,
        matches!(controller, Controller::Legacy | Controller::Cohort),
    );
    if bot.controller == controller {
        return Ok(());
    }
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    let mut state =
        PlayerbotsRunner::load(ctx, guid).unwrap_or_else(|| PlayerbotsRunner::initial(guid, now));
    stop(ctx, guid, &mut state);
    state.last_stall_check_micros = now;
    state.generation = state
        .generation
        .checked_add(1)
        .ok_or("controller generation exhausted")?;
    state.next_eligible_micros = if controller == Controller::Frozen {
        i64::MAX
    } else {
        now
    };
    state.last_outcome = if controller == Controller::Frozen {
        RunnerOutcome::Frozen
    } else {
        RunnerOutcome::Cancelled
    };
    state.save(ctx);
    bot.controller = controller;
    bot.next_think_micros = if controller == Controller::Frozen {
        i64::MAX
    } else {
        now
    };
    ctx.db.pkg_playerbots_bot().id().update(bot);
    Ok(())
}

/// Move one explicit, bounded batch of populated Legacy rows to Cohort.
///
/// The caller repeats sorted batches after restart. Already migrated, missing and Transfer-owned
/// rows are no-ops, so replay is safe and a crossing can finish before a later batch migrates its
/// arriving row.
#[reducer]
pub fn playerbots_migrate_legacy_controllers(
    ctx: &ReducerContext,
    character_guids: Vec<u64>,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if character_guids.len() > CONTROLLER_MIGRATION_BATCH_LIMIT {
        return Err(format!(
            "Legacy controller migration batch exceeds {CONTROLLER_MIGRATION_BATCH_LIMIT} Characters"
        ));
    }
    if character_guids.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err("Legacy controller migration batch must be strictly increasing".to_string());
    }

    for guid in character_guids {
        let Some(bot) = ctx
            .db
            .pkg_playerbots_bot()
            .by_character()
            .filter(guid)
            .next()
        else {
            continue;
        };
        if bot.controller != Controller::Legacy {
            continue;
        }
        let transfer_checkpoint = PlayerbotsRunner::load(ctx, guid)
            .is_some_and(|state| state.transfer_checkpoint.is_some());
        let transfer_intent = ctx
            .db
            .game_bot_transfer_intent()
            .by_bot()
            .filter(guid)
            .next()
            .is_some();
        if transfer_checkpoint
            || transfer_intent
            || crate::actor::character_by_guid(ctx, guid).is_none()
            || super::goals::legacy_transfer_pending(ctx, guid)
        {
            continue;
        }
        transition_controller(ctx, guid, Controller::Cohort)?;
    }
    Ok(())
}

fn stop(ctx: &ReducerContext, guid: u64, state: &mut PlayerbotsRunner) {
    state.movement_due_micros = i64::MAX;
    state.path_pending = false;
    if let Some(foreground) = state.foreground.take() {
        if let Running::Cast(handle) = &foreground.running {
            if state.companion_heal_target_guid == Some(handle.target_guid) {
                state.companion_heal_target_guid = None;
            }
            if state.companion_buff_target_guid == Some(handle.target_guid) {
                state.companion_buff_target_guid = None;
            }
        }
        bounded_push(
            &mut state.history,
            Transition {
                at_micros: ctx.timestamp.to_micros_since_unix_epoch(),
                chosen: Some(foreground.candidate),
                outcome: RunnerOutcome::Cancelled,
            },
            HISTORY_LIMIT,
        );
    }
    if let Some(cast) = crate::actor::pending_cast(ctx, guid) {
        if actions::observation(ctx, guid, actions::ActionKind::Cast)
            .is_some_and(|owned| owned.cast_id == cast.scheduled_id)
        {
            crate::actor::cancel_cast_attempt(ctx, guid, cast.scheduled_id);
        }
    }
    if crate::actor::sessionless_action_gate(ctx, guid).is_ok() {
        let _ = crate::actor::stop_attack(ctx, guid);
    }
    stop_movement(ctx, guid);
}

fn stop_movement(ctx: &ReducerContext, guid: u64) {
    let Some(spline) = ctx.db.game_creature_spline().guid().find(guid) else {
        return;
    };
    if !actions::observation(ctx, guid, actions::ActionKind::Move)
        .is_some_and(|owned| owned.observed_micros as u64 == spline.start_micros)
    {
        return;
    }
    crate::actor::stop_movement(ctx, guid);
}

fn geometry_revision(ctx: &ReducerContext, map: u32) -> Option<u64> {
    crate::actor::movement::coverage_generation(ctx, map)
}

/// How far the bot is from `dest`, where its leg has taken it.
fn distance(ctx: &ReducerContext, me: &crate::tables::WorldEntity, dest: &Destination) -> f32 {
    let at = crate::actor::position(ctx, me);
    ((at.x - dest.x).powi(2) + (at.y - dest.y).powi(2) + (at.z - dest.z).powi(2)).sqrt()
}

fn companion_destination(
    me: &crate::tables::WorldEntity,
    me_at: crate::actor::Position,
    party: &super::companion::Party,
    order: Option<&super::orders::CompanionOrderState>,
) -> Option<Destination> {
    match order.map(|order| &order.order) {
        Some(super::orders::CompanionOrder::Stay(order)) => {
            return Some(Destination {
                map_id: order.map_id,
                instance_id: order.instance_id,
                x: order.x,
                y: order.y,
                z: order.z,
                geometry_revision: None,
            });
        }
        Some(super::orders::CompanionOrder::Target(_)) => {
            return Some(Destination {
                map_id: me.map_id,
                instance_id: me.instance_id,
                x: me_at.x,
                y: me_at.y,
                z: me_at.z,
                geometry_revision: None,
            });
        }
        _ => {}
    }
    let member_guid = super::transfer::companion_member(order, Some(party.leader_guid))?;
    let member = party
        .members
        .iter()
        .find(|member| member.character_guid == member_guid)?;
    member
        .unit
        .as_ref()
        .map(|unit| Destination {
            map_id: unit.map_id,
            instance_id: unit.instance_id,
            x: unit.x,
            y: unit.y,
            z: unit.z,
            geometry_revision: None,
        })
        .or_else(|| {
            member.partition.map(|partition| Destination {
                map_id: partition.map_id,
                instance_id: partition.instance_id,
                x: me_at.x,
                y: me_at.y,
                z: me_at.z,
                geometry_revision: None,
            })
        })
}

fn objective(
    ctx: &ReducerContext,
    catalog: &mut super::quest_catalog::Catalog,
    bot: &PlayerbotsBot,
    me: &crate::tables::WorldEntity,
    party: Option<&super::companion::Party>,
    order: Option<&super::orders::CompanionOrderState>,
    state: &mut PlayerbotsRunner,
    now: i64,
) -> bool {
    let me_at = crate::actor::position(ctx, me);
    state.deferred_destinations.retain(|d| d.until_micros > now);
    let returning_home = state.objective.as_ref().is_some_and(|objective| {
        objective.kind == ObjectiveKind::ReturnHome
            && objective.stage == ObjectiveStage::Travelling
            && objective.deadline_micros > now
            && (
                objective.destination.map_id,
                objective.destination.instance_id,
            ) == (me.map_id, me.instance_id)
            && distance(ctx, me, &objective.destination) > 2.05
            && state.foreground.as_ref().is_some_and(|foreground| {
                foreground.candidate.id.action == Action::Move(MoveTarget::Home)
                    && foreground.candidate.id.reason == Reason::ReturnHome
                    && foreground.candidate.id.objective == objective.identity
                    && foreground.generation == state.generation
                    && (foreground.map_id, foreground.instance_id) == (me.map_id, me.instance_id)
                    // A path leg can expire before the movement tick observes its final position.
                    && matches!(&foreground.running, Running::Movement(movement)
                        if movement.destination == objective.destination)
            })
    });
    let admission = if bot.controller == Controller::Legacy {
        None
    } else if party.is_none() && !returning_home {
        match super::quest_catalog::reconcile_active(
            ctx,
            catalog,
            bot.character_guid,
            &state.deferred_destinations,
        ) {
            super::quest_catalog::ReconcileResult::Found(admission) => Some(admission),
            super::quest_catalog::ReconcileResult::Missing => None,
            super::quest_catalog::ReconcileResult::ReadLimit => return true,
        }
    } else {
        None
    };
    if let Some(admission) = admission {
        let destination = Destination {
            map_id: admission.destination.map_id,
            instance_id: admission.destination.instance_id,
            x: admission.destination.x,
            y: admission.destination.y,
            z: admission.destination.z,
            geometry_revision: None,
        };
        let changed =
            !super::quest_catalog::retained_matches(ctx, catalog, bot.character_guid, &admission)
                || state.objective.as_ref().is_none_or(|objective| {
                    objective.kind != ObjectiveKind::Quest
                        || objective.destination != destination
                        || objective.catalog_revision != super::quest_catalog::CATALOG_REVISION
                });
        if changed {
            let transferred_identity = state
                .transfer_checkpoint
                .filter(|checkpoint| {
                    checkpoint.objective_identity != 0
                        && super::transfer::retains_quest(*checkpoint, &admission)
                })
                .and_then(|checkpoint| {
                    state
                        .objective
                        .as_ref()
                        .filter(|objective| {
                            objective.kind == ObjectiveKind::Quest
                                && objective.identity == checkpoint.objective_identity
                        })
                        .map(|objective| objective.identity)
                });
            let identity = if let Some(identity) = transferred_identity {
                let objective = state
                    .objective
                    .as_mut()
                    .expect("the transferred Quest identity came from this objective");
                objective.destination = destination;
                objective.catalog_revision = super::quest_catalog::CATALOG_REVISION;
                identity
            } else {
                state.objective_sequence = state.objective_sequence.saturating_add(1);
                let identity = state.objective_sequence;
                state.objective = Some(Objective {
                    identity,
                    kind: ObjectiveKind::Quest,
                    destination,
                    stage: ObjectiveStage::Travelling,
                    deadline_micros: now.saturating_add(OBJECTIVE_LIFETIME),
                    last_verified_progress_micros: None,
                    started_micros: now,
                    catalog_revision: super::quest_catalog::CATALOG_REVISION,
                });
                state.retry_count = 0;
                state.last_stall_check_micros = now;
                identity
            };
            super::quest_catalog::retain(ctx, catalog, bot.character_guid, identity, admission);
            state.companion_leader_guid = None;
            state.companion_heal_target_guid = None;
            state.companion_fight_target_guid = None;
            state.companion_buff_target_guid = None;
        }
    } else {
        if party.is_none()
            && state
                .objective
                .as_ref()
                .is_some_and(|objective| objective.kind == ObjectiveKind::Quest)
        {
            super::quest_catalog::clear_retained(ctx, bot.character_guid);
        }
        let (kind, leader_guid, mut destination) = if let Some(party) = party {
            let destination = companion_destination(me, me_at, party, order).or_else(|| {
                state
                    .objective
                    .as_ref()
                    .filter(|objective| {
                        objective.kind == ObjectiveKind::Companion
                            && state.companion_leader_guid == Some(party.leader_guid)
                    })
                    .map(|objective| objective.destination.clone())
            });
            (
                ObjectiveKind::Companion,
                Some(party.leader_guid),
                destination.unwrap_or(Destination {
                    map_id: me.map_id,
                    instance_id: me.instance_id,
                    x: me_at.x,
                    y: me_at.y,
                    z: me_at.z,
                    geometry_revision: geometry_revision(ctx, me.map_id),
                }),
            )
        } else {
            (
                ObjectiveKind::ReturnHome,
                None,
                Destination {
                    map_id: bot.home_map,
                    instance_id: 0,
                    x: bot.home_x,
                    y: bot.home_y,
                    z: bot.home_z,
                    geometry_revision: geometry_revision(ctx, bot.home_map),
                },
            )
        };
        destination.geometry_revision = geometry_revision(ctx, destination.map_id);
        let same_identity = state.objective.as_ref().is_some_and(|objective| {
            objective.kind == kind
                && (kind != ObjectiveKind::Companion || state.companion_leader_guid == leader_guid)
                && state.companion_order_revision == order.map_or(0, |order| order.revision)
        });
        let replace = !same_identity
            || (kind == ObjectiveKind::ReturnHome
                && state
                    .objective
                    .as_ref()
                    .is_none_or(|objective| objective.destination != destination));
        if replace {
            state.objective_sequence = state.objective_sequence.saturating_add(1);
            state.objective = Some(Objective {
                identity: state.objective_sequence,
                kind,
                destination,
                stage: ObjectiveStage::Travelling,
                deadline_micros: if kind == ObjectiveKind::Companion {
                    i64::MAX
                } else {
                    now.saturating_add(OBJECTIVE_LIFETIME)
                },
                last_verified_progress_micros: None,
                started_micros: now,
                catalog_revision: CATALOG_REVISION,
            });
            state.companion_leader_guid = leader_guid;
            state.companion_heal_target_guid = None;
            state.companion_fight_target_guid = None;
            state.companion_buff_target_guid = None;
            state.companion_order_revision = order.map_or(0, |order| order.revision);
            state.retry_count = 0;
            state.last_stall_check_micros = now;
        } else if kind == ObjectiveKind::Companion {
            if let Some(objective) = &mut state.objective {
                objective.destination = destination;
            }
        }
    }
    if let Some(o) = &mut state.objective {
        if o.kind != ObjectiveKind::Companion
            && o.stage == ObjectiveStage::Deferred
            && state.transfer_checkpoint.is_none()
            && !state
                .deferred_destinations
                .iter()
                .any(|d| d.destination == o.destination)
        {
            o.stage = ObjectiveStage::Travelling;
            o.deadline_micros = now.saturating_add(OBJECTIVE_LIFETIME);
            state.retry_count = 0;
            state.last_stall_check_micros = now;
        }
        if o.kind != ObjectiveKind::Companion && o.stage == ObjectiveStage::Deferred {
            if let Some(deferred) = state
                .deferred_destinations
                .iter()
                .find(|d| d.destination == o.destination)
            {
                state.next_eligible_micros = state.next_eligible_micros.max(deferred.until_micros);
            }
        }
    }
    false
}

fn defer(state: &mut PlayerbotsRunner, now: i64) {
    defer_until(state, now.saturating_add(DEFER_INTERVAL));
}

fn defer_quest_and_continue(state: &mut PlayerbotsRunner, now: i64) {
    defer(state, now);
    state.next_eligible_micros = now.saturating_add(INTERVAL);
}

fn defer_until(state: &mut PlayerbotsRunner, until_micros: i64) {
    if let Some(o) = &mut state.objective {
        o.stage = ObjectiveStage::Deferred;
        state
            .deferred_destinations
            .retain(|d| d.destination != o.destination);
        bounded_push(
            &mut state.deferred_destinations,
            DeferredDestination {
                destination: o.destination.clone(),
                until_micros,
            },
            FAILURE_LIMIT,
        );
    }
    state.next_eligible_micros = until_micros;
}

fn restore_transfer_deferral(state: &mut PlayerbotsRunner, until_micros: i64) {
    if let Some(objective) = &mut state.objective {
        if objective.kind != ObjectiveKind::Companion {
            objective.stage = ObjectiveStage::Deferred;
        }
        state
            .deferred_destinations
            .retain(|deferred| deferred.destination != objective.destination);
        bounded_push(
            &mut state.deferred_destinations,
            DeferredDestination {
                destination: objective.destination.clone(),
                until_micros,
            },
            FAILURE_LIMIT,
        );
    }
    state.next_eligible_micros = until_micros;
}

fn observe(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    state: &mut PlayerbotsRunner,
    now: i64,
) {
    if let Some(fg) = &state.foreground {
        if fg.generation != state.generation
            || (fg.map_id, fg.instance_id) != (me.map_id, me.instance_id)
        {
            stop(ctx, me.guid, state);
            state.last_outcome = RunnerOutcome::Cancelled;
        }
    }
    let retry = state.range_retry();
    if let Some(fg) = &mut state.foreground {
        match &mut fg.running {
            Running::Movement(MovementRun {
                destination,
                from_x,
                from_y,
            }) => {
                let at = crate::actor::position(ctx, me);
                let advanced = (at.x - *from_x).powi(2) + (at.y - *from_y).powi(2) > 0.05 * 0.05;
                let arrived = distance(ctx, me, destination) <= 2.05;
                // A close object can fail the sight check. Arrival alone cannot clear that refusal.
                let closing_in = retry.is_some_and(|retry| retry.is_approach(fg.candidate));
                if advanced || (arrived && !closing_in) {
                    state.last_stall_check_micros = now;
                    state.retry_count = 0;
                    state.movement_progress = Some(MovementProgress {
                        observed_micros: now,
                        x: at.x,
                        y: at.y,
                        arrived,
                    });
                    if let Some(o) = &mut state.objective {
                        if o.destination == *destination {
                            // Reaching the source advances navigation, not the Quest effect clock.
                            if o.kind != ObjectiveKind::Quest {
                                o.last_verified_progress_micros = Some(now);
                            }
                            state.retry_count = 0;
                            state.last_stall_check_micros = now;
                            if arrived {
                                o.stage = ObjectiveStage::Completed;
                                state.last_outcome = RunnerOutcome::Arrived;
                            }
                        }
                    }
                }
                *from_x = at.x;
                *from_y = at.y;
                if arrived {
                    state.foreground = None;
                }
            }
            Running::Cast(handle) => {
                if let Some(current) = crate::actor::pending_cast(ctx, me.guid)
                    .filter(|h| h.scheduled_id == handle.scheduled_id)
                {
                    // Direct damage moves due_micros without changing the core cast identity.
                    *handle = current;
                } else {
                    state.foreground = None;
                    state.failure(Failure::CastLost, now);
                }
            }
        }
    }
    if let Some(previous) = &mut state.last_target_health {
        if let Ok(target) = crate::actor::live_entity(ctx, previous.target) {
            if target.health < previous.health {
                state.combat_progress = Some(CombatProgress {
                    observed_micros: now,
                    target: target.guid,
                    health: target.health,
                });
            }
            previous.health = target.health;
        }
    }
    for quest in ctx
        .db
        .game_character_quest()
        .by_character()
        .filter(me.guid)
        .take(20)
    {
        let credit = quest.counts.iter().map(|&c| u64::from(c)).sum();
        if let Some(previous) = state
            .quest_progress
            .iter_mut()
            .find(|q| q.quest == quest.quest_entry)
        {
            if credit > previous.credit || (quest.rewarded && !previous.rewarded) {
                previous.observed_micros = now;
            }
            previous.credit = credit;
            previous.rewarded = quest.rewarded;
        } else {
            bounded_push(
                &mut state.quest_progress,
                QuestProgress {
                    observed_micros: 0,
                    quest: quest.quest_entry,
                    credit,
                    rewarded: quest.rewarded,
                },
                20,
            );
        }
    }
}

fn admit_exact_target(
    ctx: &ReducerContext,
    bot_guid: u64,
    party: &mut super::companion::Party,
    target_guid: u64,
) -> Result<(), crate::actor::CommandOutcome> {
    let target = crate::actor::companion_target_facts(ctx, bot_guid, target_guid)?;
    if !party.enemies.iter().any(|enemy| enemy.guid == target.guid) {
        party.enemies.push(crate::actor::PartyEnemyFacts {
            guid: target.guid,
            map_id: target.map_id,
            instance_id: target.instance_id,
            x: target.x,
            y: target.y,
            z: target.z,
            health: target.health,
            max_health: target.max_health,
            attacking_party: false,
            party_attacking: false,
            party_casting: false,
            party_has_threat: false,
            current_target_guid: None,
            top_threat_guid: None,
            control: None,
        });
    }
    Ok(())
}

fn run(
    ctx: &ReducerContext,
    batch: &mut Batch,
    bot: &PlayerbotsBot,
    mut state: PlayerbotsRunner,
    now: i64,
    return_home: bool,
    body: Option<crate::tables::WorldEntity>,
) {
    #[cfg(feature = "debug_reducers")]
    let _decision_time = batch
        .timing
        .get_or_init(|| super::config_parsed(ctx, "decision_timing", false))
        .then(|| {
            spacetimedb::log_stopwatch::LogStopwatch::new(&format!(
                "playerbots_decision guid={} generation={} observed_micros={now}",
                bot.character_guid, state.generation
            ))
        });
    #[cfg(feature = "debug_reducers")]
    let mut profile = super::profiling::Decision::start(
        *batch
            .profile
            .get_or_init(|| super::config_parsed(ctx, "decision_profile", false)),
        bot.character_guid,
        state.generation,
        now,
    );
    let owns_runner = matches!(bot.controller, Controller::Legacy | Controller::Cohort);
    let Some(me) = body else {
        state.chosen = Some(Candidate {
            id: decision::CandidateId {
                action: Action::Hold,
                reason: Reason::Restricted,
                objective: state.objective_sequence,
            },
            priority: 1000,
        });
        state.last_outcome = RunnerOutcome::Waiting;
        state.save(ctx);
        return;
    };
    let previous_grind_target = state.chosen.and_then(|candidate| {
        if candidate.id.reason != Reason::Grind {
            return None;
        }
        match candidate.id.action {
            Action::Attack(target)
            | Action::Cast(CastAction { target, .. })
            | Action::Move(MoveTarget::Entity(target) | MoveTarget::CastingPosition(target)) => {
                Some(target)
            }
            _ => None,
        }
    });
    super::transfer::begin_arrival(&mut state, &me, now);
    let mut party = match if return_home {
        Ok(None)
    } else if bot.controller == Controller::Legacy {
        super::companion::party(ctx, me.guid, false)
    } else {
        super::companion::human_led_party(ctx, me.guid)
    } {
        Ok(party) => party,
        Err(unavailable) => {
            spacetimedb::log::error!(
                "party facts unavailable for member {} in group {}: {:?}",
                me.guid,
                unavailable.group_id,
                unavailable.reason
            );
            if owns_runner {
                stop(ctx, me.guid, &mut state);
            }
            if super::transfer::arrival_expired(&state, now) {
                state.transfer_checkpoint = None;
                state.failure(Failure::TransferArrivalUnavailable, now);
                state.save(ctx);
                return;
            }
            state.chosen = Some(Candidate {
                id: decision::CandidateId {
                    action: Action::Hold,
                    reason: Reason::PartyUnavailable,
                    objective: state.objective_sequence,
                },
                priority: 1000,
            });
            state.failure(Failure::PartyReadUnavailable(unavailable.reason), now);
            state.save(ctx);
            return;
        }
    };
    let mut order = super::orders::active(ctx, me.guid);
    if order.as_ref().is_some_and(|order| {
        matches!(
            &order.order,
            super::orders::CompanionOrder::Stay(super::orders::StayOrder {
                map_id,
                instance_id,
                ..
            }) if (*map_id, *instance_id) != (me.map_id, me.instance_id)
        ) || party.as_ref().is_none_or(|party| {
            party.group_id != order.group_id
                || party.leader_guid != order.issuer_guid
                || party.leader_guid
                    != match &order.order {
                        super::orders::CompanionOrder::Follow(follow) => follow.leader_guid,
                        _ => party.leader_guid,
                    }
                || matches!(
                    &order.order,
                    super::orders::CompanionOrder::Assist(assist)
                        if !party
                            .members
                            .iter()
                            .any(|member| member.character_guid == assist.member_guid)
                )
        })
    }) {
        super::orders::clear(ctx, me.guid);
        order = None;
        if bot.controller == Controller::Cohort {
            stop(ctx, me.guid, &mut state);
        }
    }
    if let (Some(party), Some(order)) = (party.as_mut(), order.as_ref()) {
        match &order.order {
            super::orders::CompanionOrder::Assist(assist) => {
                let member = party
                    .members
                    .iter()
                    .find(|member| member.character_guid == assist.member_guid)
                    .and_then(|member| member.unit.clone());
                let ordered_target = super::orders::authorized_target(
                    ctx,
                    assist.member_guid,
                    party.group_id,
                    party.leader_guid,
                );
                let target = match member {
                    None => Err(crate::actor::CommandOutcome::TargetUnavailable),
                    Some(ref member)
                        if (member.map_id, member.instance_id) != (me.map_id, me.instance_id) =>
                    {
                        Err(crate::actor::CommandOutcome::WrongPartition)
                    }
                    Some(ref member) if member.dead || member.health == 0 => {
                        Err(crate::actor::CommandOutcome::TargetUnavailable)
                    }
                    Some(ref member) => {
                        let target_guid = ordered_target.unwrap_or(member.target_guid);
                        (target_guid != 0)
                            .then_some((target_guid, ordered_target.is_some()))
                            .ok_or(crate::actor::CommandOutcome::TargetUnavailable)
                    }
                };
                let outcome = target.and_then(|(target_guid, ordered)| {
                    if ordered {
                        admit_exact_target(ctx, me.guid, party, target_guid)?;
                    } else {
                        crate::actor::companion_target_facts(ctx, me.guid, target_guid)?;
                        if !party.enemies.iter().any(|enemy| enemy.guid == target_guid) {
                            return Err(crate::actor::CommandOutcome::TargetUnavailable);
                        }
                    }
                    Ok(target_guid)
                });
                match outcome {
                    Ok(target_guid) => {
                        party.fight_constraint = Some(target_guid);
                        super::orders::record_runtime_outcome(
                            ctx,
                            me.guid,
                            crate::actor::CommandOutcome::Applied,
                        );
                    }
                    Err(outcome) => {
                        party.fight_constraint = Some(u64::MAX);
                        super::orders::record_runtime_outcome(ctx, me.guid, outcome);
                    }
                }
            }
            super::orders::CompanionOrder::Target(target) => {
                party.fight_constraint = Some(target.target_guid);
                match admit_exact_target(ctx, me.guid, party, target.target_guid) {
                    Ok(()) => {
                        super::orders::record_runtime_outcome(
                            ctx,
                            me.guid,
                            crate::actor::CommandOutcome::Applied,
                        );
                    }
                    Err(outcome) => {
                        super::orders::record_runtime_outcome(ctx, me.guid, outcome);
                    }
                }
            }
            super::orders::CompanionOrder::Follow(_) | super::orders::CompanionOrder::Stay(_) => {}
        }
    }

    #[cfg(feature = "debug_reducers")]
    profile.phase("recovery_observation");
    let arrival = state.transfer_checkpoint;
    let arriving = arrival.is_some();
    let observed_objective = state.objective_sequence;
    let observed_quest_creature = state
        .recovery
        .as_ref()
        .and_then(|recovery| recovery.active_quest_creature(ctx, &me, observed_objective));
    if owns_runner {
        let mut recovery = state.recovery.take().unwrap_or_default();
        let deferred = recovery.observe(ctx, &me, &mut state, now);
        state.recovery = Some(recovery);
        if let Some(deferred) = deferred {
            stop(ctx, me.guid, &mut state);
            state.failure(Failure::NoMovement, now);
            if deferred.missing_coverage {
                state.failure(Failure::MissingImportedCoverage, now);
            }
            state
                .deferred_destinations
                .retain(|old| old.destination != deferred.destination);
            bounded_push(
                &mut state.deferred_destinations,
                DeferredDestination {
                    destination: deferred.destination,
                    until_micros: deferred.until_micros,
                },
                FAILURE_LIMIT,
            );
        }
    }
    #[cfg(feature = "debug_reducers")]
    profile.phase("objective");
    let prior_objective = state.objective_sequence;
    let prior_objective_deferral = state
        .objective
        .as_ref()
        .filter(|objective| objective.kind == ObjectiveKind::Quest)
        .and_then(|objective| {
            state
                .deferred_destinations
                .iter()
                .find(|deferred| deferred.destination == objective.destination)
        })
        .cloned();
    let quest_read_limited = objective(
        ctx,
        &mut batch.catalog,
        bot,
        &me,
        party.as_ref(),
        order.as_ref(),
        &mut state,
        now,
    );
    if owns_runner && prior_objective != state.objective_sequence {
        let mut recovery = state.recovery.take().unwrap_or_default();
        recovery.retain_quest_objective(
            state.objective_sequence,
            &mut state.deferred_destinations,
            prior_objective_deferral.as_ref(),
        );
        state.recovery = Some(recovery);
        if state.foreground.is_some() {
            stop(ctx, me.guid, &mut state);
        }
    }
    let quest_unavailable = Candidate {
        id: decision::CandidateId {
            action: Action::Hold,
            reason: Reason::Quest,
            objective: state.objective_sequence,
        },
        priority: 110,
    };
    if quest_read_limited
        && state
            .transfer_checkpoint
            .is_some_and(|checkpoint| matches!(checkpoint.purpose, Some(TransferPurpose::Quest(_))))
    {
        if super::transfer::arrival_expired(&state, now) {
            state.transfer_checkpoint = None;
            state.failure(Failure::TransferArrivalUnavailable, now);
            state.save(ctx);
            return;
        }
        let quest_transfer_unavailable = Candidate {
            priority: 1000,
            ..quest_unavailable
        };
        state.select_quest_read_limit(quest_transfer_unavailable, now);
        if bot.controller == Controller::RecordOnly {
            state.last_outcome = RunnerOutcome::Recorded;
        }
        state.save(ctx);
        return;
    }
    match super::transfer::arrival(ctx, &state, &me, party.as_ref(), now) {
        super::transfer::Arrival::Ready => {}
        super::transfer::Arrival::Waiting => {
            state.chosen = Some(Candidate {
                id: decision::CandidateId {
                    action: Action::Hold,
                    reason: Reason::Transfer,
                    objective: state.objective_sequence,
                },
                priority: 1000,
            });
            state.last_outcome = RunnerOutcome::Waiting;
            state.save(ctx);
            return;
        }
        super::transfer::Arrival::Invalid(failure) => {
            if owns_runner {
                stop(ctx, me.guid, &mut state);
            }
            state.transfer_checkpoint = None;
            state.failure(failure, now);
            state.save(ctx);
            return;
        }
    }
    if owns_runner {
        observe(ctx, &me, &mut state, now);
    }
    let Some(destination) = state.objective.as_ref().map(|o| o.destination.clone()) else {
        if quest_read_limited {
            if owns_runner {
                if let Some(recovery) = &mut state.recovery {
                    recovery.activate(None, now);
                }
                stop(ctx, me.guid, &mut state);
            }
            state.select_quest_read_limit(quest_unavailable, now);
            if bot.controller == Controller::RecordOnly {
                state.last_outcome = RunnerOutcome::Recorded;
            }
            state.save(ctx);
        }
        return;
    };
    #[cfg(feature = "debug_reducers")]
    profile.phase("targets");
    let quest_objective = state
        .objective
        .as_ref()
        .is_some_and(|objective| objective.kind == ObjectiveKind::Quest);
    let mut retained_quest = quest_objective
        .then(|| super::quest_catalog::retained(ctx, me.guid))
        .flatten();
    if owns_runner {
        if let Some(retained) = retained_quest.as_mut() {
            // Credit and reward changes are authoritative even when another Character dealt damage.
            if state.quest_progress.iter().any(|progress| {
                progress.quest == retained.quest_entry && progress.observed_micros == now
            }) {
                if let Some(objective) = &mut state.objective {
                    objective.last_verified_progress_micros = Some(now);
                }
            }
            super::quest_loop::invalidate_safe_position(ctx, &me, retained);
        }
    }
    let active_quest_creature = state
        .recovery
        .as_ref()
        .and_then(|recovery| recovery.active_quest_creature(ctx, &me, state.objective_sequence))
        .or_else(|| {
            (observed_objective == state.objective_sequence)
                .then_some(observed_quest_creature)
                .flatten()
                .filter(|target| {
                    ctx.db
                        .game_world_entity()
                        .guid()
                        .find(*target)
                        .is_some_and(|target| target.dead)
                })
        });
    let quest_plan = retained_quest
        .as_ref()
        .filter(|_| !quest_read_limited)
        .map(|retained| {
            super::quest_loop::plan(ctx, &me, retained, active_quest_creature, |target| {
                state.recovery.as_ref().is_none_or(|recovery| {
                    recovery.eligible_work(super::recovery::Work::Fight(target))
                })
            })
        });
    if bot.controller == Controller::Cohort
        && matches!(
            quest_plan,
            Some(super::quest_loop::QuestPlan::Attack { .. })
        )
        && !me.dead
        && me.combat_until_ms <= (now.max(0) as u64 / 1000)
        && state.defense_target.is_none()
        && state
            .foreground
            .as_ref()
            .is_none_or(|foreground| foreground.candidate.id.reason != Reason::Survival)
    {
        if let Some(retained) = retained_quest.as_mut() {
            if let Some(safe) = super::quest_loop::observe_safe_position(ctx, &me, retained) {
                retained.safe_position = Some(safe);
            }
        }
    }
    let quest_wait = super::quest_catalog::active_wait_until(ctx, me.guid);
    let partition_ok = (destination.map_id, destination.instance_id) == (me.map_id, me.instance_id);
    let stop_distance = if party.is_some() { 3.05 } else { 2.05 };
    let at_destination = partition_ok && distance(ctx, &me, &destination) <= stop_distance;
    let grind_target = if party.is_none()
        && !quest_objective
        && !quest_read_limited
        && quest_wait.is_none_or(|until| until <= now)
        && (at_destination || previous_grind_target.is_some())
    {
        Some(super::quest_loop::grind_target(
            ctx,
            &mut batch.grind,
            bot,
            &me,
            previous_grind_target,
            |target| {
                state.recovery.as_ref().is_none_or(|recovery| {
                    recovery.eligible_work(super::recovery::Work::Fight(target))
                })
            },
        ))
    } else {
        None
    };
    if (owns_runner || bot.controller == Controller::RecordOnly)
        && state.transfer_checkpoint.is_none()
    {
        if let Some(o) = &mut state.objective {
            if at_destination {
                o.stage = ObjectiveStage::Completed;
            } else if o.stage == ObjectiveStage::Completed {
                o.stage = ObjectiveStage::Travelling;
                if o.kind != ObjectiveKind::Companion {
                    o.deadline_micros = now.saturating_add(OBJECTIVE_LIFETIME);
                }
                state.last_stall_check_micros = now;
            }
        }
    }
    #[cfg(feature = "debug_reducers")]
    profile.phase("combat_facts");
    let personality = ctx
        .db
        .pkg_playerbots_personality()
        .by_character()
        .filter(me.guid)
        .next();
    let flee_at = personality.as_ref().map_or(15, |p| p.flee_at_pct);
    let low_health = super::goals::should_flee(me.health, me.max_health, flee_at);
    let threat = match state.defense_target {
        Some(guid) => match defense_target(ctx, &me, guid) {
            Ok(target) => target,
            Err(_) => {
                state.failure(Failure::ControlReadLimit, now);
                None
            }
        },
        None => None,
    };
    state.defense_target = threat.as_ref().map(|target| target.guid);
    let mut rotation = batch.rotations.for_bot(ctx, bot);
    let recovery_lookup = recovery_spell(ctx, bot, &mut rotation);
    let spell = match &recovery_lookup {
        RecoveryLookup::Spell(row) => Some(row),
        RecoveryLookup::Pending | RecoveryLookup::Missing => None,
    };
    let restricted = crate::actor::live_entity(ctx, me.guid).is_err();
    let facts = decision::Facts {
        now,
        restricted,
        low_health,
        wounded: u64::from(me.health) * 100 < u64::from(me.max_health) * 50,
        attacked: threat.is_some(),
        away: !at_destination,
    };
    let objective_sequence = state.objective_sequence;
    let node = |action, reason, priority| {
        let mut node = ActionNode::ready(action, reason, priority);
        node.candidate.id.objective = objective_sequence;
        node
    };
    let mut travel_action = node(Action::Move(MoveTarget::Home), Reason::ReturnHome, 100);
    travel_action.readiness = if !partition_ok {
        Readiness::Refused
    } else if !state.travel_ready(now) {
        Readiness::NotBefore(state.next_eligible_micros)
    } else {
        Readiness::Ready
    };
    travel_action
        .alternatives
        .push(node(Action::Hold, Reason::ReturnHome, 100));
    let mut recovery = node(
        spell.as_ref().map_or(Action::Hold, |spell| {
            Action::Cast(CastAction {
                target: me.guid,
                spell: spell.spell_id,
            })
        }),
        Reason::Recovery,
        800,
    );
    match &recovery_lookup {
        RecoveryLookup::Pending => {}
        RecoveryLookup::Missing => recovery.readiness = Readiness::Refused,
        RecoveryLookup::Spell(spell) => {
            let pending = crate::actor::pending_cast(ctx, me.guid);
            let retains_heal = pending.is_some_and(|pending| {
                pending.spell_id == spell.spell_id && pending.target_guid == me.guid
            });
            if !retains_heal
                && crate::actor::cast_readiness(ctx, me.guid, spell.spell_id, me.guid).is_err()
            {
                recovery.readiness = Readiness::Refused;
            }
        }
    }
    let mut defense = match &threat {
        Some(target) => match super::class_behavior::combat(
            ctx,
            &mut rotation,
            &me,
            super::class_behavior::Fight {
                target: target.guid,
                protecting_ally: false,
                tank_engaged: false,
                fallback: super::class_behavior::FightFallback::Melee,
            },
            objective_sequence,
            Reason::Defense,
            DEFENSE_PRIORITY,
        ) {
            Ok(defense) => defense,
            Err(unavailable) => {
                state.failure(Failure::RoleFactsUnavailable(unavailable), now);
                node(Action::Hold, Reason::Defense, DEFENSE_PRIORITY)
            }
        },
        None => {
            let mut defense = node(Action::Hold, Reason::Defense, DEFENSE_PRIORITY);
            defense.readiness = Readiness::Refused;
            defense
        }
    };
    if party.is_none() {
        defense.continuers.push(travel_action.clone());
    }
    let safe_destination = retained_quest.as_ref().and_then(|retained| {
        super::quest_loop::safe_position(&me, retained).map(|safe| Destination {
            map_id: safe.map_id,
            instance_id: safe.instance_id,
            x: safe.x,
            y: safe.y,
            z: safe.z,
            geometry_revision: geometry_revision(ctx, safe.map_id),
        })
    });
    let at_safe_destination = safe_destination.as_ref().is_none_or(|safe| {
        (safe.map_id, safe.instance_id) == (me.map_id, me.instance_id)
            && distance(ctx, &me, safe) <= 2.05
    });
    let mut survival = if partition_ok
        && ((!quest_objective && !at_destination) || (quest_objective && !at_safe_destination))
    {
        node(Action::Move(MoveTarget::Home), Reason::Survival, 900)
    } else {
        node(Action::Hold, Reason::Survival, 900)
    };
    let at_recovery_destination = if quest_objective {
        at_safe_destination
    } else {
        at_destination
    };
    if at_recovery_destination {
        survival.readiness = Readiness::Complete;
    }
    if let Some(deferred) = state
        .deferred_destinations
        .iter()
        .find(|d| !quest_objective && d.destination == destination)
    {
        survival.readiness = Readiness::NotBefore(deferred.until_micros);
        survival
            .alternatives
            .push(node(Action::Hold, Reason::Survival, 900));
    }
    let retry_candidate = state.retry_candidate;
    let next_eligible_micros = state.next_eligible_micros;
    let strategy = |trigger, mut n: ActionNode| {
        if retry_candidate == Some(n.candidate.id) && next_eligible_micros > now {
            n.readiness = Readiness::NotBefore(next_eligible_micros);
        }
        Strategy {
            trigger,
            candidates: vec![n],
            defaults: vec![],
            priority_adjustment: 0,
        }
    };
    let mut strategies = vec![strategy(
        Trigger::Restricted,
        node(Action::Hold, Reason::Restricted, 1000),
    )];
    let mut companion_heal_target = state.companion_heal_target_guid;
    let previous_fight_target = state.companion_fight_target_guid;
    let mut companion_fight_target = previous_fight_target;
    let mut companion_buff_target = state.companion_buff_target_guid;
    if me.dead {
        strategies.push(strategy(
            Trigger::Always,
            node(Action::Resurrect, Reason::Resurrection, 1000),
        ));
    } else {
        strategies.push(strategy(Trigger::LowHealth, survival));
        if bot.role != super::ROLE_HEALER {
            strategies.push(strategy(Trigger::Wounded, recovery.clone()));
        }
        strategies.push(strategy(Trigger::Attacked, defense));
        let transfer_partition = party
            .as_ref()
            .and_then(|party| {
                super::transfer::companion_member(order.as_ref(), Some(party.leader_guid))
                    .and_then(|member_guid| {
                        party
                            .members
                            .iter()
                            .find(|member| member.character_guid == member_guid)
                    })
                    .and_then(|member| {
                        member.partition.or_else(|| {
                            member
                                .unit
                                .as_ref()
                                .map(|unit| crate::actor::PartyPartitionFacts {
                                    map_id: unit.map_id,
                                    instance_id: unit.instance_id,
                                    locator_revision: 0,
                                })
                        })
                    })
            })
            .filter(|partition| {
                (partition.map_id, partition.instance_id) != (me.map_id, me.instance_id)
            })
            .or_else(|| {
                (party.is_none() && !partition_ok).then_some(crate::actor::PartyPartitionFacts {
                    map_id: destination.map_id,
                    instance_id: destination.instance_id,
                    locator_revision: 0,
                })
            });
        if let Some(partition) = transfer_partition {
            strategies.push(strategy(
                Trigger::Always,
                super::transfer::candidate(ctx, &me, partition, state.objective_sequence),
            ));
        }
        if let Some(party) = party.as_ref() {
            let follow_member_guid =
                super::transfer::companion_member(order.as_ref(), Some(party.leader_guid));
            let selection = super::companion::strategy(
                ctx,
                &mut rotation,
                &me,
                party,
                follow_member_guid,
                !low_health || at_recovery_destination,
                state.objective_sequence,
                state.companion_heal_target_guid,
                state.companion_fight_target_guid,
                state.companion_buff_target_guid,
            );
            match selection {
                Ok(selection) => {
                    if let Some(unavailable) = selection.read_failure {
                        spacetimedb::log::error!(
                            "role facts unavailable for member {}: {:?}",
                            me.guid,
                            unavailable
                        );
                        state.failure(Failure::RoleFactsUnavailable(unavailable), now);
                    }
                    companion_heal_target = selection.heal_target;
                    companion_fight_target = selection.fight_target;
                    companion_buff_target = selection.buff_target;
                    strategies.push(selection.strategy);
                }
                Err(unavailable) => {
                    spacetimedb::log::error!(
                        "role facts unavailable for member {}: {:?}",
                        me.guid,
                        unavailable
                    );
                    companion_heal_target = None;
                    companion_fight_target = None;
                    companion_buff_target = None;
                    state.failure(Failure::RoleFactsUnavailable(unavailable), now);
                    strategies.push(strategy(
                        Trigger::Always,
                        node(Action::Hold, Reason::RoleUnavailable, 750),
                    ));
                }
            }
        } else {
            companion_heal_target = None;
            companion_fight_target = None;
            companion_buff_target = None;
            match super::class_behavior::support(
                ctx,
                &mut rotation,
                &me,
                super::class_behavior::SupportContext {
                    party: None,
                    in_combat: threat.is_some() || me.combat_until_ms > (now / 1000) as u64,
                    permits_healing: !low_health || at_recovery_destination,
                    heal_target: state.companion_heal_target_guid,
                    buff_target: state.companion_buff_target_guid,
                },
                state.objective_sequence,
                &travel_action,
            ) {
                Ok(support) => {
                    companion_heal_target = support.heal_target;
                    companion_buff_target = support.buff_target;
                    if let Some(unavailable) = support.read_failure {
                        state.failure(Failure::RoleFactsUnavailable(unavailable), now);
                    }
                    strategies.push(Strategy {
                        trigger: Trigger::Always,
                        candidates: support.candidates,
                        defaults: vec![],
                        priority_adjustment: 0,
                    });
                }
                Err(unavailable) => {
                    state.failure(Failure::RoleFactsUnavailable(unavailable), now);
                    strategies.push(strategy(Trigger::Wounded, recovery.clone()));
                }
            }
            if let Some(plan) = quest_plan {
                let unavailable = node(Action::Hold, Reason::Quest, 110);
                if state.retry_candidate == Some(unavailable.candidate.id)
                    && state.next_eligible_micros > now
                {
                    strategies.push(strategy(Trigger::Always, unavailable));
                } else {
                    match super::quest_loop::strategy(
                        ctx,
                        &mut rotation,
                        &me,
                        plan,
                        &state,
                        !at_destination,
                        travel_action.clone(),
                    ) {
                        Ok(quest_strategy) => {
                            if state.retry_candidate == Some(unavailable.candidate.id) {
                                state.retry_candidate = None;
                                state.retry_count = 0;
                            }
                            strategies.push(strategy(Trigger::Always, quest_strategy));
                        }
                        Err(read_error) => {
                            spacetimedb::log::error!(
                                "quest combat rotation unavailable for {}: {:?}",
                                me.guid,
                                read_error
                            );
                            state.failure(Failure::QuestReadLimit, now);
                            state.retry_candidate = Some(unavailable.candidate.id);
                            state.next_eligible_micros =
                                now.saturating_add(if state.retry_count >= 3 {
                                    DEFER_INTERVAL
                                } else {
                                    INTERVAL * i64::from(state.retry_count)
                                });
                            strategies.push(strategy(Trigger::Always, unavailable));
                        }
                    }
                }
            } else if quest_objective || quest_wait.is_some_and(|until| until > now) {
                strategies.push(strategy(
                    Trigger::Always,
                    node(Action::Hold, Reason::Quest, 110),
                ));
            } else {
                match &grind_target {
                    Some(super::quest_loop::LiveCreatureTarget::Found(target)) => {
                        match super::class_behavior::combat(
                            ctx,
                            &mut rotation,
                            &me,
                            super::class_behavior::Fight {
                                target: target.guid,
                                protecting_ally: false,
                                tank_engaged: false,
                                fallback: super::class_behavior::FightFallback::Melee,
                            },
                            state.objective_sequence,
                            Reason::Grind,
                            105,
                        ) {
                            Ok(grind) => strategies.push(strategy(Trigger::Always, grind)),
                            Err(unavailable) => {
                                state.failure(Failure::RoleFactsUnavailable(unavailable), now);
                                strategies.push(strategy(
                                    Trigger::Always,
                                    node(Action::Hold, Reason::Grind, 105),
                                ));
                            }
                        }
                    }
                    Some(super::quest_loop::LiveCreatureTarget::ReadLimit) => {
                        state.failure(Failure::GrindReadLimit, now);
                        strategies.push(strategy(
                            Trigger::Always,
                            node(Action::Hold, Reason::Grind, 105),
                        ));
                    }
                    Some(
                        super::quest_loop::LiveCreatureTarget::Missing
                        | super::quest_loop::LiveCreatureTarget::Deferred
                        | super::quest_loop::LiveCreatureTarget::Controlled,
                    )
                    | None => {}
                }
                strategies.push(strategy(Trigger::Away, travel_action));
            }
        }
    }
    strategies.push(strategy(
        Trigger::Always,
        node(Action::Hold, Reason::Idle, 0),
    ));
    state.companion_heal_target_guid = companion_heal_target;
    state.companion_fight_target_guid = companion_fight_target;
    state.companion_buff_target_guid = companion_buff_target;
    #[cfg(feature = "debug_reducers")]
    profile.phase("selection");
    let decision = decision::choose(&facts, &strategies, decision::LIMITS, |purpose| {
        state
            .recovery
            .as_ref()
            .is_none_or(|recovery| recovery.eligible(purpose))
    });
    state.candidate_order = decision.order;
    state.transitions = decision.transitions as u32;
    state.route_expansions = 0;
    state.route_budget = decision.route_expansions;
    let mut chosen = decision.chosen;

    if quest_read_limited && chosen.is_none_or(|candidate| candidate.priority <= 110) {
        chosen = Some(quest_unavailable);
    }
    if bot.controller == Controller::Cohort
        && matches!(
            quest_plan,
            Some(super::quest_loop::QuestPlan::Wait(
                super::quest_loop::WaitReason::Controlled
            ))
        )
        && state
            .failures
            .last()
            .is_none_or(|failure| failure.reason != Failure::QuestControlled)
    {
        bounded_push(
            &mut state.failures,
            FailureRecord {
                reason: Failure::QuestControlled,
                at_micros: now,
            },
            FAILURE_LIMIT,
        );
    }
    if bot.controller == Controller::Cohort
        && chosen.is_none_or(|candidate| candidate.id.action == Action::Hold)
        && state.recovery.as_ref().is_some_and(|recovery| {
            state
                .candidate_order
                .iter()
                .any(|candidate| recovery.capacity_refused(*candidate))
        })
    {
        let _ = state.refusal_retry_at(Failure::RecoveryCapacity, now);
    }
    #[cfg(feature = "debug_reducers")]
    profile.phase("recovery_selection");
    let mut transfer_recovery_settled = arrival.is_some_and(|checkpoint| {
        !super::transfer::requires_recovery(checkpoint)
            || super::transfer::companion_recovery_complete(
                ctx,
                checkpoint,
                state.objective.as_ref(),
                party.as_ref(),
                &me,
            )
    });
    let recovery_root = arrival
        .filter(|checkpoint| super::transfer::requires_recovery(*checkpoint))
        .and_then(|checkpoint| {
            super::transfer::recovery_root(checkpoint, &state.candidate_order)
                .map(|purpose| (checkpoint, purpose))
        });
    let mut restored_root = None;
    let mut restored_deferral = None;
    if let Some((checkpoint, purpose)) = recovery_root {
        let mut recovery = state.recovery.take().unwrap_or_default();
        let _ = recovery.select(ctx, &me, &state, purpose, purpose, now);
        if let Some(restored) =
            super::transfer::restore_recovery(&mut recovery, checkpoint, purpose, now)
        {
            transfer_recovery_settled = true;
            restored_root = Some(purpose);
            restored_deferral = restored.deferred_until_micros;
        }
        state.recovery = Some(recovery);
    }
    if let Some(until_micros) = restored_deferral {
        restore_transfer_deferral(&mut state, until_micros);
    }
    if bot.controller == Controller::Cohort {
        if let (Some(candidate), Some(purpose)) = (
            chosen.filter(|candidate| !quest_read_limited || *candidate != quest_unavailable),
            decision.purpose,
        ) {
            let mut recovery = state.recovery.take().unwrap_or_default();
            let mut adjusted = recovery.select(ctx, &me, &state, candidate, purpose, now);
            state.recovery = Some(recovery);
            if restored_root == Some(purpose) && restored_deferral.is_some() {
                adjusted.id.action = Action::Hold;
                adjusted.id.reason = purpose.id.reason;
            }
            if let Some(proposed) = state
                .candidate_order
                .iter_mut()
                .find(|proposed| proposed.id == purpose.id)
            {
                *proposed = adjusted;
            }
            chosen = Some(adjusted);
        }
    }
    let stay = order
        .as_ref()
        .is_some_and(|order| matches!(&order.order, super::orders::CompanionOrder::Stay(_)));
    if stay
        && chosen.is_some_and(|candidate| {
            matches!(candidate.id.action, Action::Move(_))
                && !matches!(candidate.id.reason, Reason::Survival | Reason::Resurrection)
        })
    {
        let priority = chosen.map_or(100, |candidate| candidate.priority);
        chosen = Some(Candidate {
            id: decision::CandidateId {
                action: Action::Hold,
                reason: Reason::Stay,
                objective: state.objective_sequence,
            },
            priority,
        });
        state.candidate_order.insert(0, chosen.unwrap());
    }
    if quest_read_limited && chosen == Some(quest_unavailable) {
        state.select_quest_read_limit(quest_unavailable, now);
    }
    if bot.controller == Controller::RecordOnly {
        state.chosen = chosen;
        state.last_outcome = RunnerOutcome::Recorded;
        state.save(ctx);
        return;
    }
    let party_holds_control = party
        .as_ref()
        .is_some_and(|party| !party.enemies.is_empty() && companion_fight_target.is_none());
    let stale_attack = ctx
        .db
        .game_melee_attack()
        .attacker_guid()
        .find(me.guid)
        .is_some_and(|attack| {
            let quest_keeps_target = matches!(quest_plan,
                Some(super::quest_loop::QuestPlan::Attack { target, .. }) if target == attack.target_guid);
            let grind_keeps_target = matches!(&grind_target,
                Some(super::quest_loop::LiveCreatureTarget::Found(target)) if target.guid == attack.target_guid);
            let defense_keeps_target = decision.purpose.is_some_and(|candidate| {
                candidate.id.reason == Reason::Defense
                    && candidate.id.action == Action::Attack(attack.target_guid)
            });
            (quest_objective || quest_read_limited || previous_grind_target.is_some())
                && !quest_keeps_target
                && !grind_keeps_target
                && !defense_keeps_target
        });
    if party_holds_control
        || stale_attack
        || (previous_fight_target.is_some() && previous_fight_target != companion_fight_target)
    {
        let _ = crate::actor::stop_attack(ctx, me.guid);
    }
    if quest_read_limited && chosen == Some(quest_unavailable) {
        if let Some(recovery) = &mut state.recovery {
            recovery.activate(None, now);
        }
        stop(ctx, me.guid, &mut state);
        state.save(ctx);
        return;
    }
    if chosen.is_some_and(|candidate| {
        candidate.id.reason == Reason::Grind && candidate.id.action != Action::Hold
    }) {
        if let Some(objective) = state
            .objective
            .as_mut()
            .filter(|objective| objective.kind == ObjectiveKind::ReturnHome)
        {
            objective.deadline_micros = now.saturating_add(OBJECTIVE_LIFETIME);
        }
    }
    if let Some(deadline) = state
        .objective
        .as_ref()
        .filter(|o| {
            let selected_owned_purpose = chosen.is_some_and(|candidate| {
                candidate.id.objective == o.identity
                    && match o.kind {
                        ObjectiveKind::ReturnHome => matches!(
                            candidate.id.reason,
                            Reason::ReturnHome | Reason::TransferPosition | Reason::Transfer
                        ),
                        ObjectiveKind::Quest => matches!(
                            candidate.id.reason,
                            Reason::Quest | Reason::TransferPosition | Reason::Transfer
                        ),
                        ObjectiveKind::Companion => false,
                    }
            });
            state.transfer_checkpoint.is_none()
                && o.stage == ObjectiveStage::Travelling
                && now >= o.deadline_micros
                && selected_owned_purpose
        })
        .map(|o| o.deadline_micros)
    {
        if let Some(foreground) = state.foreground.clone() {
            if let Running::Cast(handle) = foreground.running {
                if crate::actor::expire_cast_attempt(ctx, me.guid, handle.scheduled_id, deadline) {
                    state.foreground = None;
                    bounded_push(
                        &mut state.history,
                        Transition {
                            at_micros: now,
                            chosen: Some(foreground.candidate),
                            outcome: RunnerOutcome::CastFinished(crate::actor::CastFinish::Expired),
                        },
                        HISTORY_LIMIT,
                    );
                }
            }
        }
        stop(ctx, me.guid, &mut state);
        state.failure(Failure::Deadline, now);
        defer(&mut state, now);
        state.save(ctx);
        return;
    }
    if let Some(fg) = &state.foreground {
        let incompatible = chosen.is_some_and(|c| c.id != fg.candidate.id);
        let foreground_target_invalid = match fg.candidate.id {
            decision::CandidateId {
                action:
                    Action::Cast(CastAction { target, .. })
                    | Action::Move(MoveTarget::CastingPosition(target)),
                reason: Reason::Quest,
                ..
            } => !matches!(quest_plan,
                Some(super::quest_loop::QuestPlan::Attack { target: current, .. }) if current == target),
            decision::CandidateId {
                action: Action::Move(MoveTarget::Entity(target)),
                reason: Reason::Quest,
                ..
            } => !quest_plan.is_some_and(|plan| plan.target() == Some(target)),
            decision::CandidateId {
                action: Action::Move(MoveTarget::GameObject(target)),
                reason: Reason::Quest,
                ..
            } => !quest_plan.is_some_and(|plan| plan.target() == Some(target)),
            decision::CandidateId {
                action: Action::Move(MoveTarget::RecoveryPosition(_)),
                reason: Reason::Quest,
                ..
            } => true,
            decision::CandidateId {
                action:
                    Action::Cast(CastAction { target, .. })
                    | Action::Move(MoveTarget::Entity(target) | MoveTarget::CastingPosition(target)),
                reason: Reason::Grind,
                ..
            } => !matches!(&grind_target,
                Some(super::quest_loop::LiveCreatureTarget::Found(current)) if current.guid == target),
            decision::CandidateId {
                action: Action::Move(MoveTarget::AreaTrigger(_)),
                reason: Reason::TransferPosition,
                ..
            } => true,
            decision::CandidateId {
                action: Action::Move(MoveTarget::CastingPosition(target)),
                reason: Reason::CastingPosition,
                ..
            } => {
                state.companion_heal_target_guid != Some(target)
                    && state.companion_fight_target_guid != Some(target)
                    && state.companion_buff_target_guid != Some(target)
            }
            decision::CandidateId {
                action: Action::Move(MoveTarget::CastingPosition(target)),
                reason: Reason::FightPosition,
                ..
            } => state.companion_fight_target_guid != Some(target),
            decision::CandidateId {
                action: Action::Move(MoveTarget::Entity(target)),
                reason: Reason::MeleePosition,
                ..
            } => state.companion_fight_target_guid != Some(target),
            decision::CandidateId {
                action: Action::Move(MoveTarget::CastingPosition(target)),
                reason: Reason::MeleePosition,
                ..
            } => state.companion_fight_target_guid != Some(target),
            decision::CandidateId {
                action: Action::Move(MoveTarget::CastingPosition(target)),
                reason: Reason::BuffPosition,
                ..
            } => state.companion_buff_target_guid != Some(target),
            decision::CandidateId {
                action: Action::Cast(CastAction { target, .. }),
                reason: Reason::Heal,
                ..
            } => state.companion_heal_target_guid != Some(target),
            decision::CandidateId {
                action: Action::Cast(CastAction { target, .. }),
                reason: Reason::TankFight | Reason::DamageFight,
                ..
            } => state.companion_fight_target_guid != Some(target),
            decision::CandidateId {
                action: Action::Cast(CastAction { target, .. }),
                reason: Reason::Buff,
                ..
            } => state.companion_buff_target_guid != Some(target),
            _ => false,
        };
        let stay_interrupts = stay
            && matches!(fg.running, Running::Movement(_))
            && !matches!(
                fg.candidate.id.reason,
                Reason::Survival | Reason::Resurrection
            );
        let ready_action = matches!(fg.running, Running::Movement(_))
            && chosen.is_some_and(|c| !matches!(c.id.action, Action::Move(_) | Action::Hold));
        let preempts = ready_action
            || stay_interrupts
            || foreground_target_invalid
            || chosen.is_some_and(|c| c.priority > fg.candidate.priority);
        if incompatible && preempts {
            stop(ctx, me.guid, &mut state);
            state.last_outcome = RunnerOutcome::Cancelled;
        } else if matches!(fg.running, Running::Cast(_))
            || (state.path_pending && chosen.is_some_and(|c| c.id.action == Action::Hold))
        {
            // A queued movement still owns its turn before its first path leg exists.
            state.chosen = Some(fg.candidate);
            state.last_outcome = RunnerOutcome::Waiting;
            state.save(ctx);
            return;
        } else if incompatible && !preempts {
            // A completed leg releases ownership; a running leg retains it until observed arrival.
            if ctx
                .db
                .game_creature_spline()
                .guid()
                .find(me.guid)
                .is_some_and(|s| {
                    s.start_micros.saturating_add(u64::from(s.dur_ms) * 1000) > now.max(0) as u64
                })
            {
                state.chosen = Some(fg.candidate);
                state.last_outcome = RunnerOutcome::Waiting;
                // Finish this leg, then release movement to the newly selected action.
                state.movement_due_micros = i64::MAX;
                state.path_pending = false;
                state.save(ctx);
                return;
            }
            state.foreground = None;
        }
    }
    if bot.controller == Controller::Cohort
        && state.foreground.is_none()
        && chosen.is_none_or(|candidate| candidate.priority < DEFENSE_PRIORITY)
    {
        #[cfg(feature = "debug_reducers")]
        profile.phase("provisioning");
        match super::provisioning::reconcile_due(ctx, bot, now, &mut batch.kits) {
            super::provisioning::ReconcileStep::Ready
            | super::provisioning::ReconcileStep::Recorded => {}
            super::provisioning::ReconcileStep::Worked => {
                let candidate = Candidate {
                    id: decision::CandidateId {
                        action: Action::Hold,
                        reason: Reason::Provisioning,
                        objective: state.objective_sequence,
                    },
                    priority: 0,
                };
                state.chosen = Some(candidate);
                state.candidate_order = vec![candidate];
                state.last_outcome = RunnerOutcome::Provisioning;
                state.save(ctx);
                return;
            }
        }
    }
    if let Some(recovery) = &mut state.recovery {
        recovery.activate(decision.purpose, now);
    }
    if arriving && transfer_recovery_settled {
        state.transfer_checkpoint = None;
        bounded_push(
            &mut state.history,
            Transition {
                at_micros: now,
                chosen: None,
                outcome: RunnerOutcome::Arrived,
            },
            HISTORY_LIMIT,
        );
    }
    state.chosen = chosen;
    if let (Some(reason), Some(candidate)) =
        (quest_plan.and_then(super::quest_loop::wait_reason), chosen)
    {
        if reason == super::quest_loop::WaitReason::Deferred
            && candidate.id.action == Action::Hold
            && candidate.id.reason == Reason::Quest
        {
            if let Some(recovery) = &mut state.recovery {
                recovery.activate(None, now);
            }
            stop(ctx, me.guid, &mut state);
            state.failure(Failure::NoMovement, now);
            state.chosen = Some(candidate);
            state.retry_candidate = None;
            defer_quest_and_continue(&mut state, now);
            state.save(ctx);
            return;
        }
        if reason == super::quest_loop::WaitReason::ReadLimit
            && candidate.id.action == Action::Move(MoveTarget::Home)
            && candidate.id.reason == Reason::ReturnHome
        {
            let _ = state.refusal_retry_at(Failure::QuestReadLimit, now);
        }
        if matches!(candidate.id.reason, Reason::Quest | Reason::CrowdControl)
            && candidate.id.action == Action::Hold
        {
            let failure = match reason {
                super::quest_loop::WaitReason::MissingTarget => Failure::QuestTargetMissing,
                super::quest_loop::WaitReason::ReadLimit => Failure::QuestReadLimit,
                super::quest_loop::WaitReason::Respawn => Failure::QuestRespawn,
                super::quest_loop::WaitReason::Deferred => Failure::NoMovement,
                super::quest_loop::WaitReason::Controlled => Failure::QuestControlled,
            };
            let preserves_action_retry = candidate.id.reason == Reason::Quest
                && matches!(
                    reason,
                    super::quest_loop::WaitReason::MissingTarget
                        | super::quest_loop::WaitReason::ReadLimit
                );
            let action_retry = state
                .retry_candidate
                .filter(|retry| preserves_action_retry && retry.reason != Reason::Quest)
                .map(|_| (state.retry_count, state.next_eligible_micros));
            if reason == super::quest_loop::WaitReason::Controlled {
                state.last_outcome = RunnerOutcome::Refused(failure);
                state.next_eligible_micros = now.saturating_add(DEFER_INTERVAL);
            } else {
                state.next_eligible_micros = state.refusal_retry_at(failure, now);
            }
            let completed_quest_wait_expired = candidate.id.reason == Reason::Quest
                && matches!(
                    reason,
                    super::quest_loop::WaitReason::MissingTarget
                        | super::quest_loop::WaitReason::ReadLimit
                )
                && state.completed_quest_wait_expired(now);
            if let Some((retry_count, next_eligible_micros)) = action_retry {
                state.retry_count = retry_count;
                state.next_eligible_micros = next_eligible_micros;
            }
            if completed_quest_wait_expired {
                if action_retry.is_none() {
                    state.retry_candidate = None;
                }
                if let Some(recovery) = &mut state.recovery {
                    recovery.activate(None, now);
                }
                stop(ctx, me.guid, &mut state);
                state.chosen = Some(candidate);
                defer_quest_and_continue(&mut state, now);
                if let Some((retry_count, next_eligible_micros)) = action_retry {
                    state.retry_count = retry_count;
                    state.next_eligible_micros =
                        next_eligible_micros.max(state.next_eligible_micros);
                }
                state.save(ctx);
                return;
            }
            state.next_eligible_micros =
                state.next_eligible_micros.max(now.saturating_add(INTERVAL));
            state.save(ctx);
            return;
        }
    }
    if let Some(candidate) = chosen {
        if candidate.id.action == Action::Hold && candidate.id.reason == Reason::Transfer {
            state.failure(Failure::TransferRouteUnavailable, now);
            state.next_eligible_micros = now.saturating_add(DEFER_INTERVAL);
            state.save(ctx);
            return;
        }
        #[cfg(feature = "debug_reducers")]
        profile.phase("execute");
        execute(
            ctx,
            &me,
            &destination,
            candidate,
            &mut state,
            now,
            retained_quest.as_ref(),
        );
    } else if let Some(reason) = decision.refusals.first() {
        state.failure(Failure::Decision(*reason), now);
    }
    state.next_eligible_micros = state.next_eligible_micros.max(now.saturating_add(INTERVAL));
    state.save(ctx);
}

fn execute(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    objective_destination: &Destination,
    candidate: Candidate,
    state: &mut PlayerbotsRunner,
    now: i64,
    quest: Option<&super::quest_catalog::PlayerbotsQuestObjective>,
) {
    match candidate.id.action {
        Action::Hold => {
            if matches!(
                candidate.id.reason,
                Reason::Restricted | Reason::Survival | Reason::CrowdControl
            ) {
                stop(ctx, me.guid, state);
            }
            if candidate.id.reason == Reason::ReturnHome
                && (
                    objective_destination.map_id,
                    objective_destination.instance_id,
                ) != (me.map_id, me.instance_id)
                && state
                    .objective
                    .as_ref()
                    .is_some_and(|o| o.stage != ObjectiveStage::Deferred)
            {
                state.failure(Failure::DestinationUnavailable, now);
                defer(state, now);
                return;
            }
            state.last_outcome = if state
                .objective
                .as_ref()
                .is_some_and(|o| o.stage == ObjectiveStage::Completed)
            {
                RunnerOutcome::Arrived
            } else {
                RunnerOutcome::Waiting
            };
        }
        Action::Move(target) => {
            if let Err(refusal) = crate::actor::sessionless_movement_gate(ctx, me.guid) {
                stop_movement(ctx, me.guid);
                state.foreground = None;
                state.movement_due_micros = i64::MAX;
                state.path_pending = false;
                state.failure(Failure::ActionRefused(refusal.kind), now);
                return;
            }
            let destination = match target {
                MoveTarget::Home => {
                    if candidate.id.reason == Reason::Survival
                        && state
                            .objective
                            .as_ref()
                            .is_some_and(|objective| objective.kind == ObjectiveKind::Quest)
                    {
                        super::quest_catalog::retained(ctx, me.guid)
                            .and_then(|retained| super::quest_loop::safe_position(me, &retained))
                            .map(|safe| Destination {
                                map_id: safe.map_id,
                                instance_id: safe.instance_id,
                                x: safe.x,
                                y: safe.y,
                                z: safe.z,
                                geometry_revision: geometry_revision(ctx, safe.map_id),
                            })
                    } else {
                        Some(objective_destination.clone())
                    }
                }
                MoveTarget::Entity(guid) | MoveTarget::CastingPosition(guid) => {
                    crate::actor::live_entity(ctx, guid)
                        .ok()
                        .map(|e| (crate::actor::position(ctx, &e), e))
                        .map(|(at, e)| Destination {
                            map_id: e.map_id,
                            instance_id: e.instance_id,
                            x: at.x,
                            y: at.y,
                            z: at.z,
                            geometry_revision: geometry_revision(ctx, e.map_id),
                        })
                }
                MoveTarget::GameObject(guid) => {
                    ctx.db
                        .game_gameobject()
                        .guid()
                        .find(guid)
                        .map(|go| Destination {
                            map_id: go.map_id,
                            instance_id: go.instance_id,
                            x: go.x,
                            y: go.y,
                            z: go.z,
                            geometry_revision: geometry_revision(ctx, go.map_id),
                        })
                }
                MoveTarget::RecoveryPosition(identity) => state
                    .recovery
                    .as_ref()
                    .and_then(|recovery| recovery.position(identity)),
                MoveTarget::AreaTrigger(trigger) => crate::actor::area_trigger_route(ctx, trigger)
                    .map(|route| Destination {
                        map_id: route.source_map,
                        instance_id: me.instance_id,
                        x: route.source_x,
                        y: route.source_y,
                        z: route.source_z,
                        geometry_revision: geometry_revision(ctx, route.source_map),
                    }),
            };
            let Some(dest) =
                destination.filter(|d| (d.map_id, d.instance_id) == (me.map_id, me.instance_id))
            else {
                state.failure(Failure::DestinationUnavailable, now);
                if state
                    .objective
                    .as_ref()
                    .is_some_and(|objective| objective.kind != ObjectiveKind::Companion)
                {
                    defer(state, now);
                }
                return;
            };
            if candidate.id.reason == Reason::Survival {
                let _ = crate::actor::stop_attack(ctx, me.guid);
            }
            if movement::retained(ctx, state, candidate, &dest, now) {
                state.last_outcome = RunnerOutcome::Waiting;
                state.movement_due_micros = state
                    .movement_due_micros
                    .min(now.saturating_add(movement::INTERVAL));
                return;
            }
            let due = if state.path_pending {
                state.movement_due_micros.min(now)
            } else {
                now
            };
            state.path_pending = true;
            state.route_expansions = 0;
            let from = crate::actor::position(ctx, me);
            state.foreground = Some(Foreground {
                candidate,
                generation: state.generation,
                map_id: me.map_id,
                instance_id: me.instance_id,
                started_micros: now,
                running: Running::Movement(MovementRun {
                    destination: dest,
                    from_x: from.x,
                    from_y: from.y,
                }),
            });
            state.movement_due_micros = due;
            state.last_outcome = RunnerOutcome::Waiting;
        }
        Action::Cast(CastAction { target, spell }) => {
            stop_movement(ctx, me.guid);
            let queued_swing = super::class_behavior::queues_swing(ctx, spell);
            if queued_swing {
                if let Err(refusal) = actions::attack(ctx, me.guid, target) {
                    state.failure(Failure::ActionRefused(refusal.kind), now);
                    return;
                }
            } else if target != me.guid || !super::class_behavior::combat_buff(ctx, spell) {
                let _ = crate::actor::stop_attack(ctx, me.guid);
            }
            match super::actions::cast(ctx, me.guid, spell, target) {
                Ok(
                    crate::actor::CastStart::Started(handle)
                    | crate::actor::CastStart::Waiting(handle),
                ) => {
                    let mut actual = candidate;
                    actual.id.action = Action::Cast(CastAction {
                        spell: handle.spell_id,
                        target: handle.target_guid,
                    });
                    state.foreground = Some(Foreground {
                        candidate: actual,
                        generation: state.generation,
                        map_id: me.map_id,
                        instance_id: me.instance_id,
                        started_micros: now,
                        running: Running::Cast(handle),
                    });
                    state.last_outcome = RunnerOutcome::Waiting;
                }
                Ok(crate::actor::CastStart::Resolved) => {
                    state.cast_progress = Some(CastProgress {
                        observed_micros: now,
                        scheduled_id: 0,
                        spell,
                        target,
                    });
                    state.last_outcome =
                        RunnerOutcome::CastFinished(crate::actor::CastFinish::Resolved);
                    if state.companion_heal_target_guid == Some(target) {
                        state.companion_heal_target_guid = None;
                    }
                    if state.companion_buff_target_guid == Some(target) {
                        state.companion_buff_target_guid = None;
                    }
                    state.retry_candidate = None;
                }
                Err(reason) => {
                    state.failure(Failure::CastRefused(reason.kind), now);
                    if state.companion_heal_target_guid == Some(target) {
                        state.companion_heal_target_guid = None;
                    }
                    if state.companion_buff_target_guid == Some(target) {
                        state.companion_buff_target_guid = None;
                    }
                    state.retry_candidate = Some(candidate.id);
                    state.next_eligible_micros = now.saturating_add(if state.retry_count >= 3 {
                        DEFER_INTERVAL
                    } else {
                        INTERVAL * i64::from(state.retry_count)
                    });
                }
            }
        }
        Action::Transfer(transfer) => {
            match super::transfer::execute(ctx, state, me, transfer, now) {
                Ok(_) => {}
                Err(failure) => {
                    state.failure(failure, now);
                    state.retry_candidate = Some(candidate.id);
                }
            }
        }
        Action::Attack(target) => {
            if let Ok(target) = crate::actor::live_entity(ctx, target) {
                state.last_target_health = Some(CombatProgress {
                    observed_micros: now,
                    target: target.guid,
                    health: target.health,
                });
            }
            match super::actions::attack(ctx, me.guid, target) {
                Ok(_) => state.last_outcome = RunnerOutcome::Accepted,
                Err(reason) => state.failure(Failure::ActionRefused(reason.kind), now),
            }
        }
        Action::Resurrect => {
            stop(ctx, me.guid, state);
            let result = if me.player_flags & lyracore_shared::constants::player_flags::GHOST != 0 {
                crate::actor::spirit_res(ctx, me.guid)
            } else {
                crate::actor::repop(ctx, me.guid)
            };
            match result {
                Ok(()) => {
                    state.defense_target = None;
                    state.last_target_health = None;
                    state.last_outcome = RunnerOutcome::Accepted;
                }
                Err(_) => state.failure(
                    Failure::ActionRefused(crate::actor::ActionRefusalKind::Other),
                    now,
                ),
            }
        }
        action @ (Action::AcceptQuest(_)
        | Action::TurnInQuest(_)
        | Action::LootCreature(_)
        | Action::UseGameObject(_)
        | Action::LootGameObject(_)) => {
            match super::quest_loop::execute(ctx, me.guid, action, quest) {
                super::quest_loop::StepResult::Completed => {
                    state.last_outcome = RunnerOutcome::Accepted;
                    state.retry_count = 0;
                    state.retry_candidate = None;
                    if let Some(objective) = &mut state.objective {
                        if objective.kind != ObjectiveKind::Quest {
                            objective.last_verified_progress_micros = Some(now);
                        }
                    }
                }
                super::quest_loop::StepResult::Waiting => {
                    state.last_outcome = RunnerOutcome::Waiting;
                }
                super::quest_loop::StepResult::Refused(reason) => {
                    if state.retry_candidate != Some(candidate.id) {
                        state.retry_count = 0;
                    }
                    state.failure(Failure::ActionRefused(reason), now);
                    state.retry_candidate = Some(candidate.id);
                    state.next_eligible_micros = now.saturating_add(if state.retry_count >= 3 {
                        DEFER_INTERVAL
                    } else {
                        INTERVAL * i64::from(state.retry_count)
                    });
                }
            }
        }
    }
}

#[cfg(feature = "debug_reducers")]
pub(super) fn fixture_refuse_quest_candidate(
    ctx: &ReducerContext,
    guid: u64,
    quest: u32,
    target: u64,
) -> Result<(), String> {
    let me = crate::actor::live_entity(ctx, guid)?;
    let mut state = PlayerbotsRunner::load(ctx, guid).ok_or("runner missing")?;
    let destination = state
        .objective
        .as_ref()
        .map(|objective| objective.destination.clone())
        .ok_or("runner objective missing")?;
    let candidate = Candidate {
        id: decision::CandidateId {
            action: Action::AcceptQuest(decision::QuestInteraction { target, quest }),
            reason: Reason::Quest,
            objective: state.objective_sequence,
        },
        priority: 110,
    };
    state.chosen = Some(candidate);
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    execute(ctx, &me, &destination, candidate, &mut state, now, None);
    if !matches!(
        state.last_outcome,
        RunnerOutcome::Refused(Failure::ActionRefused(_))
    ) {
        return Err("quest interaction was not refused".to_string());
    }
    state.save(ctx);
    Ok(())
}

crate::game_hook!(on_character_relocated, fn playerbots_runner_relocated(ctx, payload) {
    let Some(mut state) = PlayerbotsRunner::load(ctx, payload.character_guid) else { return; };
    if !state.foreground.as_ref().is_some_and(|foreground| matches!(foreground.running, Running::Movement(_))) { return; }
    state.foreground = None;
    state.movement_due_micros = i64::MAX;
    state.path_pending = false;
    state.last_outcome = RunnerOutcome::Cancelled;
    state.save(ctx);
});

crate::game_hook!(on_cast_finished, fn playerbots_runner_cast_finished(ctx, payload) {
    let Some(bot) = ctx.db.pkg_playerbots_bot().by_character().filter(payload.caster_guid).next() else { return; };
    if !matches!(bot.controller, Controller::Legacy | Controller::Cohort) { return; }
    let Some(mut state) = PlayerbotsRunner::load(ctx, payload.caster_guid) else { return; };
    let Some(fg) = &state.foreground else { return; };
    let Running::Cast(handle) = &fg.running else { return; };
    if fg.generation != state.generation || handle.scheduled_id != payload.scheduled_id { return; }
    if !ctx.db.game_world_entity().guid().find(payload.caster_guid).is_some_and(|e| (e.map_id, e.instance_id) == (fg.map_id, fg.instance_id)) { return; }
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    if matches!(payload.outcome, crate::actor::CastFinish::Resolved) {
        state.cast_progress = Some(CastProgress { observed_micros: now, scheduled_id: handle.scheduled_id, spell: handle.spell_id, target: handle.target_guid });
        state.retry_candidate = None;
    }
    state.foreground = None;
    if state.companion_heal_target_guid == Some(payload.target_guid) {
        state.companion_heal_target_guid = None;
    }
    if state.companion_buff_target_guid == Some(payload.target_guid) {
        state.companion_buff_target_guid = None;
    }
    state.last_stall_check_micros = now;
    state.last_outcome = RunnerOutcome::CastFinished(payload.outcome.clone());
    state.save(ctx);
});

crate::game_hook!(on_damage_taken, fn playerbots_runner_reconsider_damage(ctx, payload) {
    if payload.attacker_guid == 0 { return; }
    let Some(mut bot) = ctx.db.pkg_playerbots_bot().by_character().filter(payload.target_guid).next() else { return; };
    if !matches!(bot.controller, Controller::Cohort | Controller::RecordOnly) { return; }
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    let mut state = PlayerbotsRunner::load(ctx, payload.target_guid)
        .unwrap_or_else(|| PlayerbotsRunner::initial(payload.target_guid, now));
    let me = ctx.db.game_world_entity().guid().find(payload.target_guid);
    let retain_current = match (me.as_ref(), state.defense_target) {
        (Some(me), Some(guid)) => match defense_target(ctx, me, guid) {
            Ok(Some(_)) => true,
            Ok(None) => false,
            Err(_) => {
                state.failure(Failure::ControlReadLimit, now);
                false
            }
        },
        _ => false,
    };
    if !retain_current {
        state.defense_target = Some(payload.attacker_guid);
    }
    state.save(ctx);
    bot.next_think_micros = bot.next_think_micros.min(now);
    ctx.db.pkg_playerbots_bot().id().update(bot);
});

// Both active controllers use this one invite response. Sharded admission belongs to the Gateway.
crate::game_hook!(on_group_invite, fn playerbots_auto_accept(ctx, payload) {
    let Some(bot) = ctx.db.pkg_playerbots_bot().by_character().filter(payload.target_guid).next() else { return; };
    if !matches!(bot.controller, Controller::Legacy | Controller::Cohort)
        || crate::actor::sessionless_action_gate(ctx, payload.target_guid).is_err()
    {
        return;
    }
    let inviter = crate::actor::character_by_guid(ctx, payload.inviter_guid)
        .map(|character| character.name)
        .unwrap_or_else(|| payload.inviter_guid.to_string());
    match crate::actor::accept_group_invite(ctx, payload.target_guid) {
        Ok(()) => spacetimedb::log::info!(
            "playerbots: bot {} accepted a party invite from {inviter}",
            payload.target_guid
        ),
        Err(refusal) => spacetimedb::log::warn!(
            "playerbots: bot {} could not accept the invite from {inviter}: {refusal}",
            payload.target_guid
        ),
    }
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn early_passes_keep_the_planned_interval() {
        let mut planned = INTERVAL;
        for (turn, early) in [13, 50_000, 1, 0].into_iter().enumerate() {
            let now = (turn as i64 + 1) * INTERVAL - early;
            assert!(planned <= due_through(now));
            planned = next_think(planned, now);
            assert_eq!(planned, (turn as i64 + 2) * INTERVAL);
            assert!(planned > due_through(now));
        }
        assert!(due_through(planned - 50_001) < planned);
        assert_eq!(next_think(i64::MAX, planned), i64::MAX);
    }

    #[test]
    fn travel_tolerates_tick_jitter_but_respects_deferral() {
        let mut state = PlayerbotsRunner::initial(1, 0);
        state.next_eligible_micros = INTERVAL;
        assert!(state.travel_ready(INTERVAL - 13));
        state.next_eligible_micros = DEFER_INTERVAL;
        assert!(!state.travel_ready(DEFER_INTERVAL - 13));
    }

    #[test]
    fn late_passes_keep_the_original_deadline_and_skip_missed_turns() {
        let mut planned = 0;
        for now in [692_977, 1_692_469, 2_567_952] {
            assert!(planned <= due_through(now));
            planned = next_think(planned, now);
            assert!(planned > due_through(now));
        }
        assert_eq!(planned, 3 * INTERVAL);
        assert_eq!(next_think(1, 5_600_000), 6_000_001);
    }
}
