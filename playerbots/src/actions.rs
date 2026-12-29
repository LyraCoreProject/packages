//! Bounded action observations. Acceptance never implies damage or quest credit.

use crate::actor::{CastFinish, CastHandle, CastRefusal, CastStart};
use spacetimedb::{table, ReducerContext, Table};

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionKind {
    Cast,
    Attack,
    Move,
    AcceptQuest,
    TurnInQuest,
    UseGameObject,
    OpenLoot,
    TakeLoot,
    Transfer,
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub enum ActionOutcome {
    AttackAccepted(crate::actor::AttackStart),
    Completed,
    Movement(MovementObservation),
    CastResolved,
    Waiting(CastHandle),
    Refused(crate::actor::ActionRefusal),
    CastRefused(CastRefusal),
    Cancelled,
    Expired,
    TransferAccepted(u64),
}

/// At most one observation per action kind per Character. Repeated waiting retains its start.
#[table(accessor = pkg_playerbots_action, public,
    index(accessor = by_character, btree(columns = [character_guid])))]
pub struct PlayerbotsAction {
    #[primary_key]
    #[auto_inc]
    pub id: u64,
    pub character_guid: u64,
    pub kind: ActionKind,
    pub target_guid: u64,
    pub spell_id: u32,
    pub quest_entry: u32,
    pub cast_id: u64,
    pub outcome: ActionOutcome,
    pub started_micros: i64,
    pub observed_micros: i64,
}

crate::character_owned!(delete, fn sweep_delete_pkg_playerbots_action(ctx, character_guid) {
    forget(ctx, character_guid);
});
crate::character_owned!(not_transported, fn sweep_transfer_pkg_playerbots_action());

/// An observation names casts and units of the body that made it.
pub(super) fn forget(ctx: &ReducerContext, character_guid: u64) {
    let rows = ctx.db.pkg_playerbots_action();
    for row in rows
        .by_character()
        .filter(character_guid)
        .collect::<Vec<_>>()
    {
        rows.id().delete(row.id);
    }
}

pub(super) fn observation(
    ctx: &ReducerContext,
    guid: u64,
    kind: ActionKind,
) -> Option<PlayerbotsAction> {
    ctx.db
        .pkg_playerbots_action()
        .by_character()
        .filter(guid)
        .find(|r| r.kind == kind)
}

fn record(ctx: &ReducerContext, mut row: PlayerbotsAction) {
    let rows = ctx.db.pkg_playerbots_action();
    if let Some(before) = observation(ctx, row.character_guid, row.kind) {
        row.id = before.id;
        if row.cast_id != 0 && row.cast_id == before.cast_id {
            row.started_micros = before.started_micros;
        }
        rows.id().update(row);
    } else {
        rows.insert(row);
    }
}

pub(super) fn attack(
    ctx: &ReducerContext,
    guid: u64,
    target_guid: u64,
) -> Result<crate::actor::AttackStart, crate::actor::ActionRefusal> {
    let result = crate::actor::request_attack(ctx, guid, target_guid);
    let outcome = match &result {
        Ok(accepted) => ActionOutcome::AttackAccepted(*accepted),
        Err(reason) => ActionOutcome::Refused(reason.clone()),
    };
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    record(
        ctx,
        PlayerbotsAction {
            id: 0,
            character_guid: guid,
            kind: ActionKind::Attack,
            target_guid,
            quest_entry: 0,
            spell_id: 0,
            cast_id: 0,
            outcome,
            started_micros: now,
            observed_micros: now,
        },
    );
    result
}

pub(super) fn cast(
    ctx: &ReducerContext,
    guid: u64,
    spell_id: u32,
    target_guid: u64,
) -> Result<CastStart, CastRefusal> {
    let result = crate::actor::request_cast(ctx, guid, spell_id, target_guid);
    let (outcome, cast_id, spell_id, target_guid) = match &result {
        Ok(CastStart::Started(handle) | CastStart::Waiting(handle)) => (
            ActionOutcome::Waiting(handle.clone()),
            handle.scheduled_id,
            handle.spell_id,
            handle.target_guid,
        ),
        Ok(CastStart::Resolved) => (ActionOutcome::CastResolved, 0, spell_id, target_guid),
        Err(reason) => (
            ActionOutcome::CastRefused(reason.clone()),
            0,
            spell_id,
            target_guid,
        ),
    };
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    record(
        ctx,
        PlayerbotsAction {
            id: 0,
            character_guid: guid,
            kind: ActionKind::Cast,
            target_guid,
            quest_entry: 0,
            spell_id,
            cast_id,
            outcome,
            started_micros: now,
            observed_micros: now,
        },
    );
    result
}

