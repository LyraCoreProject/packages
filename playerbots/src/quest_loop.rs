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
// Core adds model radii to five yards. Packages cannot read those radii.
const INTERACTION_RANGE_YD: f32 = 5.0;
const QUEST_OBJECT_RANGE_YD: f32 = 5.55556;
const RANGE_MARGIN_YD: f32 = 0.05;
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

#[derive(Clone, Copy, Debug)]
pub(super) enum QuestPlan {
    Interact {
        action: Action,
        approach: MoveTarget,
        distance_sq: f32,
    },
    Attack {
        target: u64,
    },
    Wait(WaitReason),
}

impl QuestPlan {
    pub(super) fn target(self) -> Option<u64> {
        match self {
            Self::Attack { target } => Some(target),
            Self::Interact {
                approach: MoveTarget::Entity(guid) | MoveTarget::GameObject(guid),
                ..
            } => Some(guid),
            _ => None,
        }
    }
}

fn interaction_node(
    action: Action,
    approach: MoveTarget,
    distance_sq: f32,
    objective: u64,
    retry: Option<super::runner::RangeRetry>,
) -> ActionNode {
    let mut interaction = node(action, objective);
    let retry = retry.filter(|retry| retry.id == interaction.candidate.id);
    let radius = interaction_range(action, approach, retry.is_some());
    if distance_sq > radius * radius || retry.is_some_and(|retry| !retry.moved) {
        interaction
            .prerequisites
            .push(node(Action::Move(approach), objective));
    }
    interaction
}

