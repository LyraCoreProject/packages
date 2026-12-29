//! Autonomous execution for one retained supported quest.

use super::decision::{Action, ActionNode, MoveTarget, QuestInteraction, QuestLoot, Reason};
use super::quest_catalog::{
    pkg_playerbots_quest_objective, CatalogDestination, CatalogEntityKind, ObjectiveExecutor,
    PlayerbotsQuestObjective, RetainedPosition,
};
use super::PlayerbotsBot;
use crate::tables::{game_corpse_loot, game_gameobject, game_world_entity};
use spacetimedb::ReducerContext;

const SEARCH_RADIUS_YD: f32 = 100.0;
const INTERACTION_RANGE_YD: f32 = 9.0;
const RAW_ENTITY_LIMIT: usize = 96;
const CORPSE_LIMIT: usize = 8;
const CONTROL_TARGET_LIMIT: usize = 12;
const CONTROL_AURA_LIMIT: usize = 64;
const LOOT_ROW_LIMIT: usize = 16;
const SAFE_APPROACH_MIN_YD: f32 = 12.0;
const SAFE_APPROACH_MAX_YD: f32 = 35.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WaitReason {
    MissingTarget,
    ReadLimit,
    Respawn,
    Deferred,
    Controlled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QuestPlan {
    Accept {
        quest: u32,
        giver: u64,
    },
    TurnIn {
        quest: u32,
        giver: u64,
    },
    Attack {
        quest: u32,
        target: u64,
    },
    LootCreature {
        quest: u32,
        corpse: u64,
        slot: u8,
    },
    UseGameObject {
        quest: u32,
        gameobject: u64,
    },
    LootGameObject {
        quest: u32,
        gameobject: u64,
        slot: u8,
    },
    Wait(WaitReason),
}

impl QuestPlan {
    pub(super) fn target(self) -> Option<u64> {
        match self {
            Self::Accept { giver, .. } | Self::TurnIn { giver, .. } => Some(giver),
            Self::Attack { target, .. } => Some(target),
            Self::LootCreature { corpse, .. } => Some(corpse),
            Self::UseGameObject { gameobject, .. } | Self::LootGameObject { gameobject, .. } => {
                Some(gameobject)
            }
            Self::Wait(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StepResult {
    Completed,
    Waiting,
    Refused(crate::actor::ActionRefusalKind),
}

enum Search<T> {
    Found(T),
    Missing,
    Limit,
}

struct EntitySearch {
    rows: Vec<crate::tables::WorldEntity>,
    exhausted: bool,
}

pub(super) enum LiveCreatureTarget {
    Found(crate::tables::WorldEntity),
    Missing,
    ReadLimit,
    Deferred,
    Controlled,
}

enum GameObjectWork {
    Use(u64),
    Loot { guid: u64, slot: u8 },
}

enum GameObjectSearch {
    Found(GameObjectWork),
    Missing,
    Limit,
    Respawn,
}

fn distance_sq(me: crate::actor::Position, x: f32, y: f32, z: f32) -> f32 {
    (me.x - x).powi(2) + (me.y - y).powi(2) + (me.z - z).powi(2)
}

/// How far `unit` is from `me`, where the unit is.
fn unit_distance_sq(
    ctx: &ReducerContext,
    me: crate::actor::Position,
    unit: &crate::tables::WorldEntity,
) -> f32 {
    crate::actor::position(ctx, unit).dist_sq(&me)
}

fn live_giver(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    destination: &CatalogDestination,
) -> bool {
    match destination.kind {
        CatalogEntityKind::Creature => {
            crate::actor::live_entity(ctx, destination.guid).is_ok_and(|giver| {
                !giver.dead
                    && giver.entry == destination.entry
                    && (giver.map_id, giver.instance_id) == (me.map_id, me.instance_id)
            })
        }
        CatalogEntityKind::GameObject => ctx
            .db
            .game_gameobject()
            .guid()
            .find(destination.guid)
            .is_some_and(|giver| {
                giver.template_entry == destination.entry
                    && (giver.map_id, giver.instance_id) == (me.map_id, me.instance_id)
            }),
    }
}

fn search_entities(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    dead: bool,
    mut wanted: impl FnMut(&crate::tables::WorldEntity) -> bool,
    in_reach: impl Fn(crate::actor::Position) -> bool,
) -> EntitySearch {
    use lyracore_shared::spatial::{covering_cell_box, grid_cell_id};

    let me_at = crate::actor::position(ctx, me);
    let (gx0, gx1, gy0, gy1) = covering_cell_box(me_at.x, me_at.y, SEARCH_RADIUS_YD);
    let entities = ctx.db.game_world_entity();
    let mut scanned = 0usize;
    let mut found = Vec::new();
    let mut exhausted = false;
    'search: for gx in gx0..=gx1 {
        // The index packs y as unsigned. Keep signed row order at the scan limit.
        for (low, high) in [(gy0, gy1.min(-1)), (gy0.max(0), gy1)] {
            if low > high {
                continue;
            }
            let cells = grid_cell_id(gx, low)..=grid_cell_id(gx, high);
            let column = entities
                .by_cell()
                .filter((me.map_id, me.instance_id, cells))
                .filter(|entity| entity.entry >= 1);
            // One extra row distinguishes exhaustion from an exact fit.
            for entity in
                super::ordered::first(column, RAW_ENTITY_LIMIT - scanned + 1, |entity| entity.cell)
            {
                if scanned == RAW_ENTITY_LIMIT {
                    exhausted = true;
                    break 'search;
                }
                scanned += 1;
                if entity.dead == dead && wanted(&entity) {
                    let at = crate::actor::position(ctx, &entity);
                    let distance = at.dist_sq(&me_at);
                    if in_reach(at) && distance <= SEARCH_RADIUS_YD * SEARCH_RADIUS_YD {
                        found.push((distance, entity));
                    }
                }
            }
        }
    }
    found.sort_by(|(a, left), (b, right)| a.total_cmp(b).then_with(|| left.guid.cmp(&right.guid)));
    EntitySearch {
        rows: found.into_iter().map(|(_, entity)| entity).collect(),
        exhausted,
    }
}

pub(super) fn live_creature_target(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    entry: u32,
    eligible_work: impl Fn(u64) -> bool,
) -> LiveCreatureTarget {
    let search = search_entities(ctx, me, false, |target| target.entry == entry, |_| true);
    select_live_target(
        ctx,
        me,
        search,
        eligible_work,
        Some(super::goals::pick_salt(ctx, me.guid)),
        None,
    )
}

fn preferred_creature(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    source: &CatalogDestination,
    guid: u64,
) -> Option<crate::tables::WorldEntity> {
    if source.kind == CatalogEntityKind::Creature {
        ctx.db.game_world_entity().guid().find(guid)
    } else {
        None
    }
    .filter(|target| {
        target.entry == source.entry
            && (target.map_id, target.instance_id) == (me.map_id, me.instance_id)
            && unit_distance_sq(ctx, crate::actor::position(ctx, me), target)
                <= SEARCH_RADIUS_YD * SEARCH_RADIUS_YD
    })
}

// After checking life and ownership, grinding depends only on both levels and the template.
pub(super) type GrindTargets = std::collections::BTreeMap<(u32, u32, u32), bool>;

pub(super) fn grind_target(
    ctx: &ReducerContext,
    worthwhile: &mut GrindTargets,
    bot: &PlayerbotsBot,
    me: &crate::tables::WorldEntity,
    preferred: Option<u64>,
    eligible_work: impl Fn(u64) -> bool,
) -> LiveCreatureTarget {
    if (me.map_id, me.instance_id) != (bot.home_map, 0) {
        return LiveCreatureTarget::Missing;
    }
    let leash_sq = super::goals::QUEST_LEASH_YD * super::goals::QUEST_LEASH_YD;
    let search = search_entities(
        ctx,
        me,
        false,
        |target| {
            !target.is_player()
                && target.owner_guid == 0
                && *worthwhile
                    .entry((me.level, target.entry, target.level))
                    .or_insert_with(|| super::goals::grind_target_is_worthwhile(ctx, me, target))
        },
        |at| (at.x - bot.home_x).powi(2) + (at.y - bot.home_y).powi(2) <= leash_sq,
    );
    select_live_target(
        ctx,
        me,
        search,
        eligible_work,
        Some(super::goals::pick_salt(ctx, me.guid)),
        preferred,
    )
}

fn select_live_target(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    search: EntitySearch,
    eligible_work: impl Fn(u64) -> bool,
    salt: Option<u64>,
    preferred: Option<u64>,
) -> LiveCreatureTarget {
    use super::target_claims::Availability;
    use crate::actor::LiveLootTagEligibility as Tag;

    let claims = super::target_claims::TargetClaims::read(ctx, me.guid);
    let attackable = |guid| {
        crate::actor::attack_target_gate(ctx, me, guid)
            .ok()
            .map(|_| crate::actor::live_loot_tag_eligibility(ctx, guid, me.guid))
    };
    let mut blocked = Vec::new();
    let mut deferred = false;
    let mut read_limited = false;
    let eligible = search.rows.into_iter().filter(|target| {
        match claims.availability(ctx, target) {
            Availability::Available => {}
            reason => {
                blocked.push((target.guid, reason));
                return false;
            }
        }
        match attackable(target.guid) {
            Some(Tag::Available) => {
                let eligible = eligible_work(target.guid);
                deferred |= !eligible;
                eligible
            }
            Some(Tag::ReadLimit) => {
                read_limited = true;
                false
            }
            Some(Tag::Foreign) | None => false,
        }
    });
    let mut controlled = false;
    let mut found = Vec::new();
    for (index, target) in eligible.enumerate() {
        if index == CONTROL_TARGET_LIMIT {
            if found.is_empty() {
                return LiveCreatureTarget::ReadLimit;
            }
            break;
        }
        match crate::actor::control_status(ctx, target.guid, CONTROL_AURA_LIMIT) {
            Ok(None) => {
                if preferred == Some(target.guid) {
                    return LiveCreatureTarget::Found(target);
                }
                found.push(target);
                if salt.is_none()
                    || (preferred.is_none() && found.len() == super::goals::PICK_AMONG_NEAREST)
                {
                    break;
                }
            }
            Ok(Some(_)) => controlled = true,
            Err(_) => return LiveCreatureTarget::ReadLimit,
        }
    }
    if !found.is_empty() {
        found.truncate(super::goals::PICK_AMONG_NEAREST);
        let index = salt
            .and_then(|salt| super::goals::pick_index(salt, found.len()))
            .unwrap_or(0);
        return LiveCreatureTarget::Found(found.swap_remove(index));
    }
    // A claim only affects the wait reason if we have no target and could otherwise attack.
    for (guid, reason) in blocked {
        match attackable(guid) {
            Some(Tag::Available) if matches!(reason, Availability::ReadLimit) => {
                return LiveCreatureTarget::ReadLimit
            }
            Some(Tag::Available) => deferred = true,
            Some(Tag::ReadLimit) => return LiveCreatureTarget::ReadLimit,
            Some(Tag::Foreign) | None => {}
        }
    }
    if search.exhausted || read_limited {
        LiveCreatureTarget::ReadLimit
    } else if controlled {
        LiveCreatureTarget::Controlled
    } else if deferred {
        LiveCreatureTarget::Deferred
    } else {
        LiveCreatureTarget::Missing
    }
}

fn wanted_loot_slot(ctx: &ReducerContext, source_guid: u64, item_entry: u32) -> Search<u8> {
    let rows = ctx.db.game_corpse_loot();
    let mut scanned = 0usize;
    for row in rows.by_corpse().filter(source_guid) {
        if scanned == LOOT_ROW_LIMIT {
            return Search::Limit;
        }
        scanned += 1;
        if row.item_entry == item_entry && !row.withheld {
            return Search::Found(row.slot);
        }
    }
    Search::Missing
}

fn entitled_corpse(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    source_entry: u32,
    item_entry: u32,
) -> Search<(u64, u8)> {
    let search = search_entities(
        ctx,
        me,
        true,
        |target| target.entry == source_entry,
        |_| true,
    );
    if search.rows.is_empty() && !search.exhausted {
        return Search::Missing;
    }
    let corpses = search.rows;
    let inconclusive = search.exhausted || corpses.len() > CORPSE_LIMIT;
    for corpse in corpses.into_iter().take(CORPSE_LIMIT) {
        if crate::actor::corpse_access(ctx, me.guid, corpse.guid).is_err() {
            continue;
        }
        match wanted_loot_slot(ctx, corpse.guid, item_entry) {
            Search::Found(slot) => return Search::Found((corpse.guid, slot)),
            Search::Limit => return Search::Limit,
            Search::Missing => {}
        }
    }
    if inconclusive {
        Search::Limit
    } else {
        Search::Missing
    }
}

fn preferred_creature_plan(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    source: &CatalogDestination,
    preferred_guid: u64,
    quest: u32,
    loot_item: Option<u32>,
    eligible_work: &impl Fn(u64) -> bool,
) -> Option<QuestPlan> {
    let preferred = preferred_creature(ctx, me, source, preferred_guid)?;
    if preferred.dead {
        let item = loot_item?;
        if crate::actor::corpse_access(ctx, me.guid, preferred.guid).is_err() {
            return None;
        }
        return match wanted_loot_slot(ctx, preferred.guid, item) {
            Search::Found(slot) => Some(QuestPlan::LootCreature {
                quest,
                corpse: preferred.guid,
                slot,
            }),
            Search::Limit => Some(QuestPlan::Wait(WaitReason::ReadLimit)),
            Search::Missing => None,
        };
    }
    let search = EntitySearch {
        rows: vec![preferred],
        exhausted: false,
    };
    match select_live_target(ctx, me, search, eligible_work, None, Some(preferred_guid)) {
        LiveCreatureTarget::Found(target) => Some(QuestPlan::Attack {
            quest,
            target: target.guid,
        }),
        LiveCreatureTarget::ReadLimit => Some(QuestPlan::Wait(WaitReason::ReadLimit)),
        LiveCreatureTarget::Missing
        | LiveCreatureTarget::Deferred
        | LiveCreatureTarget::Controlled => None,
    }
}

fn creature_plan(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    source: &CatalogDestination,
    active_fight: Option<u64>,
    quest: u32,
    loot_item: Option<u32>,
    eligible_work: &impl Fn(u64) -> bool,
) -> Option<QuestPlan> {
    let preferred = active_fight.unwrap_or(source.guid);
    preferred_creature_plan(ctx, me, source, preferred, quest, loot_item, eligible_work).or_else(
        || {
            (preferred != source.guid)
                .then(|| {
                    preferred_creature_plan(
                        ctx,
                        me,
                        source,
                        source.guid,
                        quest,
                        loot_item,
                        eligible_work,
                    )
                })
                .flatten()
        },
    )
}

fn gameobject_work(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    entry: u32,
    wanted_item: Option<u32>,
) -> GameObjectSearch {
    let me_at = crate::actor::position(ctx, me);
    let (gx0, gx1, gy0, gy1) =
        lyracore_shared::spatial::covering_cell_box(me_at.x, me_at.y, SEARCH_RADIUS_YD);
    let rows = ctx.db.game_gameobject();
    let mut scanned = 0usize;
    let mut matching = Vec::new();
    let mut exhausted = false;
    'cells: for gx in gx0..=gx1 {
        for gy in gy0..=gy1 {
            let cell = lyracore_shared::spatial::grid_cell_id(gx, gy);
            for row in rows.by_cell().filter((me.map_id, me.instance_id, cell)) {
                if scanned == RAW_ENTITY_LIMIT {
                    exhausted = true;
                    break 'cells;
                }
                scanned += 1;
                if row.template_entry != entry
                    || distance_sq(me_at, row.x, row.y, row.z) > SEARCH_RADIUS_YD * SEARCH_RADIUS_YD
                {
                    continue;
                }
                matching.push(row);
            }
        }
    }
    matching.sort_by(|left, right| {
        distance_sq(me_at, left.x, left.y, left.z)
            .total_cmp(&distance_sq(me_at, right.x, right.y, right.z))
            .then_with(|| left.guid.cmp(&right.guid))
    });
    let mut loot_inconclusive = false;
    for row in &matching {
        if let Some(item_entry) = wanted_item {
            match wanted_loot_slot(ctx, row.guid, item_entry) {
                Search::Found(slot) => {
                    return GameObjectSearch::Found(GameObjectWork::Loot {
                        guid: row.guid,
                        slot,
                    });
                }
                Search::Limit => {
                    loot_inconclusive = true;
                    continue;
                }
                Search::Missing => {}
            }
        }
        if row.state == 0 {
            return GameObjectSearch::Found(GameObjectWork::Use(row.guid));
        }
    }
    if exhausted || loot_inconclusive {
        GameObjectSearch::Limit
    } else if matching.is_empty() {
        GameObjectSearch::Missing
    } else {
        GameObjectSearch::Respawn
    }
}

pub(super) fn plan(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    retained: &PlayerbotsQuestObjective,
    active_fight: Option<u64>,
    eligible_fight: impl Fn(u64) -> bool,
) -> QuestPlan {
    let quest = retained.quest_entry;
    let Some(held) = crate::actor::character_quest(ctx, me.guid, quest) else {
        return if live_giver(ctx, me, &retained.destination) {
            QuestPlan::Accept {
                quest,
                giver: retained.destination.guid,
            }
        } else {
            QuestPlan::Wait(WaitReason::MissingTarget)
        };
    };
    if held.rewarded || held.failed {
        return QuestPlan::Wait(WaitReason::MissingTarget);
    }
    if crate::actor::quest_complete(ctx, &held) {
        return if live_giver(ctx, me, &retained.actual_ender) {
            QuestPlan::TurnIn {
                quest,
                giver: retained.actual_ender.guid,
            }
        } else {
            QuestPlan::Wait(WaitReason::MissingTarget)
        };
    }
    let Some(source) = retained.target.source.as_ref() else {
        return QuestPlan::Wait(WaitReason::MissingTarget);
    };
    match retained.target.executor {
        ObjectiveExecutor::Attack => {
            if let Some(plan) =
                creature_plan(ctx, me, source, active_fight, quest, None, &eligible_fight)
            {
                return plan;
            }
            match live_creature_target(ctx, me, source.entry, &eligible_fight) {
                LiveCreatureTarget::Found(target) => QuestPlan::Attack {
                    quest,
                    target: target.guid,
                },
                LiveCreatureTarget::ReadLimit => QuestPlan::Wait(WaitReason::ReadLimit),
                LiveCreatureTarget::Missing => QuestPlan::Wait(WaitReason::MissingTarget),
                LiveCreatureTarget::Deferred => QuestPlan::Wait(WaitReason::Deferred),
                LiveCreatureTarget::Controlled => QuestPlan::Wait(WaitReason::Controlled),
            }
        }
        ObjectiveExecutor::CreatureLoot => {
            if let Some(plan) = creature_plan(
                ctx,
                me,
                source,
                active_fight,
                quest,
                Some(retained.target.target_entry),
                &eligible_fight,
            ) {
                return plan;
            }
            match entitled_corpse(ctx, me, source.entry, retained.target.target_entry) {
                Search::Found((corpse, slot)) => QuestPlan::LootCreature {
                    quest,
                    corpse,
                    slot,
                },
                Search::Limit => {
                    match live_creature_target(ctx, me, source.entry, &eligible_fight) {
                        LiveCreatureTarget::Found(target) => QuestPlan::Attack {
                            quest,
                            target: target.guid,
                        },
                        LiveCreatureTarget::ReadLimit
                        | LiveCreatureTarget::Missing
                        | LiveCreatureTarget::Deferred
                        | LiveCreatureTarget::Controlled => QuestPlan::Wait(WaitReason::ReadLimit),
                    }
                }
                Search::Missing => {
                    match live_creature_target(ctx, me, source.entry, &eligible_fight) {
                        LiveCreatureTarget::Found(target) => QuestPlan::Attack {
                            quest,
                            target: target.guid,
                        },
                        LiveCreatureTarget::ReadLimit => QuestPlan::Wait(WaitReason::ReadLimit),
                        LiveCreatureTarget::Missing => QuestPlan::Wait(WaitReason::MissingTarget),
                        LiveCreatureTarget::Deferred => QuestPlan::Wait(WaitReason::Deferred),
                        LiveCreatureTarget::Controlled => QuestPlan::Wait(WaitReason::Controlled),
                    }
                }
            }
        }
        ObjectiveExecutor::GameObjectLoot => {
            match gameobject_work(ctx, me, source.entry, Some(retained.target.target_entry)) {
                GameObjectSearch::Found(GameObjectWork::Loot { guid, slot }) => {
                    QuestPlan::LootGameObject {
                        quest,
                        gameobject: guid,
                        slot,
                    }
                }
                GameObjectSearch::Found(GameObjectWork::Use(guid)) => QuestPlan::UseGameObject {
                    quest,
                    gameobject: guid,
                },
                GameObjectSearch::Limit => QuestPlan::Wait(WaitReason::ReadLimit),
                GameObjectSearch::Missing => QuestPlan::Wait(WaitReason::MissingTarget),
                GameObjectSearch::Respawn => QuestPlan::Wait(WaitReason::Respawn),
            }
        }
        ObjectiveExecutor::SimpleGameObject => match gameobject_work(ctx, me, source.entry, None) {
            GameObjectSearch::Found(GameObjectWork::Use(guid)) => QuestPlan::UseGameObject {
                quest,
                gameobject: guid,
            },
            GameObjectSearch::Found(GameObjectWork::Loot { .. }) => {
                unreachable!("simple GameObject search does not inspect loot")
            }
            GameObjectSearch::Limit => QuestPlan::Wait(WaitReason::ReadLimit),
            GameObjectSearch::Missing => QuestPlan::Wait(WaitReason::MissingTarget),
            GameObjectSearch::Respawn => QuestPlan::Wait(WaitReason::Respawn),
        },
        ObjectiveExecutor::Talk | ObjectiveExecutor::ProvidedItem => {
            QuestPlan::Wait(WaitReason::MissingTarget)
        }
    }
}

fn node(action: Action, objective: u64) -> ActionNode {
    action_node(action, Reason::Quest, 110, objective)
}

fn action_node(action: Action, reason: Reason, priority: i32, objective: u64) -> ActionNode {
    let mut node = ActionNode::ready(action, reason, priority);
    node.candidate.id.objective = objective;
    node
}

pub(super) fn strategy(
    ctx: &ReducerContext,
    rotation: &mut super::class_behavior::Rotation<'_>,
    me: &crate::tables::WorldEntity,
    plan: QuestPlan,
    objective: u64,
    away: bool,
    travel: ActionNode,
) -> Result<ActionNode, super::companion::RoleReadError> {
    let mut selected = match plan {
        QuestPlan::Attack { target, .. } => super::class_behavior::combat(
            ctx,
            rotation,
            me,
            super::class_behavior::Fight {
                target,
                protecting_ally: false,
                tank_engaged: false,
                fallback: super::class_behavior::FightFallback::Melee,
            },
            objective,
            Reason::Quest,
            110,
        )?,
        QuestPlan::Accept { quest, giver } => node(
            Action::AcceptQuest(QuestInteraction {
                quest,
                target: giver,
            }),
            objective,
        ),
        QuestPlan::TurnIn { quest, giver } => node(
            Action::TurnInQuest(QuestInteraction {
                quest,
                target: giver,
            }),
            objective,
        ),
        QuestPlan::LootCreature {
            quest,
            corpse,
            slot,
        } => node(
            Action::LootCreature(QuestLoot {
                quest,
                target: corpse,
                slot,
            }),
            objective,
        ),
        QuestPlan::UseGameObject { quest, gameobject } => node(
            Action::UseGameObject(QuestInteraction {
                quest,
                target: gameobject,
            }),
            objective,
        ),
        QuestPlan::LootGameObject {
            quest,
            gameobject,
            slot,
        } => node(
            Action::LootGameObject(QuestLoot {
                quest,
                target: gameobject,
                slot,
            }),
            objective,
        ),
        QuestPlan::Wait(WaitReason::Controlled) => {
            let mut hold = ActionNode::ready(Action::Hold, Reason::CrowdControl, 750);
            hold.candidate.id.objective = objective;
            hold
        }
        QuestPlan::Wait(_) => node(Action::Hold, objective),
    };
    let me_at = crate::actor::position(ctx, me);
    let in_interaction_range = match plan {
        QuestPlan::Attack { .. } | QuestPlan::Wait(_) => true,
        QuestPlan::Accept { giver, .. } | QuestPlan::TurnIn { giver, .. } => {
            if let Ok(target) = crate::actor::live_entity(ctx, giver) {
                unit_distance_sq(ctx, me_at, &target) <= INTERACTION_RANGE_YD * INTERACTION_RANGE_YD
            } else if let Some(target) = ctx.db.game_gameobject().guid().find(giver) {
                distance_sq(me_at, target.x, target.y, target.z)
                    <= INTERACTION_RANGE_YD * INTERACTION_RANGE_YD
            } else {
                false
            }
        }
        QuestPlan::LootCreature { corpse, .. } => ctx
            .db
            .game_world_entity()
            .guid()
            .find(corpse)
            .is_some_and(|target| {
                unit_distance_sq(ctx, me_at, &target) <= INTERACTION_RANGE_YD * INTERACTION_RANGE_YD
            }),
        QuestPlan::UseGameObject { gameobject, .. }
        | QuestPlan::LootGameObject { gameobject, .. } => ctx
            .db
            .game_gameobject()
            .guid()
            .find(gameobject)
            .is_some_and(|target| {
                distance_sq(me_at, target.x, target.y, target.z)
                    <= INTERACTION_RANGE_YD * INTERACTION_RANGE_YD
            }),
    };
    if !in_interaction_range {
        let approach = match plan {
            QuestPlan::Accept { giver, .. } | QuestPlan::TurnIn { giver, .. } => {
                if crate::actor::live_entity(ctx, giver).is_ok() {
                    MoveTarget::Entity(giver)
                } else {
                    MoveTarget::GameObject(giver)
                }
            }
            QuestPlan::LootCreature { corpse, .. } => MoveTarget::Entity(corpse),
            QuestPlan::UseGameObject { gameobject, .. }
            | QuestPlan::LootGameObject { gameobject, .. } => MoveTarget::GameObject(gameobject),
            QuestPlan::Attack { .. } | QuestPlan::Wait(_) => {
                unreachable!("attack and wait plans do not need an interaction approach")
            }
        };
        selected
            .prerequisites
            .insert(0, node(Action::Move(approach), objective));
    }
    if away
        && matches!(
            plan,
            QuestPlan::Wait(
                WaitReason::MissingTarget | WaitReason::ReadLimit | WaitReason::Respawn
            )
        )
    {
        selected.prerequisites.insert(0, travel);
    }
    Ok(selected)
}

pub(super) fn execute(ctx: &ReducerContext, actor: u64, action: Action) -> StepResult {
    let result = match action {
        Action::AcceptQuest(interaction) => {
            super::actions::accept_quest(ctx, actor, interaction.target, interaction.quest)
        }
        Action::TurnInQuest(interaction) => {
            super::actions::turn_in_quest(ctx, actor, interaction.target, interaction.quest, 0)
        }
        Action::LootCreature(loot) => {
            super::actions::open_creature_loot(ctx, actor, loot.target, loot.quest).and_then(|()| {
                super::actions::take_loot(ctx, actor, loot.target, loot.slot, loot.quest)
            })
        }
        Action::UseGameObject(interaction) => {
            super::actions::use_gameobject(ctx, actor, interaction.target, interaction.quest)
        }
        Action::LootGameObject(loot) => {
            super::actions::take_loot(ctx, actor, loot.target, loot.slot, loot.quest)
        }
        _ => return StepResult::Waiting,
    };
    match result {
        Ok(()) => StepResult::Completed,
        Err(refusal) => StepResult::Refused(refusal.kind),
    }
}

pub(super) fn wait_reason(plan: QuestPlan) -> Option<WaitReason> {
    match plan {
        QuestPlan::Wait(reason) => Some(reason),
        _ => None,
    }
}

pub(super) fn observe_safe_position(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    retained: &PlayerbotsQuestObjective,
) -> Option<RetainedPosition> {
    let source = retained.target.source.as_ref()?;
    let area = retained.work_area.as_ref()?;
    if (source.map_id, source.instance_id) != (me.map_id, me.instance_id)
        || (area.map_id, area.instance_id) != (me.map_id, me.instance_id)
    {
        return None;
    }
    let me_at = crate::actor::position(ctx, me);
    let distance = distance_sq(me_at, source.x, source.y, source.z).sqrt();
    let margin = SAFE_APPROACH_MAX_YD;
    if !(SAFE_APPROACH_MIN_YD..=SAFE_APPROACH_MAX_YD).contains(&distance)
        || me_at.x < area.min_x - margin
        || me_at.x > area.max_x + margin
        || me_at.y < area.min_y - margin
        || me_at.y > area.max_y + margin
    {
        return None;
    }
    let safe = RetainedPosition {
        map_id: me.map_id,
        instance_id: me.instance_id,
        x: me_at.x,
        y: me_at.y,
        z: me_at.z,
    };
    let rows = ctx.db.pkg_playerbots_quest_objective();
    let mut current = rows.character_guid().find(me.guid)?;
    if current.runner_objective_identity != retained.runner_objective_identity {
        return None;
    }
    current.safe_position = Some(safe.clone());
    rows.character_guid().update(current);
    Some(safe)
}

pub(super) fn invalidate_safe_position(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    retained: &mut PlayerbotsQuestObjective,
) {
    let Some(safe) = retained.safe_position.as_ref() else {
        return;
    };
    if (safe.map_id, safe.instance_id) == (me.map_id, me.instance_id) {
        return;
    }
    let rows = ctx.db.pkg_playerbots_quest_objective();
    let Some(mut current) = rows.character_guid().find(me.guid) else {
        retained.safe_position = None;
        return;
    };
    if current.runner_objective_identity == retained.runner_objective_identity
        && current
            .safe_position
            .as_ref()
            .is_some_and(|safe| (safe.map_id, safe.instance_id) != (me.map_id, me.instance_id))
    {
        current.safe_position = None;
        rows.character_guid().update(current);
    }
    retained.safe_position = None;
}

pub(super) fn safe_position(
    me: &crate::tables::WorldEntity,
    retained: &PlayerbotsQuestObjective,
) -> Option<RetainedPosition> {
    retained
        .safe_position
        .as_ref()
        .filter(|safe| (safe.map_id, safe.instance_id) == (me.map_id, me.instance_id))
        .cloned()
}