pub(super) fn transfer(
    ctx: &ReducerContext,
    guid: u64,
    action: super::decision::TransferAction,
    controller_generation: u64,
) -> Result<u64, crate::actor::ActionRefusal> {
    let result = crate::actor::enter_sessionless_areatrigger(
        ctx,
        guid,
        action.trigger,
        action.destination_map,
        action.destination_instance,
        controller_generation,
    );
    let outcome = match &result {
        Ok(intent) => ActionOutcome::TransferAccepted(*intent),
        Err(refusal) => ActionOutcome::Refused(refusal.clone()),
    };
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    record(
        ctx,
        PlayerbotsAction {
            id: 0,
            character_guid: guid,
            kind: ActionKind::Transfer,
            target_guid: action.destination_instance,
            spell_id: action.trigger,
            quest_entry: action.destination_map,
            cast_id: 0,
            outcome,
            started_micros: now,
            observed_micros: now,
        },
    );
    result
}

crate::game_hook!(on_cast_finished, fn playerbots_cast_finished(ctx, payload) {
    let Some(mut row) = observation(ctx, payload.caster_guid, ActionKind::Cast) else { return; };
    if row.cast_id != payload.scheduled_id { return; }
    row.outcome = match &payload.outcome {
        CastFinish::Resolved => ActionOutcome::CastResolved,
        CastFinish::Refused(reason) => ActionOutcome::CastRefused(reason.clone()),
        CastFinish::Cancelled => ActionOutcome::Cancelled,
        CastFinish::Expired => ActionOutcome::Expired,
    };
    row.observed_micros = ctx.timestamp.to_micros_since_unix_epoch();
    ctx.db.pkg_playerbots_action().id().update(row);
});

fn interaction(
    ctx: &ReducerContext,
    guid: u64,
    giver: u64,
    quest: u32,
    kind: ActionKind,
    result: Result<(), crate::actor::ActionRefusal>,
) -> Result<(), crate::actor::ActionRefusal> {
    let outcome = match &result {
        Ok(()) => ActionOutcome::Completed,
        Err(reason) => ActionOutcome::Refused(reason.clone()),
    };
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    record(
        ctx,
        PlayerbotsAction {
            id: 0,
            character_guid: guid,
            kind,
            target_guid: giver,
            spell_id: 0,
            quest_entry: quest,
            cast_id: 0,
            outcome,
            started_micros: now,
            observed_micros: now,
        },
    );
    result
}

pub(super) fn accept_quest(
    ctx: &ReducerContext,
    guid: u64,
    giver: u64,
    quest: u32,
) -> Result<(), crate::actor::ActionRefusal> {
    interaction(
        ctx,
        guid,
        giver,
        quest,
        ActionKind::AcceptQuest,
        crate::actor::request_accept_quest(ctx, guid, giver, quest),
    )
}

pub(super) fn turn_in_quest(
    ctx: &ReducerContext,
    guid: u64,
    giver: u64,
    quest: u32,
    reward: u32,
) -> Result<(), crate::actor::ActionRefusal> {
    interaction(
        ctx,
        guid,
        giver,
        quest,
        ActionKind::TurnInQuest,
        crate::actor::request_turn_in_quest(ctx, guid, giver, quest, reward),
    )
}

#[cfg_attr(
    not(feature = "debug_reducers"),
    allow(
        dead_code,
        reason = "the catalog executor is driven by its durable debug_reducers fixture"
    )
)]
pub(super) fn use_gameobject(
    ctx: &ReducerContext,
    guid: u64,
    go_guid: u64,
    quest: u32,
    open_chest: bool,
) -> Result<(), crate::actor::ActionRefusal> {
    interaction(
        ctx,
        guid,
        go_guid,
        quest,
        ActionKind::UseGameObject,
        crate::actor::request_use_gameobject(ctx, guid, go_guid),
    )?;
    if open_chest {
        // Request use starts the script. The sessionless Actor operation opens the loot.
        interaction(
            ctx,
            guid,
            go_guid,
            quest,
            ActionKind::OpenLoot,
            crate::actor::use_gameobject(ctx, guid, go_guid).map_err(Into::into),
        )?;
    }
    Ok(())
}