fn interaction_range(action: Action, approach: MoveTarget, retry: bool) -> f32 {
    if retry {
        return 1.0;
    }
    let radius = match (action, approach) {
        (Action::AcceptQuest(_) | Action::TurnInQuest(_), MoveTarget::GameObject(_)) => {
            QUEST_OBJECT_RANGE_YD
        }
        _ => INTERACTION_RANGE_YD,
    };
    radius - RANGE_MARGIN_YD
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

fn giver_plan(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    destination: &CatalogDestination,
    quest: u32,
    action: fn(QuestInteraction) -> Action,
) -> QuestPlan {
    let target = destination.guid;
    let action = action(QuestInteraction { target, quest });
    let here = (me.map_id, me.instance_id);
    let missing = QuestPlan::Wait(WaitReason::MissingTarget);
    match destination.kind {
        CatalogEntityKind::Creature => {
            let Ok(giver) = crate::actor::live_entity(ctx, target) else {
                return missing;
            };
            if giver.dead
                || giver.entry != destination.entry
                || (giver.map_id, giver.instance_id) != here
            {
                return missing;
            }
            QuestPlan::Interact {
                action,
                approach: MoveTarget::Entity(target),
                distance_sq: unit_distance_sq(ctx, crate::actor::position(ctx, me), &giver),
            }
        }
        CatalogEntityKind::GameObject => {
            let Some(giver) = ctx.db.game_gameobject().guid().find(target) else {
                return missing;
            };
            if giver.template_entry != destination.entry
                || (giver.map_id, giver.instance_id) != here
            {
                return missing;
            }
            QuestPlan::Interact {
                action,
                approach: MoveTarget::GameObject(target),
                distance_sq: distance_sq(
                    crate::actor::position(ctx, me),
                    giver.x,
                    giver.y,
                    giver.z,
                ),
            }
        }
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

fn loot_corpse(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    corpse: &crate::tables::WorldEntity,
    quest: u32,
    slot: u8,
) -> QuestPlan {
    QuestPlan::Interact {
        action: Action::LootCreature(QuestLoot {
            quest,
            target: corpse.guid,
            slot,
        }),
        approach: MoveTarget::Entity(corpse.guid),
        distance_sq: unit_distance_sq(ctx, crate::actor::position(ctx, me), corpse),
    }
}

fn entitled_corpse(
    ctx: &ReducerContext,
    me: &crate::tables::WorldEntity,
    source_entry: u32,
    item_entry: u32,
    quest: u32,
) -> Search<QuestPlan> {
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
            Search::Found(slot) => {
                return Search::Found(loot_corpse(ctx, me, &corpse, quest, slot))
            }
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
            Search::Found(slot) => Some(loot_corpse(ctx, me, &preferred, quest, slot)),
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
    quest: u32,
    wanted_item: Option<u32>,
) -> QuestPlan {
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
        let target = row.guid;
        let interaction = |action| QuestPlan::Interact {
            action,
            approach: MoveTarget::GameObject(target),
            distance_sq: distance_sq(me_at, row.x, row.y, row.z),
        };
        if let Some(item_entry) = wanted_item {
            match wanted_loot_slot(ctx, target, item_entry) {
                Search::Found(slot) => {
                    return interaction(Action::LootGameObject(QuestLoot {
                        quest,
                        target,
                        slot,
                    }));
                }
                Search::Limit => {
                    loot_inconclusive = true;
                    continue;
                }
                Search::Missing => {}
            }
        }
        if row.state == 0 {
            return interaction(Action::UseGameObject(QuestInteraction { quest, target }));
        }
    }
    QuestPlan::Wait(if exhausted || loot_inconclusive {
        WaitReason::ReadLimit
    } else if matching.is_empty() {
        WaitReason::MissingTarget
    } else {
        WaitReason::Respawn
    })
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
        return giver_plan(ctx, me, &retained.destination, quest, Action::AcceptQuest);
    };
    if held.rewarded || held.failed {
        return QuestPlan::Wait(WaitReason::MissingTarget);
    }
    if crate::actor::quest_complete(ctx, &held) {
        return giver_plan(ctx, me, &retained.actual_ender, quest, Action::TurnInQuest);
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
            match entitled_corpse(ctx, me, source.entry, retained.target.target_entry, quest) {
                Search::Found(plan) => plan,
                Search::Limit => {
                    match live_creature_target(ctx, me, source.entry, &eligible_fight) {
                        LiveCreatureTarget::Found(target) => QuestPlan::Attack {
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
        ObjectiveExecutor::GameObjectLoot => gameobject_work(
            ctx,
            me,
            source.entry,
            quest,
            Some(retained.target.target_entry),
        ),
        ObjectiveExecutor::SimpleGameObject => gameobject_work(ctx, me, source.entry, quest, None),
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
    state: &super::runner::PlayerbotsRunner,
    away: bool,
    travel: ActionNode,
) -> Result<ActionNode, super::companion::RoleReadError> {
    let objective = state.objective_sequence;
    let mut selected = match plan {
        QuestPlan::Attack { target } => super::class_behavior::combat(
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
        QuestPlan::Interact {
            action,
            approach,
            distance_sq,
        } => interaction_node(
            action,
            approach,
            distance_sq,
            objective,
            state.range_retry(),
        ),
        QuestPlan::Wait(WaitReason::Controlled) => {
            let mut hold = ActionNode::ready(Action::Hold, Reason::CrowdControl, 750);
            hold.candidate.id.objective = objective;
            hold
        }
        QuestPlan::Wait(_) => node(Action::Hold, objective),
    };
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

pub(super) fn execute(
    ctx: &ReducerContext,
    actor: u64,
    action: Action,
    retained: Option<&PlayerbotsQuestObjective>,
) -> StepResult {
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
            let chest = retained.is_some_and(|objective| {
                objective.quest_entry == interaction.quest
                    && objective.target.executor == ObjectiveExecutor::GameObjectLoot
            });
            super::actions::use_gameobject(ctx, actor, interaction.target, interaction.quest, chest)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quest_interaction_approaches_before_the_request_and_closes_in_after_a_refusal() {
        let step = QuestInteraction {
            quest: 12,
            target: 42,
        };
        let giver = Action::AcceptQuest(step);
        let use_object = Action::UseGameObject(step);
        for (action, approach) in [
            (giver, MoveTarget::Entity(42)),
            (use_object, MoveTarget::GameObject(42)),
        ] {
            let far = interaction_node(action, approach, 5.2_f32.powi(2), 7, None);
            assert_eq!(
                far.prerequisites[0].candidate.id.action,
                Action::Move(approach)
            );
            let near = interaction_node(action, approach, 4.0_f32.powi(2), 7, None);
            assert!(near.prerequisites.is_empty());
            let mut refusal = super::super::runner::RangeRetry {
                id: near.candidate.id,
                moved: false,
            };
            assert_eq!(
                interaction_node(action, approach, 0.25, 7, Some(refusal)).prerequisites[0]
                    .candidate
                    .id
                    .action,
                Action::Move(approach)
            );
            refusal.moved = true;
            let retry = Some(refusal);
            assert_eq!(
                interaction_node(action, approach, 16.0, 7, retry)
                    .prerequisites
                    .len(),
                1
            );
            assert!(interaction_node(action, approach, 0.25, 7, retry)
                .prerequisites
                .is_empty());
            assert!(interaction_node(action, approach, 16.0, 8, retry)
                .prerequisites
                .is_empty());
        }
        let quest_object =
            interaction_node(giver, MoveTarget::GameObject(42), 5.2_f32.powi(2), 7, None);
        assert!(quest_object.prerequisites.is_empty());
    }
}