#[cfg_attr(
    not(feature = "debug_reducers"),
    allow(
        dead_code,
        reason = "the catalog executor is driven by its durable debug_reducers fixture"
    )
)]
pub(super) fn open_creature_loot(
    ctx: &ReducerContext,
    guid: u64,
    corpse_guid: u64,
    quest: u32,
) -> Result<(), crate::actor::ActionRefusal> {
    interaction(
        ctx,
        guid,
        corpse_guid,
        quest,
        ActionKind::OpenLoot,
        crate::actor::request_open_creature_loot(ctx, guid, corpse_guid),
    )
}

#[cfg_attr(
    not(feature = "debug_reducers"),
    allow(
        dead_code,
        reason = "the catalog executor is driven by its durable debug_reducers fixture"
    )
)]
pub(super) fn take_loot(
    ctx: &ReducerContext,
    guid: u64,
    source_guid: u64,
    loot_slot: u8,
    quest: u32,
) -> Result<(), crate::actor::ActionRefusal> {
    interaction(
        ctx,
        guid,
        source_guid,
        quest,
        ActionKind::TakeLoot,
        crate::actor::request_take_loot(ctx, guid, source_guid, loot_slot),
    )
}

/// Planning evidence plus progress measured at the next request, never at a proposed endpoint.
#[derive(spacetimedb::SpacetimeType, Clone, Debug)]
pub struct MovementObservation {
    pub map_id: u32,
    pub instance_id: u64,
    pub destination: crate::actor::movement::RoutePoint,
    pub route: crate::actor::movement::RouteStep,
    pub arrived: bool,
    pub last_advance_micros: Option<i64>,
}

pub(super) fn advanced_on_leg(
    route: &crate::actor::movement::RouteStep,
    previous: crate::actor::movement::RoutePoint,
    current: crate::actor::movement::RoutePoint,
) -> bool {
    let dx = route.endpoint.x - route.from.x;
    let dy = route.endpoint.y - route.from.y;
    let length = (dx * dx + dy * dy).sqrt();
    let moved_x = current.x - route.from.x;
    let moved_y = current.y - route.from.y;
    if length > 0.05 {
        let along = (moved_x * dx + moved_y * dy) / length;
        let before = ((previous.x - route.from.x) * dx + (previous.y - route.from.y) * dy) / length;
        let across = (moved_x * dy - moved_y * dx).abs() / length;
        along > before.max(0.0) + 0.05 && along <= length + 0.25 && across <= 0.25
    } else {
        false
    }
}

pub(super) fn movement(
    ctx: &ReducerContext,
    guid: u64,
    map_id: u32,
    instance_id: u64,
    destination: crate::actor::movement::RoutePoint,
    arrived: bool,
    route: crate::actor::movement::RouteStep,
) {
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    let mut last_advance_micros = None;
    if let Some(before) = observation(ctx, guid, ActionKind::Move) {
        if let ActionOutcome::Movement(previous) = before.outcome {
            if previous.map_id == map_id
                && previous.instance_id == instance_id
                && previous.destination == destination
            {
                last_advance_micros =
                    if advanced_on_leg(&previous.route, previous.route.from, route.from) {
                        Some(now)
                    } else {
                        previous.last_advance_micros
                    };
            }
        }
    }
    let outcome = ActionOutcome::Movement(MovementObservation {
        map_id,
        instance_id,
        destination,
        route,
        arrived,
        last_advance_micros,
    });
    record(
        ctx,
        PlayerbotsAction {
            id: 0,
            character_guid: guid,
            kind: ActionKind::Move,
            target_guid: 0,
            spell_id: 0,
            quest_entry: 0,
            cast_id: 0,
            outcome,
            started_micros: now,
            observed_micros: now,
        },
    );
}
