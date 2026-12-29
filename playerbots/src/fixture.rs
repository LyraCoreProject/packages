#![cfg(feature = "debug_reducers")]
#![expect(
    clippy::disallowed_fields,
    reason = "debug fixtures stage and assert stored rows"
)]

//! Deterministic staging for private, per-test durable databases.
//! Staging replaces shared rotation configuration and is not safe in a shared World Shard.

mod target_claims;

use super::{
    pkg_playerbots_bot, pkg_playerbots_companion_order, pkg_playerbots_kit, pkg_playerbots_runner,
    PlayerbotsBot,
};
use super::{pkg_playerbots_personality, pkg_playerbots_rotation};
use crate::tables::{
    game_account, game_character, game_creature_spawn, game_creature_template, game_group,
    game_group_member, game_quest_objective, game_quest_template,
};
use crate::tables::{
    game_aura, game_creature_spline, game_global_cooldown, game_melee_attack, game_spell,
    game_spell_effect, game_threat, game_world_entity,
};
use crate::tables::{game_group_member_partition, game_group_roster_revision};
use crate::tables::{game_spell_group, SpellGroup};
use spacetimedb::{reducer, ReducerContext, Table, TimeDuration};

const HEAL: u32 = 5_090_100;
const CHANNEL_HEAL: u32 = 5_090_104;
const COMPANION_GROUP: u64 = 5_090_300;
const ROLES_GROUP: u64 = 5_098_000;
const ROLES_PRIEST_TRAINER: u32 = 5_098_200;
const ROLES_FORTITUDE_OFFERING: u64 = 5_098_201;
const ROLES_WARRIOR_TRAINER: u32 = 5_098_202;
const ROLES_TAUNT_OFFERING: u64 = 5_098_203;
const COMPLETED_QUEST_EFFECT_LIFETIME_MICROS: i64 = 120_000_000;

/// Stage starter class decisions on a private Shard, retaining the shipped rotations.
#[reducer]
pub fn playerbots_fixture_class_stage(
    ctx: &ReducerContext,
    guid: u64,
    leader_guid: u64,
    grouped: bool,
    fighting: bool,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    crate::package::fixture::require_no_imported_content(ctx)?;
    playerbots_fixture_prepare(ctx)?;
    playerbots_fixture_runner_stage(ctx, guid, false)?;
    let mut strike = ctx
        .db
        .game_spell()
        .spell_id()
        .find(355)
        .ok_or("seed Taunt missing")?;
    strike.spell_id = 78;
    strike.name = "Heroic Strike".into();
    strike.spell_level = 1;
    strike.range_yd = 5;
    strike.cost = 150;
    strike.stances = 0;
    ctx.db.game_spell().spell_id().delete(78);
    ctx.db.game_spell().insert(strike);
    let mut effect = ctx
        .db
        .game_spell_effect()
        .by_spell()
        .filter(355u32)
        .next()
        .ok_or("seed Taunt effect missing")?;
    effect.id = 78u64 << 2;
    effect.spell_id = 78;
    effect.effect_index = 0;
    effect.kind = crate::actor::E_NEXT_SWING;
    effect.base_points = 11;
    effect.target = crate::actor::T_TARGET_ENEMY;
    ctx.db.game_spell_effect().id().delete(effect.id);
    ctx.db.game_spell_effect().insert(effect);
    let mut shout = ctx
        .db
        .game_spell()
        .spell_id()
        .find(6673)
        .ok_or("seed Shout missing")?;
    shout.cost = 100;
    shout.duration_ms = 120_000;
    ctx.db.game_spell().spell_id().update(shout);
    let mut me = crate::actor::live_entity(ctx, guid)?;
    me.level = 1;
    me.health = me.max_health;
    me.max_power = 1000;
    me.power = 400;
    me.update(ctx);
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    if bot.class == super::class::PRIEST {
        super::quest_catalog_fixture::stage_loopback_smite(ctx)?;
    }
    for spell in match bot.class {
        super::class::WARRIOR => vec![78, 6673],
        super::class::PRIEST => vec![2050, 585, 1243],
        super::class::MAGE => vec![133, 168],
        _ => return Err("unsupported fixture class".into()),
    } {
        crate::package::fixture::learn_spell(ctx, guid, spell);
    }
    let leader = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(leader_guid)
        .next()
        .ok_or("leader bot missing")?;
    ctx.db.pkg_playerbots_bot().id().delete(leader.id);
    crate::actor::set_sessionless_action_consent(ctx, leader_guid, true);
    companion_unit(ctx, leader_guid, 1201.0, 1200.0, 100)?;
    if grouped {
        let members = vec![leader_guid, guid];
        let partitions = fixture_group_partitions(ctx, ROLES_GROUP, &members)?;
        let raid_slots = vec![0; members.len()];
        crate::package::fixture::sync_group_mirror(
            ctx,
            ROLES_GROUP,
            leader_guid,
            0,
            2,
            0,
            members,
            crate::package::fixture::SessionActor {
                guid: leader_guid,
                ownership: None,
            },
            partitions,
            1,
            0,
            raid_slots,
        )?;
    }
    let enemy = companion_creature(ctx, 5_098_090, 1203.0, 1200.0, 50.0, None)?;
    let mut target = crate::actor::live_entity(ctx, enemy)?;
    target.level = 1;
    target.health = 10_000;
    target.max_health = 10_000;
    target.update(ctx);
    playerbots_fixture_runner_select_cohort(ctx, guid)?;
    // Keep equipment and supply work out of the explicitly staged decision window.
    use super::pkg_playerbots_provisioning;
    if let Some(mut profile) = ctx
        .db
        .pkg_playerbots_provisioning()
        .character_guid()
        .find(guid)
    {
        profile.armed_level = 1;
        profile.next_repair_micros = i64::MAX;
        ctx.db
            .pkg_playerbots_provisioning()
            .character_guid()
            .update(profile);
    }
    if fighting {
        crate::package::fixture::enter_combat(ctx, guid);
        playerbots_fixture_runner_damage_and_park(ctx, guid, enemy, 1)?;
        if grouped {
            playerbots_fixture_roles_select(ctx, leader_guid, enemy)?;
        }
    }
    Ok(())
}

/// Hold a queued strike until the next explicit decision has been inspected.
#[reducer]
pub fn playerbots_fixture_class_hold_queue(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let enemy = (0xF130u64 << 48) | (5_098_090u64 << 24) | 1;
    crate::actor::request_attack(ctx, guid, enemy).map_err(|refusal| format!("{refusal:?}"))?;
    crate::package::fixture::enter_combat(ctx, guid);
    let mut me = crate::actor::live_entity(ctx, guid)?;
    me.next_swing_spell = 78;
    me.power = 200;
    me.base_attack_time_ms = 60_000;
    me.update(ctx);
    let mut attack = ctx
        .db
        .game_melee_attack()
        .attacker_guid()
        .find(guid)
        .ok_or("attack missing")?;
    attack.last_swing_ms = (ctx.timestamp.to_micros_since_unix_epoch() / 1000) as u32;
    crate::tables::MeleeAttack::update(ctx, attack);
    Ok(())
}

/// Observe the buff's cost inside its transaction, before regeneration or incoming hits can run.
#[reducer]
pub fn playerbots_fixture_class_shout_pass(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let before = crate::actor::live_entity(ctx, guid)?.power;
    playerbots_fixture_runner_pass_once(ctx, guid)?;
    let after = crate::actor::live_entity(ctx, guid)?.power;
    if before.checked_sub(100) != Some(after)
        || !ctx
            .db
            .game_aura()
            .by_target()
            .filter(guid)
            .take(65)
            .any(|aura| aura.spell_id == 6673)
    {
        return Err(format!(
            "Battle Shout did not apply with its 10-rage cost: {before} -> {after}"
        ));
    }
    Ok(())
}

/// Move the fixture's human stand-in onto an Account no other private party member uses before
/// exercising the authenticated Gateway Actor Gate.
#[reducer]
pub fn playerbots_fixture_orders_account(
    ctx: &ReducerContext,
    leader_guid: u64,
    account_id: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if ctx.db.game_account().id().find(account_id).is_none() {
        return Err("order fixture account missing".to_string());
    }
    let mut leader =
        crate::actor::character_by_guid(ctx, leader_guid).ok_or("order fixture leader missing")?;
    let party_members: Vec<_> = ctx
        .db
        .game_group_member()
        .by_group()
        .filter(&ROLES_GROUP)
        .take(lyracore_shared::group::GROUP_MAX_MEMBERS + 1)
        .collect();
    if party_members.len() > lyracore_shared::group::GROUP_MAX_MEMBERS {
        return Err("order fixture private party exceeds its member bound".to_string());
    }
    let party_uses_account = party_members
        .into_iter()
        .filter(|member| member.character_guid != leader_guid)
        .map(|member| {
            crate::actor::character_by_guid(ctx, member.character_guid)
                .ok_or("order fixture party Character missing")
        })
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .any(|character| character.account_id == account_id);
    if party_uses_account {
        return Err("order fixture private party already uses account".to_string());
    }
    leader.account_id = account_id;
    ctx.db.game_character().guid().update(leader);
    Ok(())
}

/// Replace only the private role fixture's Group mirror to model departure or leadership loss.
#[reducer]
#[allow(clippy::too_many_arguments)]
pub fn playerbots_fixture_orders_party(
    ctx: &ReducerContext,
    warrior_guid: u64,
    priest_guid: u64,
    mage_guid: u64,
    leader_guid: u64,
    mode: u8,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    orders_party(
        ctx,
        warrior_guid,
        priest_guid,
        mage_guid,
        leader_guid,
        mode,
        crate::package::fixture::SessionActor {
            guid: leader_guid,
            ownership: None,
        },
    )
}

/// Replace the private role fixture's Group mirror through the current authenticated leader.
#[reducer]
#[allow(clippy::too_many_arguments)]
pub fn playerbots_fixture_orders_party_as(
    ctx: &ReducerContext,
    warrior_guid: u64,
    priest_guid: u64,
    mage_guid: u64,
    leader_guid: u64,
    mode: u8,
    request_actor: crate::package::fixture::SessionActor,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if ctx
        .db
        .game_group()
        .group_id()
        .find(ROLES_GROUP)
        .is_none_or(|group| group.leader_guid != request_actor.guid)
    {
        return Err("order fixture party change requires its current leader".to_string());
    }
    orders_party(
        ctx,
        warrior_guid,
        priest_guid,
        mage_guid,
        leader_guid,
        mode,
        request_actor,
    )
}

fn orders_party(
    ctx: &ReducerContext,
    warrior_guid: u64,
    priest_guid: u64,
    mage_guid: u64,
    leader_guid: u64,
    mode: u8,
    request_actor: crate::package::fixture::SessionActor,
) -> Result<(), String> {
    let (leader, members) = match mode {
        0 => (
            leader_guid,
            vec![leader_guid, warrior_guid, priest_guid, mage_guid],
        ),
        1 => (leader_guid, vec![leader_guid, priest_guid, mage_guid]),
        2 => (
            mage_guid,
            vec![leader_guid, warrior_guid, priest_guid, mage_guid],
        ),
        3 => (leader_guid, vec![leader_guid, warrior_guid, mage_guid]),
        _ => return Err("unknown order fixture party mode".to_string()),
    };
    let roster_revision = ctx
        .db
        .game_group_roster_revision()
        .group_id()
        .find(ROLES_GROUP)
        .ok_or("order fixture roster revision missing")?
        .revision
        .checked_add(1)
        .ok_or("order fixture roster revision exhausted")?;
    let mut partitions: Vec<_> = ctx
        .db
        .game_group_member_partition()
        .by_group()
        .filter(&ROLES_GROUP)
        .take(lyracore_shared::group::GROUP_MAX_MEMBERS * 2 + 1)
        .collect();
    if partitions.len() > lyracore_shared::group::GROUP_MAX_MEMBERS * 2 {
        return Err("order fixture party partition history exceeds its bound".to_string());
    }
    let mut next_membership = partitions
        .iter()
        .map(|partition| partition.membership_revision)
        .max()
        .unwrap_or(0);
    for partition in &mut partitions {
        let included = members.contains(&partition.character_guid);
        if partition.member_active && !included {
            partition.member_active = false;
            partition.state = crate::actor::PartyPartitionState::Unknown;
        } else if !partition.member_active && included {
            next_membership = next_membership
                .checked_add(1)
                .ok_or("order fixture membership revision exhausted")?;
            partition.membership_revision = next_membership;
            partition.member_active = true;
            partition.state = crate::actor::PartyPartitionState::Known;
        }
    }
    if members.iter().any(|guid| {
        !partitions
            .iter()
            .any(|partition| partition.character_guid == *guid && partition.member_active)
    }) {
        return Err("order fixture member partition missing".to_string());
    }
    let effective_members: Vec<_> = partitions
        .iter()
        .filter(|partition| partition.member_active)
        .map(|partition| (partition.membership_revision, partition.character_guid))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .map(|(_, guid)| guid)
        .collect();
    let raid_slots = vec![0; effective_members.len()];
    crate::package::fixture::sync_group_mirror(
        ctx,
        ROLES_GROUP,
        leader,
        0,
        2,
        0,
        effective_members,
        request_actor,
        partitions,
        roster_revision,
        0,
        raid_slots,
    )
}

/// Give each private multi-shard role fixture a distinct set of Character names.
#[reducer]
pub fn playerbots_fixture_orders_names(
    ctx: &ReducerContext,
    warrior_guid: u64,
    priest_guid: u64,
    mage_guid: u64,
    leader_guid: u64,
    namespace: u8,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let names = match namespace {
        0 => ["Cmdsrcwar", "Cmdsrcpri", "Cmdsrcmag", "Cmdsrclead"],
        1 => ["Cmdtgtwar", "Cmdtgtpri", "Cmdtgtmag", "Cmdtgtlead"],
        2 => ["Cmddstwar", "Cmddstpri", "Cmddstmag", "Cmddstlead"],
        _ => return Err("unknown order fixture name namespace".to_string()),
    };
    let character_guids = [warrior_guid, priest_guid, mage_guid, leader_guid];
    if character_guids
        .iter()
        .enumerate()
        .any(|(index, guid)| character_guids[index + 1..].contains(guid))
    {
        return Err("order fixture naming requires distinct Characters".to_string());
    }
    let staged: Vec<_> = character_guids
        .iter()
        .zip(names)
        .enumerate()
        .map(|(index, (guid, name))| {
            let name = name.to_string();
            let is_bot = ctx
                .db
                .pkg_playerbots_bot()
                .by_character()
                .filter(*guid)
                .next()
                .is_some();
            let is_fixture_leader = index == 3
                && !is_bot
                && ctx
                    .db
                    .game_group_member()
                    .by_group()
                    .filter(&ROLES_GROUP)
                    .any(|member| member.character_guid == *guid);
            if !(is_bot || is_fixture_leader) {
                return Err("order fixture Character is outside the private role party".to_string());
            }
            let character = crate::actor::character_by_guid(ctx, *guid)
                .ok_or_else(|| "order fixture Character missing".to_string())?;
            if crate::actor::character_by_name(ctx, &name).is_some_and(|held| held.guid != *guid) {
                return Err(format!("order fixture name '{name}' is already in use"));
            }
            Ok((character, name))
        })
        .collect::<Result<_, String>>()?;
    for (mut character, name) in staged {
        character.name = name;
        ctx.db.game_character().guid().update(character);
    }
    Ok(())
}

/// Remove one private party member's live body while retaining its Character and Group membership.
#[reducer]
pub fn playerbots_fixture_orders_remove_member_body(
    ctx: &ReducerContext,
    character_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if !ctx
        .db
        .game_group_member()
        .by_group()
        .filter(&ROLES_GROUP)
        .any(|member| member.character_guid == character_guid)
    {
        return Err("order fixture Character is outside the private role party".to_string());
    }
    crate::package::fixture::remove_live_character(ctx, character_guid)
}

/// Change only one private role-fixture enemy to exercise exact-target death and partition Gates.
#[reducer]
pub fn playerbots_fixture_orders_target_state(
    ctx: &ReducerContext,
    target_guid: u64,
    mode: u8,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let entities = ctx.db.game_world_entity();
    let mut target = entities
        .guid()
        .find(target_guid)
        .filter(|entity| (5_098_001..=5_098_003).contains(&entity.entry))
        .ok_or("order fixture target is outside the reserved role entries")?;
    match mode {
        0 => {
            target.health = 0;
            target.dead = true;
            let mut spawn = ctx
                .db
                .game_creature_spawn()
                .guid()
                .find(target_guid)
                .ok_or("order fixture target spawn missing")?;
            spawn.respawn_at = crate::package::fixture::timer_never(ctx);
            spawn.despawn_at = crate::package::fixture::timer_never(ctx);
            ctx.db.game_creature_spawn().guid().update(spawn);
        }
        1 => target.map_id = target.map_id.saturating_add(1),
        2 => {
            target.map_id = 0;
            target.instance_id = 0;
            target.health = target.max_health;
            target.dead = false;
        }
        _ => return Err("unknown order fixture target mode".to_string()),
    }
    target.update(ctx);
    Ok(())
}

/// Recreate one reserved role-fixture enemy after the missing-target command case.
#[reducer]
pub fn playerbots_fixture_orders_restore_target(
    ctx: &ReducerContext,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let entry = ((target_guid >> 24) & 0x00ff_ffff) as u32;
    let (x, y) = match entry {
        5_098_001 => (1208.0, 1200.0),
        5_098_002 => (1210.0, 1203.0),
        5_098_003 => (1212.0, 1197.0),
        _ => return Err("order fixture target is outside the reserved role entries".to_string()),
    };
    let guid = companion_creature(ctx, entry, x, y, 50.0, None)?;
    if guid != target_guid {
        return Err("order fixture target guid does not match its reserved entry".to_string());
    }
    let entities = ctx.db.game_world_entity();
    let mut target = entities
        .guid()
        .find(guid)
        .ok_or("order fixture target restore failed")?;
    target.max_health = 1_000;
    target.health = 1_000;
    target.update(ctx);
    Ok(())
}

/// Move one private role-fixture Character between partitions for command routing evidence.
#[reducer]
pub fn playerbots_fixture_orders_partition(
    ctx: &ReducerContext,
    character_guid: u64,
    map_id: u32,
    instance_id: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if crate::actor::character_by_guid(ctx, character_guid).is_none() {
        return Err("order fixture Character missing".to_string());
    }
    let entities = ctx.db.game_world_entity();
    let mut entity = entities
        .guid()
        .find(character_guid)
        .ok_or("order fixture Character body missing")?;
    entity.map_id = map_id;
    entity.instance_id = instance_id;
    entity.update(ctx);
    Ok(())
}

/// Deliver one queued command through the production unsharded phases, then either park the
/// admitted bot or run exactly one normal runner pass before parking it.
#[reducer]
pub fn playerbots_fixture_orders_drive(
    ctx: &ReducerContext,
    intent_id: u64,
    claim_token: u64,
    bot_guid: u64,
    run_once: bool,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    crate::actor::fixture_command_drive(ctx, intent_id, claim_token)?;
    let _applied = ctx
        .db
        .pkg_playerbots_companion_order()
        .character_guid()
        .find(bot_guid)
        .filter(|state| {
            state
                .history
                .last()
                .is_some_and(|record| record.intent_id == intent_id)
        })
        .ok_or("order fixture command did not apply")?;
    if run_once {
        runner_due_for(ctx, bot_guid)?;
        super::runner::pass(ctx);
    }
    runner_park_for(ctx, bot_guid)
}

fn fixture_group_partitions(
    ctx: &ReducerContext,
    group_id: u64,
    members: &[u64],
) -> Result<Vec<crate::tables::GroupMemberPartition>, String> {
    let partitions = ctx.db.game_group_member_partition();
    members
        .iter()
        .enumerate()
        .map(|(index, character_guid)| {
            partitions.character_guid().delete(*character_guid);
            let entity = crate::actor::live_entity(ctx, *character_guid)?;
            Ok(crate::tables::GroupMemberPartition {
                character_guid: *character_guid,
                group_id,
                membership_revision: index as u64 + 1,
                member_active: true,
                map_id: entity.map_id,
                instance_id: entity.instance_id,
                locator_revision: 1,
                state: crate::actor::PartyPartitionState::Known,
            })
        })
        .collect()
}

#[reducer]
pub fn playerbots_fixture_prepare(ctx: &ReducerContext) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let bots: Vec<PlayerbotsBot> = ctx.db.pkg_playerbots_bot().iter().collect();
    let bot_guids: Vec<_> = bots.iter().map(|bot| bot.character_guid).collect();
    for mut bot in bots {
        bot.next_think_micros = i64::MAX;
        ctx.db
            .game_creature_spline()
            .guid()
            .delete(bot.character_guid);
        let mut entity = crate::actor::live_entity(ctx, bot.character_guid)?;
        entity.health = 1;
        entity.x = 1200.0;
        entity.y = 1200.0;
        entity.z = 50.0;
        let (gx, gy) = lyracore_shared::spatial::grid_cell(entity.x, entity.y);
        entity.grid_x = gx;
        entity.grid_y = gy;
        entity.cell = lyracore_shared::spatial::grid_cell_id(gx, gy);
        entity.update(ctx);
        ctx.db.pkg_playerbots_bot().id().update(bot);
    }
    let mut spell = ctx
        .db
        .game_spell()
        .spell_id()
        .find(2050)
        .ok_or("seed heal missing")?;
    spell.spell_id = HEAL;
    spell.cast_time_ms = 5000;
    spell.cost = 0;
    spell.cooldown_ms = 0;
    ctx.db.game_spell().spell_id().delete(HEAL);
    ctx.db.game_spell().insert(spell);
    for mut effect in ctx
        .db
        .game_spell_effect()
        .by_spell()
        .filter(2050u32)
        .collect::<Vec<_>>()
    {
        effect.spell_id = HEAL;
        effect.id = ((HEAL as u64) << 2) | effect.effect_index as u64;
        effect.target = crate::actor::T_TARGET_ALLY;
        ctx.db.game_spell_effect().id().delete(effect.id);
        ctx.db.game_spell_effect().insert(effect);
    }
    for guid in bot_guids {
        crate::package::fixture::learn_spell(ctx, guid, HEAL);
    }
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_cast(
    ctx: &ReducerContext,
    caster: u64,
    target: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let _ = super::actions::cast(ctx, caster, HEAL, target);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_resume(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    bot.next_think_micros = 0;
    ctx.db.pkg_playerbots_bot().id().update(bot);
    let mut personality = ctx
        .db
        .pkg_playerbots_personality()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("personality missing")?;
    personality.flee_at_pct = 0;
    ctx.db.pkg_playerbots_personality().id().update(personality);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_cancel(
    ctx: &ReducerContext,
    guid: u64,
    expired: bool,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if let Some(cast) = crate::actor::pending_cast(ctx, guid) {
        if expired {
            crate::actor::expire_cast_attempt(
                ctx,
                guid,
                cast.scheduled_id,
                ctx.timestamp.to_micros_since_unix_epoch(),
            );
        } else {
            crate::actor::cancel_cast_attempt(ctx, guid, cast.scheduled_id);
        }
    }
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_position(ctx: &ReducerContext, guid: u64, x: f32) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut entity = crate::actor::live_entity(ctx, guid)?;
    entity.x = x;
    let (gx, gy) = lyracore_shared::spatial::grid_cell(entity.x, entity.y);
    entity.grid_x = gx;
    entity.grid_y = gy;
    entity.cell = lyracore_shared::spatial::grid_cell_id(gx, gy);
    // A pending spline must not restore the position this fixture replaces.
    ctx.db.game_creature_spline().guid().delete(guid);
    entity.update(ctx);
    Ok(())
}

fn companion_unit(
    ctx: &ReducerContext,
    guid: u64,
    x: f32,
    y: f32,
    health_pct: u32,
) -> Result<(), String> {
    let mut entity = crate::actor::live_entity(ctx, guid)?;
    entity.x = x;
    entity.y = y;
    entity.z = 50.0;
    entity.health = (entity.max_health.saturating_mul(health_pct) / 100).max(1);
    let (gx, gy) = lyracore_shared::spatial::grid_cell(entity.x, entity.y);
    entity.grid_x = gx;
    entity.grid_y = gy;
    entity.cell = lyracore_shared::spatial::grid_cell_id(gx, gy);
    entity.update(ctx);
    Ok(())
}

fn companion_creature_guid(entry: u32) -> u64 {
    (0xF130u64 << 48) | ((u64::from(entry)) << 24) | 1
}

fn companion_creature(
    ctx: &ReducerContext,
    entry: u32,
    x: f32,
    y: f32,
    z: f32,
    faction_template: Option<u32>,
) -> Result<u64, String> {
    let guid = companion_creature_guid(entry);
    let mut template = ctx
        .db
        .game_creature_template()
        .entry()
        .find(51000)
        .ok_or("seed creature missing")?;
    template.entry = entry;
    if let Some(faction_template) = faction_template {
        template.faction_template = faction_template;
    }
    template.aggro_range = 0;
    ctx.db.game_creature_template().entry().delete(entry);
    let template = ctx.db.game_creature_template().insert(template);
    let spawn = crate::tables::CreatureSpawn {
        has_addon: false,
        visibility_mod: 0.0,
        guid,
        entry,
        map_id: 0,
        x,
        y,
        z,
        orientation: 0.0,
        respawn_at: ctx.timestamp,
        despawn_at: ctx.timestamp,
        movement_type: 0,
        respawn_secs: 60,
        life_seq: 1,
        instance_id: 0,
        source_guid: 0,
        wander_distance: 0.0,
        respawn_max_secs: 0,
        spawn_flags: 0,
        stand_state: 0,
        sheath_state: 1,
        emote_state: 0,
        mount_display_id: -1,
        aura_1: 0,
        aura_2: 0,
        aura_3: 0,
        aura_4: 0,
        health_percent: 100,
        mana_percent: 100,
    };
    ctx.db.game_creature_spawn().guid().delete(guid);
    let spawn = ctx.db.game_creature_spawn().insert(spawn);
    crate::package::fixture::despawn_creature_entity(ctx, guid);
    crate::package::fixture::insert_creature_entity(
        ctx,
        crate::package::fixture::build_creature_entity(&spawn, &template, 0, 0),
    );
    Ok(guid)
}

/// Stage one human-led party from otherwise durable spawned Characters.
#[reducer]
pub fn playerbots_fixture_companion_stage(
    ctx: &ReducerContext,
    companion_guid: u64,
    leader_guid: u64,
    ally_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut companion = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(companion_guid)
        .next()
        .ok_or("companion bot missing")?;
    let leader_bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(leader_guid)
        .next()
        .ok_or("leader bot missing")?;
    ctx.db.pkg_playerbots_bot().id().delete(leader_bot.id);
    companion.next_think_micros = i64::MAX;
    let (class, role) = (companion.class, companion.role);
    ctx.db.pkg_playerbots_bot().id().update(companion);
    companion_unit(ctx, companion_guid, 1200.0, 1200.0, 100)?;
    companion_unit(ctx, leader_guid, 1220.0, 1200.0, 100)?;
    companion_unit(ctx, ally_guid, 1222.0, 1200.0, 100)?;
    companion_creature(ctx, 5_090_302, 1204.0, 1204.0, 50.0, None)?;
    let rotations = ctx.db.pkg_playerbots_rotation();
    for row in rotations
        .by_class_role()
        .filter((class, role))
        .collect::<Vec<_>>()
    {
        rotations.id().delete(row.id);
    }
    rotations.insert(super::PlayerbotsRotation {
        id: 0,
        class,
        role,
        priority: 0,
        spell_id: HEAL,
        condition: super::cond::ALLY_HP_BELOW_PCT,
        threshold_pct: 80,
    });
    let mut personality = ctx
        .db
        .pkg_playerbots_personality()
        .by_character()
        .filter(companion_guid)
        .next()
        .ok_or("companion personality missing")?;
    personality.flee_at_pct = 0;
    personality.heal_at_pct = 80;
    ctx.db.pkg_playerbots_personality().id().update(personality);
    let members = vec![leader_guid, companion_guid, ally_guid];
    let partitions = fixture_group_partitions(ctx, COMPANION_GROUP, &members)?;
    let raid_slots = vec![0; members.len()];
    crate::package::fixture::sync_group_mirror(
        ctx,
        COMPANION_GROUP,
        leader_guid,
        0,
        2,
        0,
        members,
        crate::package::fixture::SessionActor {
            guid: leader_guid,
            ownership: None,
        },
        partitions,
        1,
        0,
        raid_slots,
    )?;
    Ok(())
}

/// Turn a staged private Group into a Raid of up to 40 members. `members` keeps the staged order
/// so every member keeps its membership revision. `raid_slots[n]` is `members[n]`'s Raid Slot
/// byte. Each Character in `fillers` stands in for a human: its bot row goes, it returns to full
/// health, and it waits away from the fixture's fights.
#[reducer]
pub fn playerbots_fixture_raid_mirror(
    ctx: &ReducerContext,
    group_id: u64,
    leader_guid: u64,
    members: Vec<u64>,
    raid_slots: Vec<u8>,
    fillers: Vec<u64>,
    request_actor: crate::package::fixture::SessionActor,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if ![COMPANION_GROUP, ROLES_GROUP].contains(&group_id) {
        return Err("raid fixture names a Group outside the private fixtures".to_string());
    }
    if members.len() > lyracore_shared::group::RAID_MAX_MEMBERS {
        return Err("raid fixture exceeds the Raid member bound".to_string());
    }
    let roster_revision = ctx
        .db
        .game_group_roster_revision()
        .group_id()
        .find(group_id)
        .ok_or("raid fixture roster revision missing")?
        .revision
        .checked_add(1)
        .ok_or("raid fixture roster revision exhausted")?;
    if raid_slots.len() != members.len() {
        return Err("raid fixture needs one Raid Slot per member".to_string());
    }
    let mut subgroup_sizes = [0usize; lyracore_shared::group::RAID_SUBGROUPS as usize];
    for byte in &raid_slots {
        let slot = lyracore_shared::group::RaidSlot::from_wire(*byte)
            .ok_or("raid fixture has an invalid Raid Slot")?;
        let size = &mut subgroup_sizes[usize::from(slot.subgroup())];
        *size += 1;
        if *size > lyracore_shared::group::SUBGROUP_SIZE {
            return Err("raid fixture overfills a Subgroup".to_string());
        }
    }
    for (index, guid) in fillers.iter().enumerate() {
        if !members.contains(guid) {
            return Err("raid fixture filler is not a member".to_string());
        }
        let bots = ctx.db.pkg_playerbots_bot();
        let rows: Vec<_> = bots.by_character().filter(*guid).collect();
        if rows.is_empty() {
            return Err("raid fixture filler has no bot row".to_string());
        }
        for bot in rows {
            bots.id().delete(bot.id);
        }
        // A filler that thought before this reducer ran may hold movement, a cast or an attack.
        playerbots_fixture_cancel(ctx, *guid, false)?;
        ctx.db.game_creature_spline().guid().delete(*guid);
        crate::tables::MeleeAttack::delete(ctx, *guid);
        companion_unit(ctx, *guid, 1240.0 + index as f32, 1230.0, 100)?;
    }
    let partitions = fixture_group_partitions(ctx, group_id, &members)?;
    crate::package::fixture::sync_group_mirror(
        ctx,
        group_id,
        leader_guid,
        0,
        2,
        0,
        members,
        request_actor,
        partitions,
        roster_revision,
        1,
        raid_slots,
    )
}

/// Stage the supported level-5 Warrior, Priest, and Mage around one human-led party. The fourth
/// spawned Character stands in for the human leader after its bot roster row is removed.
#[reducer]
pub fn playerbots_fixture_roles_stage(
    ctx: &ReducerContext,
    warrior_guid: u64,
    priest_guid: u64,
    mage_guid: u64,
    leader_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    for (guid, class, role) in [
        (warrior_guid, super::class::WARRIOR, super::ROLE_TANK),
        (priest_guid, super::class::PRIEST, super::ROLE_HEALER),
        (mage_guid, super::class::MAGE, super::ROLE_DPS),
    ] {
        let mut bot = ctx
            .db
            .pkg_playerbots_bot()
            .by_character()
            .filter(guid)
            .next()
            .ok_or_else(|| format!("role fixture bot {guid} missing"))?;
        if (bot.class, bot.role) != (class, role) {
            return Err(format!(
                "role fixture bot {guid} has the wrong class or role"
            ));
        }
        let entity = crate::actor::live_entity(ctx, guid)?;
        if entity.level != 5 {
            return Err(format!(
                "role fixture supports level 5, got {}",
                entity.level
            ));
        }
        bot.next_think_micros = i64::MAX;
        ctx.db.pkg_playerbots_bot().id().update(bot);
        let mut personality = ctx
            .db
            .pkg_playerbots_personality()
            .by_character()
            .filter(guid)
            .next()
            .ok_or("role fixture personality missing")?;
        personality.flee_at_pct = 0;
        ctx.db.pkg_playerbots_personality().id().update(personality);
    }
    let leader = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(leader_guid)
        .next()
        .ok_or("role fixture leader missing")?;
    ctx.db.pkg_playerbots_bot().id().delete(leader.id);
    crate::actor::set_sessionless_action_consent(ctx, leader_guid, true);

    companion_unit(ctx, warrior_guid, 1200.0, 1200.0, 100)?;
    companion_unit(ctx, priest_guid, 1198.0, 1200.0, 100)?;
    companion_unit(ctx, mage_guid, 1180.0, 1200.0, 100)?;
    companion_unit(ctx, leader_guid, 1202.0, 1200.0, 100)?;
    for (entry, x, y) in [
        (5_098_001, 1208.0, 1200.0),
        (5_098_002, 1210.0, 1203.0),
        (5_098_003, 1212.0, 1197.0),
    ] {
        let guid = companion_creature(ctx, entry, x, y, 50.0, None)?;
        let mut entity = crate::actor::live_entity(ctx, guid)?;
        entity.max_health = 1_000;
        entity.health = 1_000;
        entity.update(ctx);
    }
    let members = vec![leader_guid, warrior_guid, priest_guid, mage_guid];
    let partitions = fixture_group_partitions(ctx, ROLES_GROUP, &members)?;
    let raid_slots = vec![0; members.len()];
    crate::package::fixture::sync_group_mirror(
        ctx,
        ROLES_GROUP,
        leader_guid,
        0,
        2,
        0,
        members,
        crate::package::fixture::SessionActor {
            guid: leader_guid,
            ownership: None,
        },
        partitions,
        1,
        0,
        raid_slots,
    )?;
    for guid in [warrior_guid, priest_guid, mage_guid] {
        super::runner::playerbots_select_controller(ctx, guid, super::Controller::Frozen)?;
        super::runner::playerbots_select_controller(ctx, guid, super::Controller::Cohort)?;
        runner_park_for(ctx, guid)?;
    }
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_roles_select(
    ctx: &ReducerContext,
    leader_guid: u64,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut leader = crate::actor::live_entity(ctx, leader_guid)?;
    leader.target_guid = target_guid;
    leader.update(ctx);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_roles_move(
    ctx: &ReducerContext,
    guid: u64,
    x: f32,
    y: f32,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    companion_unit(ctx, guid, x, y, 100)
}

/// Narrow Taunt's curated header for the short-range movement repair verification.
#[reducer]
pub fn playerbots_fixture_roles_short_taunt(ctx: &ReducerContext) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut taunt = ctx
        .db
        .game_spell()
        .spell_id()
        .find(355)
        .ok_or("role fixture Taunt header missing")?;
    if taunt.name != "Taunt" || taunt.spell_level != 10 {
        return Err("role fixture requires the reconciled curated Taunt header".to_string());
    }
    taunt.range_yd = 8;
    ctx.db.game_spell().spell_id().update(taunt);
    Ok(())
}

const OVERFLOW_ENEMY_ENTRY: u32 = 5_098_010;

fn overflow_enemy_guid() -> u64 {
    companion_creature_guid(OVERFLOW_ENEMY_ENTRY)
}

/// Stage one oversized role read. Reserved ids let the paired clear reducer restore this fixture.
/// Kinds 4 and 5 put 80 and 81 threat sources on one enemy, `guid` among them.
#[reducer]
pub fn playerbots_fixture_roles_overflow(
    ctx: &ReducerContext,
    guid: u64,
    kind: u8,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("role fixture bot missing")?;
    playerbots_fixture_roles_clear_overflow(ctx)?;
    match kind {
        0 => {
            let rows = ctx.db.pkg_playerbots_rotation();
            let existing = rows.by_class_role().filter((bot.class, bot.role)).count();
            for index in existing..13 {
                rows.insert(super::PlayerbotsRotation {
                    id: 0,
                    class: bot.class,
                    role: bot.role,
                    priority: 250,
                    spell_id: 5_098_500 + index as u32,
                    condition: super::cond::ALWAYS,
                    threshold_pct: 0,
                });
            }
        }
        1 => {
            let now = ctx.timestamp;
            let expires_at = now
                .checked_add(TimeDuration::from_micros(3_600_000_000))
                .unwrap_or(now);
            for index in 0..65 {
                crate::tables::Aura {
                    modifier_mask_high: 0,
                    id: 0,
                    target_guid: guid,
                    caster_guid: guid,
                    spell_id: 5_098_600 + index,
                    slot: index as u8,
                    level: 1,
                    flags: 0,
                    applied_at: now,
                    expires_at,
                    effect_id: 0,
                    eff_kind: 0,
                    amount: 0,
                    eff_p0: 0,
                    eff_p0_kind: 0,
                    eff_p1: 0,
                    period_ms: 0,
                    amount_remaining: 0,
                    stacks: 1,
                    next_tick_micros: 0,
                    channel_target: 0,
                    enters_combat: false,
                    proc_flags: 0,
                    proc_chance: 0,
                    proc_ppm: 0.0,
                    proc_ex: 0,
                    proc_school_mask: 0,
                    proc_family_name: 0,
                    proc_family_flags: 0,
                    proc_charges: 0,
                    proc_icd_ms: 0,
                    proc_ready_micros: 0,
                }
                .insert(ctx);
            }
        }
        2 => {
            for index in 0..63 {
                ctx.db.game_spell_group().insert(SpellGroup {
                    id: 0,
                    group_id: 2,
                    spell_id: 5_098_700 + index,
                    power_rank: 0,
                });
            }
        }
        3 => {
            for index in 0..25 {
                ctx.db.game_threat().insert(crate::tables::ThreatEntry {
                    current_victim: false,
                    millionths: 0,
                    temporary_threat: 0,
                    id: 0,
                    creature_guid: 5_098_800 + index,
                    source_guid: guid,
                    threat: 1,
                });
            }
        }
        4 | 5 => {
            let enemy = companion_creature(ctx, OVERFLOW_ENEMY_ENTRY, 1216.0, 1200.0, 50.0, None)?;
            let sources = if kind == 4 { 80 } else { 81 };
            ctx.db.game_threat().insert(crate::tables::ThreatEntry {
                current_victim: false,
                millionths: 0,
                temporary_threat: 0,
                id: 0,
                creature_guid: enemy,
                source_guid: guid,
                threat: 1,
            });
            for index in 1..sources {
                ctx.db.game_threat().insert(crate::tables::ThreatEntry {
                    current_victim: false,
                    millionths: 0,
                    temporary_threat: 0,
                    id: 0,
                    creature_guid: enemy,
                    source_guid: 5_098_900 + index,
                    threat: 1,
                });
            }
        }
        _ => return Err("unknown role overflow fixture kind".to_string()),
    }
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_roles_clear_overflow(ctx: &ReducerContext) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let rotations = ctx.db.pkg_playerbots_rotation();
    for row in rotations
        .iter()
        .filter(|row| (5_098_500..5_098_600).contains(&row.spell_id) && row.priority == 250)
        .collect::<Vec<_>>()
    {
        rotations.id().delete(row.id);
    }
    let auras = ctx.db.game_aura();
    for row in auras
        .iter()
        .filter(|row| (5_098_600..5_098_665).contains(&row.spell_id))
        .collect::<Vec<_>>()
    {
        crate::tables::Aura::delete(ctx, row.id);
    }
    let groups = ctx.db.game_spell_group();
    for row in groups
        .iter()
        .filter(|row| (5_098_700..5_098_763).contains(&row.spell_id))
        .collect::<Vec<_>>()
    {
        groups.id().delete(row.id);
    }
    let threats = ctx.db.game_threat();
    for row in threats
        .iter()
        .filter(|row| (5_098_800..5_098_825).contains(&row.creature_guid))
        .collect::<Vec<_>>()
    {
        threats.id().delete(row.id);
    }
    let enemy = overflow_enemy_guid();
    for row in threats.by_creature().filter(&enemy).collect::<Vec<_>>() {
        threats.id().delete(row.id);
    }
    crate::package::fixture::despawn_creature_entity(ctx, enemy);
    ctx.db.game_creature_spawn().guid().delete(enemy);
    ctx.db
        .game_creature_template()
        .entry()
        .delete(OVERFLOW_ENEMY_ENTRY);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_roles_engage(
    ctx: &ReducerContext,
    leader_guid: u64,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    crate::actor::request_attack(ctx, leader_guid, target_guid)
        .map(|_| ())
        .map_err(|refusal| format!("leader attack refused: {refusal:?}"))
}

#[reducer]
pub fn playerbots_fixture_roles_enemy_engage(
    ctx: &ReducerContext,
    enemy_guid: u64,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    crate::actor::request_attack(ctx, enemy_guid, target_guid)
        .map(|_| ())
        .map_err(|refusal| format!("enemy attack refused: {refusal:?}"))
}

/// Arm a fixed attack row and run one RecordOnly pass atomically, before combat ticks can advance it.
#[reducer]
pub fn playerbots_fixture_roles_record_only_attack(
    ctx: &ReducerContext,
    guid: u64,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    if bot.controller != super::Controller::RecordOnly {
        return Err("role fixture requires RecordOnly controller".to_string());
    }
    crate::tables::MeleeAttack::delete(ctx, guid);
    crate::tables::MeleeAttack::insert(
        ctx,
        crate::tables::MeleeAttack {
            chase_failed: false,
            chase_sample: None,
            rout_remaining_ms: None,
            rout_resume_ms: 0,
            unreachable_since_ms: 0,
            attacker_guid: guid,
            target_guid,
            last_swing_ms: 4_242,
            ranged_spell_id: 0,
            last_offhand_swing_ms: 2_121,
            rout_ends_ms: 0,
            pursuit_ends_ms: 0,
            leash_x: 0.0,
            leash_y: 0.0,
            swing_error: 0,
            swing_check_ms: 0,
            swing_interval_ms: 0,
            offhand_swing_interval_ms: 0,
        },
    );
    runner_due_for(ctx, guid)?;
    super::runner::pass(ctx);
    runner_park_for(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_roles_despawn(
    ctx: &ReducerContext,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    crate::package::fixture::despawn_creature_entity(ctx, target_guid);
    Ok(())
}

/// Apply one of the core's seeded control verification spells through the real aura pipeline.
#[reducer]
pub fn playerbots_fixture_roles_control(
    ctx: &ReducerContext,
    caster_guid: u64,
    target_guid: u64,
    spell_id: u32,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if !(50_020..=50_023).contains(&spell_id) {
        return Err("role fixture control spell must be 50020 through 50023".to_string());
    }
    let caster = crate::actor::live_entity(ctx, caster_guid)?;
    crate::package::fixture::cast_triggered(
        ctx,
        caster_guid,
        spell_id,
        caster.level as u8,
        target_guid,
    )
}

/// Begin a real cast bar for the seeded control verification. This catches the interval before the
/// aura lands, when damage assistance would break the incoming control.
#[reducer]
pub fn playerbots_fixture_roles_begin_control(
    ctx: &ReducerContext,
    caster_guid: u64,
    target_guid: u64,
    spell_id: u32,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if !(50_020..=50_023).contains(&spell_id) {
        return Err("role fixture control spell must be 50020 through 50023".to_string());
    }
    let mut spell = ctx
        .db
        .game_spell()
        .spell_id()
        .find(spell_id)
        .ok_or("control fixture spell missing")?;
    spell.cast_time_ms = 5_000;
    ctx.db.game_spell().spell_id().update(spell);
    crate::package::fixture::learn_spell(ctx, caster_guid, spell_id);
    crate::actor::request_cast(ctx, caster_guid, spell_id, target_guid)
        .map(|_| ())
        .map_err(|refusal| format!("control cast refused: {refusal:?}"))
}

#[reducer]
pub fn playerbots_fixture_roles_clear_control(
    ctx: &ReducerContext,
    caster_guid: u64,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if let Some(cast) = crate::actor::pending_cast(ctx, caster_guid) {
        crate::actor::cancel_cast_attempt(ctx, caster_guid, cast.scheduled_id);
    }
    let auras = ctx.db.game_aura();
    for aura in auras.by_target().filter(&target_guid).collect::<Vec<_>>() {
        if aura.eff_kind == crate::actor::A_CONTROL {
            crate::tables::Aura::delete(ctx, aura.id);
        }
    }
    Ok(())
}

/// Place the stronger member of the Fortitude family through the same stacking chokepoint as a
/// player cast, so maintenance can prove that rank-family satisfaction prevents a weaker recast.
#[reducer]
pub fn playerbots_fixture_roles_stronger_fortitude(
    ctx: &ReducerContext,
    caster_guid: u64,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let caster = crate::actor::live_entity(ctx, caster_guid)?;
    crate::package::fixture::cast_triggered(
        ctx,
        caster_guid,
        21_562,
        caster.level as u8,
        target_guid,
    )
}

/// Add the level-valid Warrior trainer offering used by the companion route and arm the normal
/// level-up provisioning cycle. The ordinary runner remains the only writer of the spellbook row.
#[reducer]
pub fn playerbots_fixture_roles_prepare_taunt(
    ctx: &ReducerContext,
    warrior_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(warrior_guid)
        .next()
        .ok_or("role fixture Warrior missing")?;
    if (bot.class, bot.role) != (super::class::WARRIOR, super::ROLE_TANK) {
        return Err("Taunt fixture requires a Warrior tank".to_string());
    }
    let warrior = crate::actor::live_entity(ctx, warrior_guid)?;
    let taunt = ctx
        .db
        .game_spell()
        .spell_id()
        .find(355)
        .ok_or("seed Taunt spell header missing")?;
    if warrior.level != u32::from(taunt.spell_level) || taunt.spell_level != 10 {
        return Err("Taunt fixture requires its level-10 Warrior and header".to_string());
    }
    provision_trainer(ctx, ROLES_WARRIOR_TRAINER, super::class::WARRIOR)?;
    provision_offering(ctx, ROLES_TAUNT_OFFERING, ROLES_WARRIOR_TRAINER, 355, 10);
    super::provisioning::playerbots_arm_provisioning_on_levelup(
        ctx,
        &crate::hooks::LevelupPayload {
            character_guid: warrior_guid,
            new_level: warrior.level,
        },
    );
    Ok(())
}

/// Add one source-derived, level-valid Priest trainer offering and arm its normal profile action.
/// This private fixture row proves the trainer Gate without claiming imported catalogue coverage.
#[reducer]
pub fn playerbots_fixture_roles_prepare_fortitude(
    ctx: &ReducerContext,
    priest_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(priest_guid)
        .next()
        .ok_or("role fixture Priest missing")?;
    if (bot.class, bot.role) != (super::class::PRIEST, super::ROLE_HEALER) {
        return Err("Fortitude fixture requires a Priest healer".to_string());
    }
    if ctx.db.game_spell().spell_id().find(1243).is_none() {
        return Err("seed Fortitude spell header missing".to_string());
    }
    provision_kit_spell(ctx, &bot, 1243);
    provision_trainer(ctx, ROLES_PRIEST_TRAINER, super::class::PRIEST)?;
    provision_offering(ctx, ROLES_FORTITUDE_OFFERING, ROLES_PRIEST_TRAINER, 1243, 1);
    set_provision_action(ctx, priest_guid, |action| {
        action == super::provisioning::ProvisionAction::Spell(1243)
    })
}

/// Give the private role fixture enough cast time to interrupt Fortitude with an urgent heal.
#[reducer]
pub fn playerbots_fixture_roles_slow_fortitude(ctx: &ReducerContext) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut fortitude = ctx
        .db
        .game_spell()
        .spell_id()
        .find(1243)
        .ok_or("seed Fortitude spell header missing")?;
    fortitude.cast_time_ms = 60_000;
    ctx.db.game_spell().spell_id().update(fortitude);
    Ok(())
}

/// Give the level-5 Priest a named fixture mana pool for the real 30-power Lesser Heal Gate.
/// The value is synthetic and makes no claim about an imported class-stat curve.
#[reducer]
pub fn playerbots_fixture_roles_priest_mana(
    ctx: &ReducerContext,
    priest_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    set_fixture_priest_power(ctx, priest_guid, 100)
}

fn set_fixture_priest_power(
    ctx: &ReducerContext,
    priest_guid: u64,
    power: u32,
) -> Result<(), String> {
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(priest_guid)
        .next()
        .ok_or("role fixture Priest missing")?;
    if bot.class != super::class::PRIEST {
        return Err("mana fixture requires a Priest".to_string());
    }
    let mut priest = crate::actor::live_entity(ctx, priest_guid)?;
    priest.max_power = 100;
    priest.power = power;
    priest.update(ctx);
    Ok(())
}

/// End the zero-cost Renew proof before the fixture measures Lesser Heal's cast-time cost and heal.
#[reducer]
pub fn playerbots_fixture_roles_cancel_renew(
    ctx: &ReducerContext,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    crate::package::fixture::do_cancel_aura(ctx, target_guid, 139)
}

#[reducer]
pub fn playerbots_fixture_companion_move(
    ctx: &ReducerContext,
    guid: u64,
    x: f32,
    y: f32,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    companion_unit(ctx, guid, x, y, 100)?;
    if let Some(mut spawn) = ctx.db.game_creature_spawn().guid().find(guid) {
        let entity = crate::actor::live_entity(ctx, guid)?;
        spawn.x = entity.x;
        spawn.y = entity.y;
        spawn.z = entity.z;
        ctx.db.game_creature_spawn().guid().update(spawn);
        ctx.db.game_creature_spline().guid().delete(guid);
    }
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_companion_health(
    ctx: &ReducerContext,
    guid: u64,
    health_pct: u32,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let entity = crate::actor::live_entity(ctx, guid)?;
    companion_unit(ctx, guid, entity.x, entity.y, health_pct)
}

#[reducer]
pub fn playerbots_fixture_companion_remove_group(ctx: &ReducerContext) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    ctx.db.game_group().group_id().delete(COMPANION_GROUP);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_companion_forget_heal(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    crate::package::fixture::forget_spell(ctx, guid, HEAL);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_companion_lesser_heal_target(
    ctx: &ReducerContext,
    target: u8,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let effects = ctx.db.game_spell_effect();
    let mut effect = effects
        .id()
        .find(2050u64 << 2)
        .ok_or("Lesser Heal effect missing")?;
    effect.target = target;
    effects.id().update(effect);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_companion_extra_lesser_heal_effect(
    ctx: &ReducerContext,
    present: bool,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let effects = ctx.db.game_spell_effect();
    let id = (2050u64 << 2) | 1;
    effects.id().delete(id);
    if present {
        let mut effect = effects
            .id()
            .find(2050u64 << 2)
            .ok_or("Lesser Heal effect missing")?;
        effect.id = id;
        effect.effect_index = 1;
        effects.insert(effect);
    }
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_companion_mixed_heals(
    ctx: &ReducerContext,
    character_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut channel = ctx
        .db
        .game_spell()
        .spell_id()
        .find(HEAL)
        .ok_or("fixture heal missing")?;
    channel.spell_id = CHANNEL_HEAL;
    channel.name = "Unsupported channel heal".to_string();
    channel.cast_flags = crate::actor::SPELL_ATTR_CHANNELED;
    ctx.db.game_spell().spell_id().delete(CHANNEL_HEAL);
    ctx.db.game_spell().insert(channel);
    let effects = ctx.db.game_spell_effect();
    for row in effects.by_spell().filter(&CHANNEL_HEAL).collect::<Vec<_>>() {
        effects.id().delete(row.id);
    }
    for mut effect in effects.by_spell().filter(&HEAL).collect::<Vec<_>>() {
        effect.spell_id = CHANNEL_HEAL;
        effect.id = (u64::from(CHANNEL_HEAL) << 2) | u64::from(effect.effect_index);
        effects.insert(effect);
    }
    crate::package::fixture::learn_spell(ctx, character_guid, CHANNEL_HEAL);
    let rotations = ctx.db.pkg_playerbots_rotation();
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(character_guid)
        .next()
        .ok_or("companion bot missing")?;
    let mut supported = rotations
        .by_class_role()
        .filter((bot.class, bot.role))
        .find(|row| row.spell_id == HEAL)
        .ok_or("supported heal rotation missing")?;
    supported.priority = 1;
    let (class, role, condition, threshold_pct) = (
        supported.class,
        supported.role,
        supported.condition,
        supported.threshold_pct,
    );
    rotations.id().update(supported);
    rotations.insert(super::PlayerbotsRotation {
        id: 0,
        class,
        role,
        priority: 0,
        spell_id: CHANNEL_HEAL,
        condition,
        threshold_pct,
    });
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_companion_client_cast(
    ctx: &ReducerContext,
    caster_guid: u64,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::fixture::client_cast(ctx, caster_guid, HEAL, target_guid)
}

#[reducer]
pub fn playerbots_fixture_companion_triggered_cast(
    ctx: &ReducerContext,
    caster_guid: u64,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let caster = crate::actor::live_entity(ctx, caster_guid)?;
    crate::package::fixture::cast_triggered(ctx, caster_guid, HEAL, caster.level as u8, target_guid)
}

#[reducer]
pub fn playerbots_fixture_companion_creature_cast(
    ctx: &ReducerContext,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let target = crate::actor::live_entity(ctx, target_guid)?;
    let guid = companion_creature(
        ctx,
        5_090_301,
        1200.0,
        1201.0,
        target.z,
        Some(target.faction_template),
    )?;
    crate::package::fixture::start_creature_spell(
        ctx,
        crate::package::fixture::CreatureSpellStart {
            caster_guid: guid,
            caster_level: target.level as u8,
            spell_id: HEAL,
            mode: crate::package::fixture::CreatureSpellStartMode::Direct,
            target: crate::package::fixture::CreatureSpellTarget::Unit(target_guid),
            interrupt_previous: false,
            admission: crate::package::fixture::CreatureSpellCasterAdmission::Living,
        },
    )
}

#[reducer]
pub fn playerbots_fixture_companion_wall(
    ctx: &ReducerContext,
    caster_guid: u64,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    companion_unit(ctx, caster_guid, 1200.0, 1200.0, 100)?;
    companion_unit(ctx, target_guid, 1210.0, 1200.0, 25)?;
    let caster = crate::actor::live_entity(ctx, caster_guid)?;
    let wall_x = 1205.0;
    let cx = lyracore_shared::terrain::cell_index(wall_x).ok_or("wall off grid")?;
    let cy = lyracore_shared::terrain::cell_index(caster.y).ok_or("wall off grid")?;
    let walk_sub = lyracore_shared::nav::sub_index(wall_x, cx, lyracore_shared::nav::WALK_DIM)
        .ok_or("wall off grid")?;
    let obs_sub = lyracore_shared::nav::sub_index(wall_x, cx, lyracore_shared::nav::OBS_DIM)
        .ok_or("wall off grid")?;
    for cell_y in cy.saturating_sub(1)..=cy.saturating_add(1).min(1023) {
        let mut walk = vec![255; lyracore_shared::nav::WALK_BYTES];
        let mut obs = vec![lyracore_shared::nav::OBS_NONE; lyracore_shared::nav::OBS_BYTES];
        for sub_y in 0..lyracore_shared::nav::WALK_DIM {
            lyracore_shared::nav::walk_set(&mut walk, walk_sub, sub_y, false);
        }
        for sub_y in 0..lyracore_shared::nav::OBS_DIM {
            lyracore_shared::nav::obs_raise(&mut obs, caster.z, obs_sub, sub_y, caster.z + 4.0);
        }
        crate::package::fixture::put_navigation_cells(
            ctx,
            caster.map_id,
            vec![crate::package::fixture::NavigationFixtureCell {
                cell_x: cx,
                cell_y,
                base_z: caster.z,
                walk,
                obs,
            }],
        )?;
    }
    if crate::actor::movement::has_los(
        ctx,
        caster.map_id,
        caster.instance_id,
        (caster.x, caster.y, caster.z),
        (1210.0, 1200.0, caster.z),
    ) {
        return Err("synthetic wall did not block line of sight".to_string());
    }
    runner_due_for(ctx, caster_guid)
}

/// Stage the companion wall while keeping the role runner parked and the ally healthy.
#[reducer]
pub fn playerbots_fixture_roles_buff_wall(
    ctx: &ReducerContext,
    caster_guid: u64,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    playerbots_fixture_companion_wall(ctx, caster_guid, target_guid)?;
    companion_unit(ctx, target_guid, 1210.0, 1200.0, 100)?;
    runner_park_for(ctx, caster_guid)
}

#[reducer]
pub fn playerbots_fixture_blocked_quest(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut me = crate::actor::live_entity(ctx, guid)?;
    me.health = me.max_health;
    me.update(ctx);
    let me = crate::actor::live_entity(ctx, guid)?;
    let entry = 5_090_101;
    let target_guid = (0xF130u64 << 48) | ((entry as u64) << 24) | 1;
    let mut template = ctx
        .db
        .game_creature_template()
        .entry()
        .find(51000)
        .ok_or("seed wolf missing")?;
    template.entry = entry;
    template.npc_flags |= lyracore_shared::constants::npc_flags::QUESTGIVER;
    ctx.db.game_creature_template().entry().delete(entry);
    let template = ctx.db.game_creature_template().insert(template);
    let spawn = crate::tables::CreatureSpawn {
        has_addon: false,
        visibility_mod: 0.0,
        guid: target_guid,
        entry,
        map_id: me.map_id,
        x: me.x + 3.0,
        y: me.y,
        z: me.z,
        orientation: 0.0,
        respawn_at: ctx.timestamp,
        despawn_at: ctx.timestamp,
        movement_type: 0,
        respawn_secs: 60,
        life_seq: 1,
        instance_id: 0,
        source_guid: 0,
        wander_distance: 0.0,
        respawn_max_secs: 0,
        spawn_flags: 0,
        stand_state: 0,
        sheath_state: 1,
        emote_state: 0,
        mount_display_id: -1,
        aura_1: 0,
        aura_2: 0,
        aura_3: 0,
        aura_4: 0,
        health_percent: 100,
        mana_percent: 100,
    };
    ctx.db.game_creature_spawn().guid().delete(target_guid);
    let spawn = ctx.db.game_creature_spawn().insert(spawn);
    crate::package::fixture::despawn_creature_entity(ctx, target_guid);
    crate::package::fixture::insert_creature_entity(
        ctx,
        crate::package::fixture::build_creature_entity(&spawn, &template, 0, 0),
    );
    ctx.db.game_quest_template().entry().delete(50909);
    ctx.db
        .game_quest_template()
        .insert(crate::tables::QuestTemplate {
            entry: 50909,
            min_level: 1,
            quest_level: 1,
            title: "Blocked fixture hunt".to_string(),
            reward_money: 0,
            reward_xp: 0,
            prev_quest_id: 0,
            required_races: 0,
            required_classes: 0,
            zone_or_sort: 0,
            rew_rep_faction_1: 0,
            rew_rep_value_1: 0,
            rew_rep_faction_2: 0,
            rew_rep_value_2: 0,
            src_item: 0,
            src_item_count: 0,
            repeatable: false,
            next_quest_id: 0,
            limit_time: 0,
            reward_money_max_level: 0,
            quest_type: 0,
            required_skill: 0,
            required_skill_value: 0,
            required_min_rep_faction: 0,
            required_min_rep_value: 0,
            required_max_rep_faction: 0,
            required_max_rep_value: 0,
            required_money: 0,
            rew_rep_faction_3: 0,
            rew_rep_value_3: 0,
            rew_rep_faction_4: 0,
            rew_rep_value_4: 0,
            rew_rep_faction_5: 0,
            rew_rep_value_5: 0,
            reward_spell: 0,
            reward_spell_cast: 0,
            condition_id: 0,
        });
    ctx.db.game_quest_objective().id().delete(5_090_101);
    ctx.db
        .game_quest_objective()
        .insert(crate::tables::QuestObjective {
            id: 5_090_101,
            quest_entry: 50909,
            obj_index: 0,
            kind: crate::actor::objective_kind::KILL_CREATURE,
            target_entry: entry,
            required_count: 2,
        });
    crate::actor::stage_quest(ctx, guid, 50909)?;
    let cx = lyracore_shared::terrain::cell_index(me.x).ok_or("fixture off grid")?;
    let cy = lyracore_shared::terrain::cell_index(me.y).ok_or("fixture off grid")?;
    for x in cx.saturating_sub(1)..=cx.saturating_add(1).min(1023) {
        for y in cy.saturating_sub(1)..=cy.saturating_add(1).min(1023) {
            crate::package::fixture::put_navigation_cells(
                ctx,
                me.map_id,
                vec![crate::package::fixture::NavigationFixtureCell {
                    cell_x: x,
                    cell_y: y,
                    base_z: me.z,
                    walk: vec![0; lyracore_shared::nav::WALK_BYTES],
                    obs: vec![20; lyracore_shared::nav::OBS_BYTES],
                }],
            )?;
        }
    }
    if crate::actor::movement::has_los(
        ctx,
        me.map_id,
        me.instance_id,
        (me.x, me.y, me.z),
        (spawn.x, spawn.y, spawn.z),
    ) {
        return Err("fixture ray unexpectedly clear".to_string());
    }
    playerbots_fixture_resume(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_move(ctx: &ReducerContext, guid: u64, x: f32) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let me = crate::actor::live_entity(ctx, guid)?;
    super::goals::walk_toward(ctx, &me, (x, me.y, me.z), 0.0, true);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_cast_mode(
    ctx: &ReducerContext,
    caster: u64,
    target: u64,
    channel: bool,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut spell = ctx
        .db
        .game_spell()
        .spell_id()
        .find(HEAL)
        .ok_or("fixture heal missing")?;
    spell.cast_time_ms = 0;
    spell.cast_flags = if channel {
        crate::actor::SPELL_ATTR_CHANNELED
    } else {
        0
    };
    ctx.db.game_spell().spell_id().update(spell);
    let _ = super::actions::cast(ctx, caster, HEAL, target);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_cancel_handle(
    ctx: &ReducerContext,
    guid: u64,
    scheduled_id: u64,
    deadline: i64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if deadline == 0 {
        crate::actor::cancel_cast_attempt(ctx, guid, scheduled_id);
    } else {
        crate::actor::expire_cast_attempt(ctx, guid, scheduled_id, deadline);
    }
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_attack(
    ctx: &ReducerContext,
    guid: u64,
    target: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let _ = super::actions::attack(ctx, guid, target);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_partial_route(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let me = crate::actor::live_entity(ctx, guid)?;
    let wall_x = me.x + 10.0;
    let cx = lyracore_shared::terrain::cell_index(wall_x).ok_or("fixture off grid")?;
    let cy = lyracore_shared::terrain::cell_index(me.y).ok_or("fixture off grid")?;
    let nx = lyracore_shared::nav::sub_index(wall_x, cx, lyracore_shared::nav::WALK_DIM)
        .ok_or("fixture wall off grid")?;
    for y in cy - 4..=cy + 4 {
        let mut walk = vec![255; lyracore_shared::nav::WALK_BYTES];
        for ny in 0..lyracore_shared::nav::WALK_DIM {
            lyracore_shared::nav::walk_set(&mut walk, nx, ny, false);
        }
        crate::package::fixture::put_navigation_cells(
            ctx,
            me.map_id,
            vec![crate::package::fixture::NavigationFixtureCell {
                cell_x: cx,
                cell_y: y,
                base_z: me.z,
                walk,
                obs: vec![lyracore_shared::nav::OBS_NONE; lyracore_shared::nav::OBS_BYTES],
            }],
        )?;
    }
    Ok(())
}

/// Add a second creature beside the blocked-quest target for defensive target selection.
#[reducer]
pub fn playerbots_fixture_runner_second_attacker(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let me = crate::actor::live_entity(ctx, guid)?;
    let entry = 5_090_101;
    let first_guid = fixture_giver();
    let second_guid = first_guid + 1;
    let template = ctx
        .db
        .game_creature_template()
        .entry()
        .find(entry)
        .ok_or("blocked quest creature template missing")?;
    let mut first = crate::actor::live_entity(ctx, first_guid)?;
    first.health = 1_000;
    first.max_health = 1_000;
    first.update(ctx);
    let spawn = crate::tables::CreatureSpawn {
        has_addon: false,
        visibility_mod: 0.0,
        guid: second_guid,
        entry,
        map_id: me.map_id,
        x: me.x + 3.0,
        y: me.y + 1.0,
        z: me.z,
        orientation: 0.0,
        respawn_at: ctx.timestamp,
        despawn_at: ctx.timestamp,
        movement_type: 0,
        respawn_secs: 60,
        life_seq: 1,
        instance_id: 0,
        source_guid: 0,
        wander_distance: 0.0,
        respawn_max_secs: 0,
        spawn_flags: 0,
        stand_state: 0,
        sheath_state: 1,
        emote_state: 0,
        mount_display_id: -1,
        aura_1: 0,
        aura_2: 0,
        aura_3: 0,
        aura_4: 0,
        health_percent: 100,
        mana_percent: 100,
    };
    ctx.db.game_creature_spawn().guid().delete(second_guid);
    let spawn = ctx.db.game_creature_spawn().insert(spawn);
    crate::package::fixture::despawn_creature_entity(ctx, second_guid);
    let mut second = crate::package::fixture::build_creature_entity(&spawn, &template, 0, 0);
    second.health = 1_000;
    second.max_health = 1_000;
    second.insert(ctx);
    Ok(())
}

/// Kill one staged creature without granting the bot quest credit.
#[reducer]
pub fn playerbots_fixture_runner_kill_creature(
    ctx: &ReducerContext,
    killer: u64,
    target: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let health = crate::actor::live_entity(ctx, target)?.health;
    let (amount, _) = crate::package::fixture::fold_incoming_damage(ctx, killer, target, health);
    let damage = crate::package::fixture::final_damage(ctx, target, amount);
    crate::package::fixture::clear_loot_tag(ctx, target);
    let outcome = crate::package::fixture::apply_hit(
        ctx,
        killer,
        target,
        damage,
        crate::package::fixture::Hit::weapon(crate::package::fixture::HitSource::MainHand, false),
    );
    if !outcome.killed {
        return Err("fixture creature survived lethal damage".to_string());
    }
    Ok(())
}

const QUEST: u32 = 50910;
const COLLECT: u32 = 5_090_120;
const GUARANTEED: u32 = 5_090_121;
const CHOICE: u32 = 5_090_122;
const FILLER: u32 = 5_090_123;

fn fixture_giver() -> u64 {
    (0xF130u64 << 48) | (5_090_101u64 << 24) | 1
}

#[reducer]
pub fn playerbots_fixture_interaction_stage(
    ctx: &ReducerContext,
    guid: u64,
    source_item: bool,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    playerbots_fixture_blocked_quest(ctx, guid)?;
    let mut bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    bot.next_think_micros = i64::MAX;
    ctx.db.pkg_playerbots_bot().id().update(bot);
    use crate::tables::{
        game_character_quest, game_creature_quest, game_item_instance, game_item_template,
        game_quest_reward_choice, game_quest_reward_item,
    };
    let original_item = ctx
        .db
        .game_item_instance()
        .by_owner_guid()
        .filter(guid)
        .next()
        .ok_or("starter item missing")?;
    for entry in [COLLECT, GUARANTEED, CHOICE, FILLER] {
        let mut template = ctx
            .db
            .game_item_template()
            .entry()
            .find(original_item.entry)
            .ok_or("starter template missing")?;
        template.entry = entry;
        template.max_stack = 1;
        template.max_count = 0;
        template.random_property = 0;
        ctx.db.game_item_template().entry().delete(entry);
        ctx.db.game_item_template().insert(template);
    }
    for item in ctx
        .db
        .game_item_instance()
        .by_owner_guid()
        .filter(guid)
        .collect::<Vec<_>>()
    {
        crate::tables::ItemInstance::delete(ctx, item.guid);
    }
    for quest in ctx
        .db
        .game_character_quest()
        .by_character()
        .filter(guid)
        .collect::<Vec<_>>()
    {
        crate::tables::CharacterQuest::delete(ctx, quest.id);
    }
    let mut template = ctx
        .db
        .game_quest_template()
        .entry()
        .find(50909)
        .ok_or("fixture quest missing")?;
    template.entry = QUEST;
    template.title = "Inventory exchange fixture".to_string();
    template.reward_money = 150;
    template.reward_xp = 90;
    template.src_item = if source_item { COLLECT } else { 0 };
    template.src_item_count = 1;
    ctx.db.game_quest_template().entry().delete(QUEST);
    ctx.db.game_quest_template().insert(template);
    for row in ctx
        .db
        .game_creature_quest()
        .by_creature()
        .filter(5_090_101u32)
        .filter(|row| row.quest_entry == QUEST)
        .collect::<Vec<_>>()
    {
        ctx.db.game_creature_quest().id().delete(row.id);
    }
    ctx.db.game_quest_objective().id().delete(COLLECT as u64);
    ctx.db
        .game_quest_reward_item()
        .id()
        .delete(GUARANTEED as u64);
    ctx.db.game_quest_reward_choice().id().delete(CHOICE as u64);
    ctx.db
        .game_quest_objective()
        .insert(crate::tables::QuestObjective {
            id: COLLECT as u64,
            quest_entry: QUEST,
            obj_index: 0,
            kind: crate::actor::objective_kind::COLLECT_ITEM,
            target_entry: COLLECT,
            required_count: 1,
        });
    for role in [
        crate::actor::quest_role::START,
        crate::actor::quest_role::END,
    ] {
        ctx.db
            .game_creature_quest()
            .insert(crate::tables::CreatureQuest {
                id: 0,
                creature_entry: 5_090_101,
                quest_entry: QUEST,
                role,
            });
    }
    ctx.db
        .game_quest_reward_item()
        .insert(crate::tables::QuestRewardItem {
            id: GUARANTEED as u64,
            quest_entry: QUEST,
            item_entry: GUARANTEED,
            count: 1,
        });
    ctx.db
        .game_quest_reward_choice()
        .insert(crate::tables::QuestRewardChoice {
            id: CHOICE as u64,
            quest_entry: QUEST,
            choice_index: 0,
            item_entry: CHOICE,
            count: 1,
        });
    if !source_item {
        crate::actor::stage_quest(ctx, guid, QUEST)?;
        crate::package::fixture::grant_item(ctx, guid, COLLECT, 1)?;
    }
    crate::package::fixture::grant_item(ctx, guid, FILLER, if source_item { 16 } else { 15 })?;
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_interact(
    ctx: &ReducerContext,
    guid: u64,
    accept: bool,
    choice: u32,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if accept {
        let _ = super::actions::accept_quest(ctx, guid, fixture_giver(), QUEST);
    } else {
        let _ = super::actions::turn_in_quest(ctx, guid, fixture_giver(), QUEST, choice);
    }
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_free_slot(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    crate::package::fixture::remove_items(ctx, guid, FILLER, 1)
}

#[reducer]
pub fn playerbots_fixture_freeze(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    bot.next_think_micros = i64::MAX;
    ctx.db.pkg_playerbots_bot().id().update(bot);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_forget_credit(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use super::pkg_playerbots_goal;
    let mut goal = ctx
        .db
        .pkg_playerbots_goal()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("goal missing")?;
    goal.quest_credit = None;
    ctx.db.pkg_playerbots_goal().id().update(goal);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_credit_kill(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let target = fixture_giver();
    let (amount, _) = crate::package::fixture::fold_incoming_damage(ctx, guid, target, 10000);
    let damage = crate::package::fixture::final_damage(ctx, target, amount);
    let outcome = crate::package::fixture::apply_hit(
        ctx,
        guid,
        target,
        damage,
        crate::package::fixture::Hit::weapon(crate::package::fixture::HitSource::MainHand, false),
    );
    if !outcome.killed {
        return Err("fixture hit was not lethal".to_string());
    }
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_runner_stage(
    ctx: &ReducerContext,
    guid: u64,
    healing: bool,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    bot.home_x = 1240.0;
    bot.home_y = 1200.0;
    bot.home_z = 50.0;
    bot.home_map = 0;
    bot.next_think_micros = i64::MAX;
    let _ = crate::actor::stop_attack(ctx, guid);
    use crate::tables::game_threat;
    let threats = ctx.db.game_threat();
    for row in threats.by_source().filter(guid).collect::<Vec<_>>() {
        threats.id().delete(row.id);
    }
    let mut me = crate::actor::live_entity(ctx, guid)?;
    me.health = if healing {
        me.max_health / 4
    } else {
        me.max_health
    };
    me.update(ctx);
    let mut personality = ctx
        .db
        .pkg_playerbots_personality()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("personality missing")?;
    personality.flee_at_pct = 0;
    ctx.db.pkg_playerbots_personality().id().update(personality);
    if healing {
        let rows = ctx.db.pkg_playerbots_rotation();
        for row in rows
            .by_class_role()
            .filter((bot.class, bot.role))
            .collect::<Vec<_>>()
        {
            rows.id().delete(row.id);
        }
        rows.insert(super::PlayerbotsRotation {
            id: 0,
            class: bot.class,
            role: bot.role,
            priority: 0,
            spell_id: HEAL,
            condition: super::cond::ALLY_HP_BELOW_PCT,
            threshold_pct: 50,
        });
    }
    ctx.db.pkg_playerbots_bot().id().update(bot);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_runner_damage(
    ctx: &ReducerContext,
    guid: u64,
    attacker: u64,
    damage: u32,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let (amount, _) = crate::package::fixture::fold_incoming_damage(ctx, attacker, guid, damage);
    let damage = crate::package::fixture::final_damage(ctx, guid, amount);
    crate::package::fixture::apply_hit(
        ctx,
        attacker,
        guid,
        damage,
        crate::package::fixture::Hit::weapon(crate::package::fixture::HitSource::MainHand, false),
    );
    Ok(())
}

/// Apply one real incoming hit, then keep the bot parked for an exact post-hit observation.
#[reducer]
pub fn playerbots_fixture_runner_damage_and_park(
    ctx: &ReducerContext,
    guid: u64,
    attacker: u64,
    damage: u32,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    playerbots_fixture_runner_damage(ctx, guid, attacker, damage)?;
    runner_park_for(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_runner_due(ctx: &ReducerContext) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    for mut bot in ctx.db.pkg_playerbots_bot().iter().collect::<Vec<_>>() {
        bot.next_think_micros = ctx.timestamp.to_micros_since_unix_epoch() - 2_000_000;
        ctx.db.pkg_playerbots_bot().id().update(bot);
    }
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_runner_pass(ctx: &ReducerContext) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    super::runner::pass(ctx);
    Ok(())
}

/// Make one bot due, run the real Bot Controller pass, then keep background ticks from running its
/// next step before the fixture inspects the result.
#[reducer]
pub fn playerbots_fixture_runner_pass_once(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    runner_due_for(ctx, guid)?;
    super::runner::pass(ctx);
    use super::pkg_playerbots_scheduler;
    let processed = ctx
        .db
        .pkg_playerbots_scheduler()
        .id()
        .find(0)
        .is_some_and(|row| row.processed_guids.contains(&guid));
    if !processed {
        return Err(format!("runner pass did not process bot {guid}"));
    }
    runner_park_for(ctx, guid)
}

/// Install the exact source-derived Smite facts used by the private Runner readiness checks.
#[reducer]
pub fn playerbots_fixture_runner_prepare_smite(ctx: &ReducerContext) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    super::quest_catalog_fixture::stage_loopback_smite(ctx)
}

/// Injure one bot and run its next ordinary pass while the Core cast cooldown is active.
#[reducer]
pub fn playerbots_fixture_runner_cooldown_and_pass_once(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use super::actions::{self, ActionKind};
    playerbots_fixture_companion_health(ctx, guid, 100)?;
    set_fixture_priest_power(ctx, guid, 100)?;
    let fortitude = ctx
        .db
        .game_spell()
        .spell_id()
        .find(1243)
        .ok_or("source-derived instant spell 1243 is missing")?;
    if fortitude.cast_time_ms != 0 || fortitude.gcd_ms == 0 {
        return Err("source-derived spell 1243 is not an instant GCD spell".to_string());
    }
    crate::package::fixture::learn_spell(ctx, guid, 1243);
    if !matches!(
        crate::actor::request_cast(ctx, guid, 1243, guid),
        Ok(crate::actor::CastStart::Resolved)
    ) {
        return Err("fixture Priest could not resolve instant spell 1243".to_string());
    }
    set_fixture_priest_power(ctx, guid, 100)?;
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    let cooldown = ctx
        .db
        .game_global_cooldown()
        .by_caster_category()
        .filter((guid, fortitude.gcd_category))
        .next()
        .ok_or("Core cast cooldown is missing")?;
    if cooldown.ready_at.to_micros_since_unix_epoch() <= now {
        return Err("Core cast cooldown is not active".to_string());
    }
    let expected_cooldown = cooldown.ready_at;
    playerbots_fixture_runner_pass_once(ctx, guid)?;
    let (expected_foreground, expected_spline) =
        defense_movement(ctx, guid, DefenseMovementKind::Entity)?;
    playerbots_fixture_companion_health(ctx, guid, 25)?;
    playerbots_fixture_runner_pass_once(ctx, guid)?;
    let body = crate::actor::live_entity(ctx, guid)?;
    if !defense_movement_is_retained(ctx, guid, &expected_foreground, &expected_spline)?
        || u64::from(body.health) * 2 >= u64::from(body.max_health)
        || ctx
            .db
            .game_global_cooldown()
            .by_caster_category()
            .filter((guid, fortitude.gcd_category))
            .next()
            .is_none_or(|cooldown| cooldown.ready_at != expected_cooldown)
        || actions::observation(ctx, guid, ActionKind::Cast)
            .is_some_and(|action| action.spell_id == 2050)
    {
        return Err(format!(
            "cooldown pass did not retain the exact Defense movement: {}",
            recovery_readiness_diagnostic(ctx, guid)?
        ));
    }
    Ok(())
}

/// Leave a Priest below Recovery's power cost during a retained Defense approach, then run its
/// next ordinary pass atomically.
#[reducer]
pub fn playerbots_fixture_runner_insufficient_recovery_power_and_pass_once(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use super::actions::{self, ActionKind};
    playerbots_fixture_companion_health(ctx, guid, 100)?;
    set_fixture_priest_power(ctx, guid, 100)?;
    playerbots_fixture_runner_pass_once(ctx, guid)?;
    let (expected_foreground, expected_spline) =
        defense_movement(ctx, guid, DefenseMovementKind::CastingPosition)?;
    playerbots_fixture_companion_health(ctx, guid, 25)?;
    set_fixture_priest_power(ctx, guid, 25)?;
    playerbots_fixture_runner_pass_once(ctx, guid)?;
    let body = crate::actor::live_entity(ctx, guid)?;
    if !defense_movement_is_retained(ctx, guid, &expected_foreground, &expected_spline)?
        || u64::from(body.health) * 2 >= u64::from(body.max_health)
        || body.power != 25
        || actions::observation(ctx, guid, ActionKind::Cast)
            .is_some_and(|action| action.spell_id == 2050)
    {
        return Err(format!(
            "insufficient-power pass did not retain the exact Defense casting position: {}",
            recovery_readiness_diagnostic(ctx, guid)?
        ));
    }
    Ok(())
}

/// Retain a Defense cast below Recovery's power cost, then prove a ready Recovery heal can preempt
/// it.
#[reducer]
pub fn playerbots_fixture_runner_pending_defense_then_recovery(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use super::actions::{self, ActionKind, ActionOutcome};
    use super::decision::{Action, CastAction, Reason};
    use super::runner::Running;

    playerbots_fixture_companion_health(ctx, guid, 100)?;
    set_fixture_priest_power(ctx, guid, 100)?;
    playerbots_fixture_runner_pass_once(ctx, guid)?;
    let state = ctx
        .db
        .pkg_playerbots_runner()
        .character_guid()
        .find(guid)
        .ok_or("runner missing")?;
    let foreground = state
        .foreground
        .as_ref()
        .ok_or("Defense cast foreground missing")?;
    let pending = crate::actor::pending_cast(ctx, guid).ok_or("pending Defense cast missing")?;
    if foreground.candidate.id.action
        != Action::Cast(CastAction {
            target: pending.target_guid,
            spell: 585,
        })
        || foreground.candidate.id.reason != Reason::Defense
        || !matches!(&foreground.running, Running::Cast(handle) if handle == &pending)
        || state.chosen != Some(foreground.candidate)
    {
        return Err("pending cast is not the Runner's exact Defense Smite".to_string());
    }
    let action =
        actions::observation(ctx, guid, ActionKind::Cast).ok_or("Defense cast action missing")?;
    if action.spell_id != 585
        || action.target_guid != pending.target_guid
        || action.cast_id != pending.scheduled_id
        || !matches!(action.outcome, ActionOutcome::Waiting(ref handle) if handle == &pending)
    {
        return Err("Defense cast action is not the exact pending Smite".to_string());
    }
    let expected_foreground = foreground.clone();
    let smite_category = ctx
        .db
        .game_spell()
        .spell_id()
        .find(585)
        .ok_or("source-derived Smite 585 is missing")?
        .gcd_category;
    let mut cooldown = ctx
        .db
        .game_global_cooldown()
        .by_caster_category()
        .filter((guid, smite_category))
        .next()
        .ok_or("Defense Smite did not start its cooldown")?;
    if cooldown.ready_at <= ctx.timestamp {
        return Err("Defense Smite cooldown is not active".to_string());
    }
    // Isolate power readiness while keeping the exact pending Defense cast.
    cooldown.ready_at = ctx.timestamp;
    ctx.db.game_global_cooldown().id().update(cooldown);

    playerbots_fixture_companion_health(ctx, guid, 25)?;
    set_fixture_priest_power(ctx, guid, 25)?;
    if !matches!(
        crate::actor::cast_readiness(ctx, guid, 2050, guid),
        Err(refusal) if refusal.kind == crate::actor::CastRefusalKind::InsufficientPower
    ) {
        return Err("Recovery readiness did not refuse insufficient power".to_string());
    }

    playerbots_fixture_runner_pass_once(ctx, guid)?;
    let retained = ctx
        .db
        .pkg_playerbots_runner()
        .character_guid()
        .find(guid)
        .ok_or("runner missing after insufficient-power cast pass")?;
    let retained_foreground = retained
        .foreground
        .as_ref()
        .ok_or("Defense cast foreground missing after insufficient-power pass")?;
    let body = crate::actor::live_entity(ctx, guid)?;
    let action = actions::observation(ctx, guid, ActionKind::Cast)
        .ok_or("retained Defense cast action missing")?;
    if !same_foreground(&expected_foreground, retained_foreground)
        || retained.chosen != Some(expected_foreground.candidate)
        || crate::actor::pending_cast(ctx, guid).as_ref() != Some(&pending)
        || u64::from(body.health) * 2 >= u64::from(body.max_health)
        || body.power != 25
        || action.spell_id != 585
        || action.target_guid != pending.target_guid
        || action.cast_id != pending.scheduled_id
        || !matches!(action.outcome, ActionOutcome::Waiting(ref handle) if handle == &pending)
    {
        return Err(format!(
            "insufficient-power pass did not retain the exact Defense cast: {}",
            recovery_readiness_diagnostic(ctx, guid)?
        ));
    }
    set_fixture_priest_power(ctx, guid, 100)?;
    crate::actor::cast_readiness(ctx, guid, 2050, guid).map_err(|refusal| {
        format!("Recovery remains unavailable after restoring power: {refusal}")
    })?;
    playerbots_fixture_runner_start_and_retain_recovery(ctx, guid)
}

/// Start the fixture's real Recovery heal and prove another ordinary pass retains it atomically.
#[reducer]
pub fn playerbots_fixture_runner_start_and_retain_recovery(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use super::actions::{self, ActionKind, ActionOutcome};
    use super::decision::{Action, CastAction, Reason};
    use super::runner::Running;

    playerbots_fixture_companion_health(ctx, guid, 25)?;
    playerbots_fixture_runner_pass_once(ctx, guid)?;
    let state = ctx
        .db
        .pkg_playerbots_runner()
        .character_guid()
        .find(guid)
        .ok_or("runner missing after Recovery pass")?;
    let foreground = state
        .foreground
        .as_ref()
        .ok_or("Recovery heal foreground missing")?;
    let pending = crate::actor::pending_cast(ctx, guid).ok_or("pending Recovery heal missing")?;
    let body = crate::actor::live_entity(ctx, guid)?;
    if foreground.candidate.id.action
        != Action::Cast(CastAction {
            target: guid,
            spell: 2050,
        })
        || foreground.candidate.id.reason != Reason::Recovery
        || !matches!(&foreground.running, Running::Cast(handle) if handle == &pending)
        || state.chosen != Some(foreground.candidate)
        || u64::from(body.health) * 2 >= u64::from(body.max_health)
    {
        return Err("pending cast is not the Runner's exact Recovery heal".to_string());
    }
    let action =
        actions::observation(ctx, guid, ActionKind::Cast).ok_or("Recovery action missing")?;
    if action.spell_id != 2050
        || action.target_guid != guid
        || action.cast_id != pending.scheduled_id
        || !matches!(action.outcome, ActionOutcome::Waiting(ref handle) if handle == &pending)
    {
        return Err("Recovery action is not the exact pending heal".to_string());
    }
    let expected_foreground = foreground.clone();

    playerbots_fixture_runner_pass_once(ctx, guid)?;
    let retained = ctx
        .db
        .pkg_playerbots_runner()
        .character_guid()
        .find(guid)
        .ok_or("runner missing after retained Recovery pass")?;
    let retained_foreground = retained
        .foreground
        .as_ref()
        .ok_or("Recovery heal foreground missing after retained pass")?;
    if !same_foreground(&expected_foreground, retained_foreground)
        || retained.chosen != Some(expected_foreground.candidate)
        || crate::actor::pending_cast(ctx, guid).as_ref() != Some(&pending)
    {
        return Err("second pass did not retain the exact Recovery heal".to_string());
    }
    let action = actions::observation(ctx, guid, ActionKind::Cast)
        .ok_or("retained Recovery action missing")?;
    if action.spell_id != 2050
        || action.target_guid != guid
        || action.cast_id != pending.scheduled_id
        || !matches!(action.outcome, ActionOutcome::Waiting(ref handle) if handle == &pending)
    {
        return Err("second pass did not retain the exact Recovery action".to_string());
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum DefenseMovementKind {
    Entity,
    CastingPosition,
}

fn recovery_readiness_diagnostic(ctx: &ReducerContext, guid: u64) -> Result<String, String> {
    use super::actions::{self, ActionKind};

    let state = ctx
        .db
        .pkg_playerbots_runner()
        .character_guid()
        .find(guid)
        .ok_or("runner missing while recording Recovery readiness")?;
    let body = crate::actor::live_entity(ctx, guid)?;
    let recovery_action = actions::observation(ctx, guid, ActionKind::Cast)
        .filter(|action| action.spell_id == 2050)
        .map(|action| {
            (
                action.spell_id,
                action.target_guid,
                action.cast_id,
                action.outcome,
            )
        });
    Ok(format!(
        "chosen={:?}, foreground={:?}, recovery_action={:?}, recovery_readiness={:?}, health={}, max_health={}, power={}, max_power={}",
        state.chosen,
        state.foreground,
        recovery_action,
        crate::actor::cast_readiness(ctx, guid, 2050, guid),
        body.health,
        body.max_health,
        body.power,
        body.max_power,
    ))
}

fn defense_movement(
    ctx: &ReducerContext,
    guid: u64,
    kind: DefenseMovementKind,
) -> Result<(super::runner::Foreground, crate::tables::CreatureSpline), String> {
    use super::decision::{Action, MoveTarget, Reason};
    use super::runner::Running;

    let state = ctx
        .db
        .pkg_playerbots_runner()
        .character_guid()
        .find(guid)
        .ok_or("runner missing")?;
    let foreground = state
        .foreground
        .ok_or("Defense movement foreground missing")?;
    let target = match (foreground.candidate.id.action, kind) {
        (Action::Move(MoveTarget::Entity(target)), DefenseMovementKind::Entity)
        | (
            Action::Move(MoveTarget::CastingPosition(target)),
            DefenseMovementKind::CastingPosition,
        ) if foreground.candidate.id.reason == Reason::Defense
            && matches!(foreground.running, Running::Movement(_)) =>
        {
            target
        }
        _ => return Err("Runner is not retaining the expected Defense movement".to_string()),
    };
    if state.chosen != Some(foreground.candidate) || crate::actor::pending_cast(ctx, guid).is_some()
    {
        return Err("Defense movement is not the Runner's sole active work".to_string());
    }
    let spline = ctx
        .db
        .game_creature_spline()
        .guid()
        .find(guid)
        .ok_or_else(|| format!("Defense movement toward {target} is not active"))?;
    Ok((foreground, spline))
}

fn defense_movement_is_retained(
    ctx: &ReducerContext,
    guid: u64,
    expected_foreground: &super::runner::Foreground,
    expected_spline: &crate::tables::CreatureSpline,
) -> Result<bool, String> {
    let state = ctx
        .db
        .pkg_playerbots_runner()
        .character_guid()
        .find(guid)
        .ok_or("runner missing after atomic pass")?;
    let Some(foreground) = state.foreground.as_ref() else {
        return Ok(false);
    };
    let Some(spline) = ctx.db.game_creature_spline().guid().find(guid) else {
        return Ok(false);
    };
    let body = crate::actor::live_entity(ctx, guid)?;
    let observed_current_body = matches!(
        &foreground.running,
        super::runner::Running::Movement(run)
            if run.from_x == body.x && run.from_y == body.y
    );
    Ok(state.chosen == Some(expected_foreground.candidate)
        && crate::actor::pending_cast(ctx, guid).is_none()
        && same_foreground(expected_foreground, foreground)
        && same_spline(expected_spline, &spline)
        && observed_current_body)
}

fn same_foreground(before: &super::runner::Foreground, after: &super::runner::Foreground) -> bool {
    use super::runner::Running;

    before.candidate == after.candidate
        && before.generation == after.generation
        && before.map_id == after.map_id
        && before.instance_id == after.instance_id
        && before.started_micros == after.started_micros
        && match (&before.running, &after.running) {
            (Running::Cast(before), Running::Cast(after)) => before == after,
            (Running::Movement(before), Running::Movement(after)) => {
                before.destination == after.destination
            }
            _ => false,
        }
}

fn same_spline(
    before: &crate::tables::CreatureSpline,
    after: &crate::tables::CreatureSpline,
) -> bool {
    before.guid == after.guid
        && before.start_micros == after.start_micros
        && before.dur_ms == after.dur_ms
        && before.sx == after.sx
        && before.sy == after.sy
        && before.sz == after.sz
        && before.dx == after.dx
        && before.dy == after.dy
        && before.dz == after.dz
        && before.map_id == after.map_id
        && before.instance_id == after.instance_id
        && before.grid_x == after.grid_x
        && before.grid_y == after.grid_y
        && before.spline_id == after.spline_id
        && before.run == after.run
        && before.cell == after.cell
        && before.facing == after.facing
        && before.facing_angle == after.facing_angle
}

/// Put an admitted Quest at its source with no live target so a test can observe its bounded wait.
#[reducer]
pub fn playerbots_fixture_runner_stage_completed_quest_wait(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use super::quest_catalog::{
        pkg_playerbots_quest_objective, CatalogObjectiveKind, ObjectiveExecutor,
    };
    use super::runner::{ObjectiveKind, ObjectiveStage};

    let retained = ctx
        .db
        .pkg_playerbots_quest_objective()
        .character_guid()
        .find(guid)
        .ok_or("retained Quest missing")?;
    if retained.target.kind != CatalogObjectiveKind::KillCreature
        || retained.target.executor != ObjectiveExecutor::Attack
    {
        return Err("completed Quest fixture requires a creature Fight".to_string());
    }
    let target_entry = retained.target.target_entry;
    let rows = ctx.db.pkg_playerbots_runner();
    let mut state = rows.character_guid().find(guid).ok_or("runner missing")?;
    let objective = state.objective.as_mut().ok_or("Quest objective missing")?;
    if objective.kind != ObjectiveKind::Quest
        || objective.identity != retained.runner_objective_identity
    {
        return Err("retained Quest does not own the Runner objective".to_string());
    }
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    objective.stage = ObjectiveStage::Completed;
    objective.last_verified_progress_micros = Some(now);
    objective.deadline_micros = now.saturating_add(COMPLETED_QUEST_EFFECT_LIFETIME_MICROS);
    let destination = objective.destination.clone();
    state.chosen = None;
    state.candidate_order.clear();
    state.foreground = None;
    state.recovery = None;
    state.failures.clear();
    state.retry_candidate = None;
    state.retry_count = 0;
    state.next_eligible_micros = now;
    rows.character_guid().update(state);

    let _ = crate::actor::stop_attack(ctx, guid);
    ctx.db.game_creature_spline().guid().delete(guid);
    let mut me = crate::actor::live_entity(ctx, guid)?;
    me.map_id = destination.map_id;
    me.instance_id = destination.instance_id;
    me.x = destination.x;
    me.y = destination.y;
    me.z = destination.z;
    me.orientation = 0.0;
    let (grid_x, grid_y) = lyracore_shared::spatial::grid_cell(me.x, me.y);
    me.grid_x = grid_x;
    me.grid_y = grid_y;
    me.cell = lyracore_shared::spatial::grid_cell_id(grid_x, grid_y);
    me.update(ctx);
    let mut bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    bot.home_map = destination.map_id;
    bot.home_x = destination.x;
    bot.home_y = destination.y;
    bot.home_z = destination.z;
    ctx.db.pkg_playerbots_bot().id().update(bot);

    let targets: Vec<_> = ctx
        .db
        .game_world_entity()
        .by_cell()
        .filter((destination.map_id, destination.instance_id))
        .filter(|entity| !entity.is_player() && entity.entry == target_entry && !entity.dead)
        .map(|entity| entity.guid)
        .collect();
    if targets.is_empty() {
        return Err("completed Quest fixture has no live target".to_string());
    }
    for target in targets {
        crate::package::fixture::despawn_creature_entity(ctx, target);
    }
    runner_park_for(ctx, guid)
}

/// Advance only the fixture's completed-Quest wait clock to its normal 120-second boundary.
#[reducer]
pub fn playerbots_fixture_runner_expire_completed_quest_wait(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use super::runner::{ObjectiveKind, ObjectiveStage};

    let rows = ctx.db.pkg_playerbots_runner();
    let mut state = rows.character_guid().find(guid).ok_or("runner missing")?;
    let objective = state.objective.as_mut().ok_or("Quest objective missing")?;
    if objective.kind != ObjectiveKind::Quest || objective.stage != ObjectiveStage::Completed {
        return Err("Runner is not waiting at a completed Quest destination".to_string());
    }
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    objective.last_verified_progress_micros =
        Some(now.saturating_sub(COMPLETED_QUEST_EFFECT_LIFETIME_MICROS));
    objective.deadline_micros = now.saturating_add(COMPLETED_QUEST_EFFECT_LIFETIME_MICROS);
    rows.character_guid().update(state);
    runner_park_for(ctx, guid)
}

/// Retain a completed Quest Fight so a foreign hit can exercise Recovery's effect ownership check.
#[reducer]
pub fn playerbots_fixture_runner_stage_completed_quest_fight(
    ctx: &ReducerContext,
    guid: u64,
    target_guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use super::decision::{Action, Candidate, CandidateId, Reason};
    use super::quest_catalog::{
        pkg_playerbots_quest_objective, CatalogObjectiveKind, ObjectiveExecutor,
    };
    use super::recovery::{Attempt, Recovery, Work};
    use super::runner::{Destination, ObjectiveKind, ObjectiveStage};

    let retained = ctx
        .db
        .pkg_playerbots_quest_objective()
        .character_guid()
        .find(guid)
        .ok_or("retained Quest missing")?;
    let rows = ctx.db.pkg_playerbots_runner();
    let mut state = rows.character_guid().find(guid).ok_or("runner missing")?;
    let objective = state.objective.as_mut().ok_or("Quest objective missing")?;
    if objective.kind != ObjectiveKind::Quest
        || objective.identity != retained.runner_objective_identity
        || retained.target.kind != CatalogObjectiveKind::KillCreature
        || retained.target.executor != ObjectiveExecutor::Attack
    {
        return Err("retained Quest does not own a creature objective".to_string());
    }
    let mut target = crate::actor::live_entity(ctx, target_guid)?;
    if target.entry != retained.target.target_entry || target.dead {
        return Err("Quest Fight target differs from the retained source".to_string());
    }
    target.health = 100;
    target.max_health = 100;
    let target_map = target.map_id;
    let target_instance = target.instance_id;
    let target_x = target.x;
    let target_y = target.y;
    let target_z = target.z;
    let target_health = target.health;
    target.update(ctx);
    let other_targets: Vec<_> = ctx
        .db
        .game_world_entity()
        .by_cell()
        .filter((target_map, target_instance))
        .filter(|entity| {
            entity.guid != target_guid
                && entity.entry == retained.target.target_entry
                && !entity.dead
        })
        .map(|entity| entity.guid)
        .collect();
    for other_target in other_targets {
        crate::package::fixture::despawn_creature_entity(ctx, other_target);
    }
    let _ = crate::actor::stop_attack(ctx, guid);
    ctx.db.game_creature_spline().guid().delete(guid);
    let mut me = crate::actor::live_entity(ctx, guid)?;
    me.map_id = target_map;
    me.instance_id = target_instance;
    me.x = target_x;
    me.y = target_y;
    me.z = target_z;
    let (grid_x, grid_y) = lyracore_shared::spatial::grid_cell(me.x, me.y);
    me.grid_x = grid_x;
    me.grid_y = grid_y;
    me.cell = lyracore_shared::spatial::grid_cell_id(grid_x, grid_y);
    me.update(ctx);
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    objective.stage = ObjectiveStage::Completed;
    objective.last_verified_progress_micros = Some(now);
    objective.deadline_micros = now.saturating_add(COMPLETED_QUEST_EFFECT_LIFETIME_MICROS);
    let candidate = Candidate {
        id: CandidateId {
            action: Action::Attack(target_guid),
            reason: Reason::Quest,
            objective: objective.identity,
        },
        priority: 110,
    };
    let destination = Destination {
        map_id: target_map,
        instance_id: target_instance,
        x: target_x,
        y: target_y,
        z: target_z,
        geometry_revision: crate::actor::movement::coverage_generation(ctx, target_map),
    };
    state.chosen = Some(candidate);
    state.candidate_order = vec![candidate];
    state.foreground = None;
    state.recovery = Some(Recovery {
        attempts: vec![Attempt {
            work: Work::Fight(target_guid),
            reason: Reason::Quest,
            destination,
            geometry: crate::actor::movement::inputs(ctx, target_map),
            objective: candidate.id.objective,
            last_observed_micros: now,
            stalled_micros: 0,
            target_health: Some(target_health),
            position: None,
            route: None,
            last_movement: None,
            deferred_until_micros: None,
        }],
        active: Some(Work::Fight(target_guid)),
        position_sequence: 0,
    });
    state.retry_candidate = None;
    state.retry_count = 0;
    state.next_eligible_micros = now;
    rows.character_guid().update(state);
    runner_park_for(ctx, guid)
}

/// Retain the three ordinary attempts that leave Recovery's fourth slot available for Heal.
#[reducer]
pub fn playerbots_fixture_runner_stage_recovery_capacity(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    let me = crate::actor::live_entity(ctx, guid)?;
    let rows = ctx.db.pkg_playerbots_runner();
    let mut state = rows.character_guid().find(guid).ok_or("runner missing")?;
    if state.foreground.is_some() {
        return Err("runner has foreground work".to_string());
    }
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    let identity = state
        .objective_sequence
        .checked_add(1)
        .ok_or("objective identity exhausted")?;
    let destination = super::runner::Destination {
        map_id: bot.home_map,
        instance_id: 0,
        x: bot.home_x,
        y: bot.home_y,
        z: bot.home_z,
        geometry_revision: crate::actor::movement::coverage_generation(ctx, bot.home_map),
    };
    state.objective_sequence = identity;
    state.objective = Some(super::runner::Objective {
        identity,
        kind: super::runner::ObjectiveKind::ReturnHome,
        destination: destination.clone(),
        stage: super::runner::ObjectiveStage::Travelling,
        deadline_micros: now.saturating_add(120_000_000),
        last_verified_progress_micros: None,
        started_micros: now,
        catalog_revision: 1,
    });
    state.chosen = None;
    state.failures.clear();
    state.retry_count = 0;
    state.next_eligible_micros = now;
    state.retry_candidate = None;
    state.recovery = Some(super::recovery::Recovery {
        attempts: [1u64, 2, 3]
            .into_iter()
            .map(|target| super::recovery::Attempt {
                work: super::recovery::Work::Fight(target),
                reason: super::decision::Reason::Grind,
                destination: destination.clone(),
                geometry: crate::actor::movement::inputs(ctx, me.map_id),
                objective: identity,
                last_observed_micros: now,
                stalled_micros: 1_000_000,
                target_health: None,
                position: None,
                route: None,
                last_movement: None,
                deferred_until_micros: None,
            })
            .collect(),
        active: None,
        position_sequence: 0,
    });
    rows.character_guid().update(state);
    Ok(())
}

/// Move the oldest retained ordinary attempt to its normal 30-second expiry boundary.
#[reducer]
pub fn playerbots_fixture_runner_expire_recovery_capacity(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let rows = ctx.db.pkg_playerbots_runner();
    let mut state = rows.character_guid().find(guid).ok_or("runner missing")?;
    let attempt = state
        .recovery
        .as_mut()
        .and_then(|recovery| recovery.attempts.first_mut())
        .ok_or("recovery attempt missing")?;
    attempt.last_observed_micros = ctx
        .timestamp
        .to_micros_since_unix_epoch()
        .saturating_sub(super::recovery::DEFER_MICROS);
    rows.character_guid().update(state);
    Ok(())
}

/// Select controlled companion behavior without opening a scheduler gap before the fixture's first
/// explicit runner pass.
#[reducer]
pub fn playerbots_fixture_runner_select_cohort(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    super::runner::playerbots_select_controller(ctx, guid, super::Controller::Cohort)?;
    runner_park_for(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_runner_stage_quest_retry(
    ctx: &ReducerContext,
    guid: u64,
    quest: u32,
    target: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use super::decision::{Action, Candidate, CandidateId, QuestInteraction, Reason};
    use super::pkg_playerbots_runner;
    let mut state = ctx
        .db
        .pkg_playerbots_runner()
        .character_guid()
        .find(guid)
        .ok_or("runner missing")?;
    let candidate = Candidate {
        id: CandidateId {
            action: Action::AcceptQuest(QuestInteraction { target, quest }),
            reason: Reason::Quest,
            objective: state.objective_sequence,
        },
        priority: 110,
    };
    state.chosen = Some(candidate);
    state.retry_count = 3;
    state.retry_candidate = Some(candidate.id);
    state.next_eligible_micros = ctx.timestamp.to_micros_since_unix_epoch();
    ctx.db
        .pkg_playerbots_runner()
        .character_guid()
        .update(state);
    runner_park_for(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_runner_stage_defense_retry(
    ctx: &ReducerContext,
    guid: u64,
    target: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use super::decision::{Action, Candidate, CandidateId, Reason};
    use super::pkg_playerbots_runner;
    let mut state = ctx
        .db
        .pkg_playerbots_runner()
        .character_guid()
        .find(guid)
        .ok_or("runner missing")?;
    let candidate = Candidate {
        id: CandidateId {
            action: Action::Attack(target),
            reason: Reason::Defense,
            objective: state.objective_sequence,
        },
        priority: 600,
    };
    state.chosen = Some(candidate);
    state.retry_count = 3;
    state.retry_candidate = Some(candidate.id);
    state.next_eligible_micros = ctx.timestamp.to_micros_since_unix_epoch();
    ctx.db
        .pkg_playerbots_runner()
        .character_guid()
        .update(state);
    runner_park_for(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_runner_refuse_quest_candidate(
    ctx: &ReducerContext,
    guid: u64,
    quest: u32,
    target: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    super::runner::fixture_refuse_quest_candidate(ctx, guid, quest, target)?;
    runner_park_for(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_runner_survival(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut personality = ctx
        .db
        .pkg_playerbots_personality()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("personality missing")?;
    personality.flee_at_pct = 100;
    ctx.db.pkg_playerbots_personality().id().update(personality);
    runner_due_for(ctx, guid)
}

/// Apply a real incoming hit and observe the resulting survival decision without opening a
/// scheduler gap between the hit and the explicit runner pass. A lethal hit parks the dead bot so
/// the fixture can observe death before advancing its normal recovery lifecycle.
#[reducer]
pub fn playerbots_fixture_runner_survival_hit(
    ctx: &ReducerContext,
    guid: u64,
    attacker: u64,
    damage: u32,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    playerbots_fixture_runner_survival(ctx, guid)?;
    playerbots_fixture_runner_damage(ctx, guid, attacker, damage)?;
    if ctx
        .db
        .game_world_entity()
        .guid()
        .find(guid)
        .ok_or("bot entity missing")?
        .dead
    {
        runner_park_for(ctx, guid)
    } else {
        playerbots_fixture_runner_pass_once(ctx, guid)
    }
}

#[reducer]
pub fn playerbots_fixture_runner_clear_navigation(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let me = crate::actor::live_entity(ctx, guid)?;
    let cx = lyracore_shared::terrain::cell_index(me.x).ok_or("fixture off grid")?;
    let cy = lyracore_shared::terrain::cell_index(me.y).ok_or("fixture off grid")?;
    let mut cells = Vec::new();
    for x in cx.saturating_sub(1)..=cx.saturating_add(1).min(1023) {
        for y in cy.saturating_sub(1)..=cy.saturating_add(1).min(1023) {
            cells.push((x, y));
        }
    }
    crate::package::fixture::remove_navigation_cells(ctx, me.map_id, &cells)
}

#[reducer]
pub fn playerbots_fixture_runner_expire_objective(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use super::pkg_playerbots_runner;
    let mut state = ctx
        .db
        .pkg_playerbots_runner()
        .character_guid()
        .find(guid)
        .ok_or("runner missing")?;
    let objective = state.objective.as_mut().ok_or("objective missing")?;
    objective.deadline_micros = ctx.timestamp.to_micros_since_unix_epoch();
    ctx.db
        .pkg_playerbots_runner()
        .character_guid()
        .update(state);
    runner_due_for(ctx, guid)
}

/// Start the fixture's real Recovery cast, expire its Home Objective, and prove the next real pass
/// retains the exact cast because tactical work does not own that deadline.
#[reducer]
pub fn playerbots_fixture_runner_expire_home_during_live_recovery_cast(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    use super::actions::{self, ActionKind, ActionOutcome};
    use super::decision::{Action, Reason};
    use super::pkg_playerbots_runner;
    use super::runner::{Failure, ObjectiveKind, ObjectiveStage, Running};

    crate::package::require_operator(ctx)?;
    playerbots_fixture_runner_pass_once(ctx, guid)?;

    let state = ctx
        .db
        .pkg_playerbots_runner()
        .character_guid()
        .find(guid)
        .ok_or("runner missing")?;
    let foreground = state
        .foreground
        .as_ref()
        .ok_or("runner foreground missing")?;
    let Running::Cast(handle) = &foreground.running else {
        return Err("runner foreground is not a cast".to_string());
    };
    let objective = state.objective.as_ref().ok_or("runner objective missing")?;
    if objective.kind != ObjectiveKind::ReturnHome
        || objective.stage != ObjectiveStage::Travelling
        || foreground.candidate.id.objective != objective.identity
        || foreground.candidate.id.reason != Reason::Recovery
        || !matches!(foreground.candidate.id.action, Action::Cast(_))
        || handle.scheduled_id == 0
        || state.chosen != Some(foreground.candidate)
    {
        return Err("runner cast identity is not retained".to_string());
    }
    if crate::actor::pending_cast(ctx, guid).as_ref() != Some(handle) {
        return Err("runner cast is not the exact pending cast".to_string());
    }
    let action =
        actions::observation(ctx, guid, ActionKind::Cast).ok_or("runner cast action missing")?;
    if action.character_guid != guid
        || action.cast_id != handle.scheduled_id
        || action.spell_id != handle.spell_id
        || action.target_guid != handle.target_guid
        || !matches!(action.outcome, ActionOutcome::Waiting(ref waiting) if waiting == handle)
    {
        return Err("runner cast action is not the exact Waiting cast".to_string());
    }
    let expected_foreground = foreground.clone();
    let expected_handle = handle.clone();

    playerbots_fixture_runner_expire_objective(ctx, guid)?;
    playerbots_fixture_runner_pass_once(ctx, guid)?;

    let retained = ctx
        .db
        .pkg_playerbots_runner()
        .character_guid()
        .find(guid)
        .ok_or("runner missing after expired Home pass")?;
    let retained_objective = retained
        .objective
        .as_ref()
        .ok_or("runner objective missing after expired Home pass")?;
    let retained_foreground = retained
        .foreground
        .as_ref()
        .ok_or("runner foreground missing after expired Home pass")?;
    let Running::Cast(retained_handle) = &retained_foreground.running else {
        return Err("runner foreground changed after expired Home pass".to_string());
    };
    if retained_objective.kind != ObjectiveKind::ReturnHome
        || retained_objective.stage != ObjectiveStage::Travelling
        || retained_objective.identity != expected_foreground.candidate.id.objective
        || retained_objective.deadline_micros > ctx.timestamp.to_micros_since_unix_epoch()
        || retained_foreground.candidate != expected_foreground.candidate
        || retained_foreground.generation != expected_foreground.generation
        || retained_foreground.map_id != expected_foreground.map_id
        || retained_foreground.instance_id != expected_foreground.instance_id
        || retained_foreground.started_micros != expected_foreground.started_micros
        || retained_handle != &expected_handle
        || retained.chosen != Some(expected_foreground.candidate)
        || retained
            .failures
            .iter()
            .any(|failure| failure.reason == Failure::Deadline)
    {
        return Err("expired Home pass did not retain the tactical cast".to_string());
    }
    if crate::actor::pending_cast(ctx, guid).as_ref() != Some(&expected_handle) {
        return Err("expired Home pass did not retain the pending cast".to_string());
    }
    let action =
        actions::observation(ctx, guid, ActionKind::Cast).ok_or("runner cast action missing")?;
    if action.character_guid != guid
        || action.cast_id != expected_handle.scheduled_id
        || action.spell_id != expected_handle.spell_id
        || action.target_guid != expected_handle.target_guid
        || !matches!(action.outcome, ActionOutcome::Waiting(ref waiting) if waiting == &expected_handle)
    {
        return Err("expired Home pass did not retain the exact Waiting cast".to_string());
    }
    Ok(())
}

fn runner_due_for(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    let mut bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    bot.next_think_micros = ctx.timestamp.to_micros_since_unix_epoch() - 2_000_000;
    ctx.db.pkg_playerbots_bot().id().update(bot);
    Ok(())
}

fn runner_park_for(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    let mut bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    bot.next_think_micros = i64::MAX;
    ctx.db.pkg_playerbots_bot().id().update(bot);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_companion_due(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    runner_due_for(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_runner_wide_recovery(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    playerbots_fixture_runner_stage(ctx, guid, true)?;
    use crate::tables::game_player_spell;
    let spells = ctx.db.game_player_spell();
    let heal = spells
        .by_character_spell()
        .filter((guid, HEAL))
        .next()
        .ok_or("heal missing")?;
    crate::package::fixture::forget_spell(ctx, guid, heal.spell_id);
    for spell_id in 5_091_000..5_091_300 {
        crate::package::fixture::learn_spell(ctx, guid, spell_id);
    }
    crate::package::fixture::learn_spell(ctx, guid, heal.spell_id);
    let rotations = ctx.db.pkg_playerbots_rotation();
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    let heal = rotations
        .by_class_role()
        .filter((bot.class, bot.role))
        .next()
        .ok_or("rotation missing")?;
    rotations.id().delete(heal.id);
    for spell_id in 5_092_000..5_092_025 {
        rotations.insert(super::PlayerbotsRotation {
            id: 0,
            spell_id,
            ..heal
        });
    }
    rotations.insert(super::PlayerbotsRotation { id: 0, ..heal });
    Ok(())
}

const PROVISION_QUEST_ITEM: u32 = 5_090_150;
const PROVISION_FILLER: u32 = 5_090_151;
const PROVISION_WARRIOR_TRAINER: u32 = 5_090_200;
const PROVISION_OTHER_TRAINER: u32 = 5_090_201;
const PROVISION_LEARN_WRAPPER: u32 = 5_090_202;
const PROVISION_CHANNEL_WRAPPER: u32 = 5_090_203;
const PROVISION_PROC_WRAPPER: u32 = 5_090_204;
const PROVISION_WRONG_CLASS_SPELL: u32 = 5_090_205;
const PROVISION_LOW_LEVEL_SPELL: u32 = 5_090_206;
const PROVISION_PREVIOUS_RANK_SPELL: u32 = 5_090_207;
const PROVISION_OVERFLOW_SPELL: u32 = 5_090_208;
const PROVISION_PREVIOUS_REQUIRED: u32 = 5_090_209;
const PROVISION_DUPLICATE_SUCCESS_SPELL: u32 = 5_090_210;
const PROVISION_WRONG_WRAPPER: u32 = 5_090_211;
const PROVISION_WRONG_WRAPPER_PAYLOAD: u32 = 5_090_212;
const PROVISION_PARTIAL_TALENT_FIRST: u32 = 5_095_000;
const PROVISION_PARTIAL_TALENT_COUNT: u32 = 65;
const PROVISION_SKILL_AVAILABILITY_ROWS: u32 = 17;
const PROVISION_SKILL_AVAILABILITY_FIRST: u64 = 5_096_000;

fn replace_profile_skill_availability(ctx: &ReducerContext, admitted: bool) -> Result<(), String> {
    use crate::tables::game_skill_availability;
    let line = super::provisioning::WARRIOR_PROFILE_SKILL;
    let rows = ctx.db.game_skill_availability();
    let fixture_end =
        PROVISION_SKILL_AVAILABILITY_FIRST + u64::from(PROVISION_SKILL_AVAILABILITY_ROWS);
    if let Some(row) = rows
        .by_skill_line()
        .filter(line)
        .find(|row| !(PROVISION_SKILL_AVAILABILITY_FIRST..fixture_end).contains(&row.id))
    {
        return Err(format!(
            "skill line {line} already has non-fixture availability row {}",
            row.id
        ));
    }
    for ordinal in 0..PROVISION_SKILL_AVAILABILITY_ROWS {
        let id = PROVISION_SKILL_AVAILABILITY_FIRST + u64::from(ordinal);
        if let Some(row) = rows.id().find(id) {
            let fixture_row = row.skill_line == line
                && row.race_mask == 0
                && matches!(row.class_mask, 1 | 128)
                && row.flags == 0
                && row.min_level == 1;
            if !fixture_row {
                return Err(format!("skill availability fixture id {id} is occupied"));
            }
        }
    }
    for ordinal in 0..PROVISION_SKILL_AVAILABILITY_ROWS {
        rows.id()
            .delete(PROVISION_SKILL_AVAILABILITY_FIRST + u64::from(ordinal));
    }
    for ordinal in 0..PROVISION_SKILL_AVAILABILITY_ROWS {
        rows.insert(crate::tables::SkillAvailability {
            id: PROVISION_SKILL_AVAILABILITY_FIRST + u64::from(ordinal),
            skill_line: line,
            race_mask: 0,
            class_mask: if admitted { 1 } else { 1 << 7 },
            flags: 0,
            min_level: 1,
        });
    }
    Ok(())
}

/// Fill a missing low-ID item definition for a private seed-only Shard. Imported or otherwise
/// existing rows remain authoritative and are never changed by this fixture.
fn ensure_profile_item(
    ctx: &ReducerContext,
    entry: u32,
    name: &str,
    max_stack: u32,
    inventory_type: u8,
    container_slots: u8,
    spell_id: u32,
    restores_power: bool,
) -> Result<(), String> {
    use crate::tables::game_item_template;
    if ctx.db.game_item_template().entry().find(entry).is_some() {
        return Ok(());
    }
    let mut template = ctx
        .db
        .game_item_template()
        .entry()
        .find(52)
        .ok_or("seed food template missing")?;
    template.entry = entry;
    template.name = name.to_string();
    template.class = if inventory_type == 18 { 1 } else { 0 };
    template.inventory_type = inventory_type;
    template.item_level = 1;
    template.required_level = 1;
    template.max_durability = 0;
    template.max_stack = max_stack;
    template.container_slots = container_slots;
    template.spellid_1 = spell_id;
    template.spelltrigger_1 = 0;
    template.restores_power = restores_power;
    template.bonding = 0;
    template.max_count = 0;
    template.required_skill = 0;
    template.required_skill_rank = 0;
    ctx.db.game_item_template().insert(template);
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_provision_catalog(ctx: &ReducerContext) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    // The seed and World import both own this real low id. Deliberately different values prove that
    // fixture staging takes the import-aware no-op path; item 52 is never part of the profile.
    ensure_profile_item(
        ctx,
        52,
        "Provisioning preservation fixture",
        1,
        18,
        4,
        0,
        true,
    )?;
    ensure_profile_item(ctx, 4496, "Provisioning Bag", 1, 18, 4, 0, false)?;
    ensure_profile_item(ctx, 117, "Provisioning Food", 20, 0, 0, 50115, false)?;
    ensure_profile_item(ctx, 159, "Provisioning Drink", 20, 0, 0, 50114, true)?;
    ensure_profile_item(ctx, 118, "Provisioning Potion", 5, 0, 0, 50110, false)?;
    ensure_profile_item(ctx, 1251, "Provisioning Bandage", 20, 0, 0, 50111, false)?;
    ensure_profile_item(ctx, 2512, "Provisioning Ammo", 200, 0, 0, 0, false)?;
    ensure_profile_item(ctx, 17029, "Provisioning Reagent", 20, 0, 0, 0, false)?;
    Ok(())
}

/// Give the completion scenario an explicit no-import profile whose every spell has a seeded
/// `game_spell` header. Sunder Armor and Heroic Strike have no no-import seed header; missing
/// profile resources are exercised separately.
#[reducer]
pub fn playerbots_fixture_provision_complete_profile(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    if bot.class != super::class::WARRIOR || bot.role != super::ROLE_TANK {
        return Err("complete profile fixture requires a Warrior tank".to_string());
    }
    replace_profile_skill_availability(ctx, true)?;
    if ctx.db.game_spell().spell_id().find(355).is_none() {
        return Err("seed Taunt spell header missing".to_string());
    }
    let kits = ctx.db.pkg_playerbots_kit();
    for row in kits
        .by_class_role()
        .filter((bot.class, bot.role))
        .filter(|row| {
            row.spell_id == 7386
                || (row.spell_id == 78 && ctx.db.game_spell().spell_id().find(78).is_none())
        })
        .collect::<Vec<_>>()
    {
        kits.id().delete(row.id);
    }
    if kits
        .by_class_role()
        .filter((bot.class, bot.role))
        .any(|row| ctx.db.game_spell().spell_id().find(row.spell_id).is_none())
    {
        return Err("complete profile fixture contains a spell without a header".to_string());
    }
    Ok(())
}

/// Stage a partial Talent import: tabs are absent and 65 imported-style rows remain at the
/// preferred tree position.
#[reducer]
pub fn playerbots_fixture_provision_partial_talent_catalog(
    ctx: &ReducerContext,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use crate::tables::{game_talent, game_talent_tab};
    if ctx.db.game_talent_tab().count() != 0 {
        return Err("partial talent catalogue requires no tab rows".to_string());
    }
    let talents = ctx.db.game_talent();
    for ordinal in 0..PROVISION_PARTIAL_TALENT_COUNT {
        let talent_id = PROVISION_PARTIAL_TALENT_FIRST + ordinal;
        let mut talent = talents.talent_id().find(1).ok_or("seed talent missing")?;
        talent.talent_id = talent_id;
        talent.name = format!("Provisioning partial talent {ordinal}");
        talent.tree_id = 2;
        talent.tab_id = talent_id;
        talents.talent_id().delete(talent_id);
        talents.insert(talent);
    }
    Ok(())
}

fn provision_trainer(ctx: &ReducerContext, entry: u32, class: u8) -> Result<(), String> {
    let mut template = ctx
        .db
        .game_creature_template()
        .entry()
        .find(51001)
        .ok_or("seed trainer template missing")?;
    template.entry = entry;
    template.name = format!("PB005 class {class} trainer");
    template.trainer_type = lyracore_shared::trainer::trainer_type::CLASS;
    template.trainer_class = class;
    let templates = ctx.db.game_creature_template();
    templates.entry().delete(entry);
    templates.insert(template);
    Ok(())
}

fn provision_wrapper(
    ctx: &ReducerContext,
    wrapper: u32,
    target: u32,
    kind: u8,
) -> Result<(), String> {
    let mut header = ctx
        .db
        .game_spell()
        .spell_id()
        .find(target)
        .ok_or_else(|| format!("seed spell {target} missing"))?;
    header.spell_id = wrapper;
    header.name = format!("PB005 wrapper for {target}");
    let headers = ctx.db.game_spell();
    headers.spell_id().delete(wrapper);
    headers.insert(header);

    let mut effect = ctx
        .db
        .game_spell_effect()
        .by_spell()
        .filter(target)
        .next()
        .ok_or_else(|| format!("seed spell {target} has no effect"))?;
    effect.id = (u64::from(wrapper) << 2) | u64::from(effect.effect_index);
    effect.spell_id = wrapper;
    effect.kind = kind;
    effect.trigger_spell = target;
    let effects = ctx.db.game_spell_effect();
    for row in effects.by_spell().filter(wrapper).collect::<Vec<_>>() {
        effects.id().delete(row.id);
    }
    effects.insert(effect);
    Ok(())
}

fn provision_spell_clone(
    ctx: &ReducerContext,
    spell_id: u32,
    source_spell: u32,
) -> Result<(), String> {
    let mut header = ctx
        .db
        .game_spell()
        .spell_id()
        .find(source_spell)
        .ok_or_else(|| format!("seed spell {source_spell} missing"))?;
    header.spell_id = spell_id;
    header.name = format!("PB005 fixture spell {spell_id}");
    let headers = ctx.db.game_spell();
    headers.spell_id().delete(spell_id);
    headers.insert(header);

    let source_effects: Vec<_> = ctx
        .db
        .game_spell_effect()
        .by_spell()
        .filter(source_spell)
        .collect();
    if source_effects.is_empty() {
        return Err(format!("seed spell {source_spell} has no effect"));
    }
    let effects = ctx.db.game_spell_effect();
    for row in effects.by_spell().filter(spell_id).collect::<Vec<_>>() {
        effects.id().delete(row.id);
    }
    for mut effect in source_effects {
        effect.id = (u64::from(spell_id) << 2) | u64::from(effect.effect_index);
        effect.spell_id = spell_id;
        effects.insert(effect);
    }
    Ok(())
}

fn provision_offering(
    ctx: &ReducerContext,
    id: u64,
    trainer_entry: u32,
    spell_id: u32,
    required_level: u8,
) {
    use crate::tables::game_trainer_spell;
    let rows = ctx.db.game_trainer_spell();
    rows.id().delete(id);
    rows.insert(crate::tables::TrainerSpell {
        id,
        trainer_entry,
        spell_id,
        cost: 0,
        required_level,
        learn_skill_line: 0,
        learn_skill_cap: 75,
        required_skill: 0,
        required_skill_value: 0,
    });
}

fn provision_kit_spell(ctx: &ReducerContext, bot: &PlayerbotsBot, spell_id: u32) {
    let kits = ctx.db.pkg_playerbots_kit();
    if kits
        .by_class_role()
        .filter((bot.class, bot.role))
        .all(|row| row.spell_id != spell_id)
    {
        kits.insert(super::PlayerbotsKit {
            id: 0,
            class: bot.class,
            role: bot.role,
            spell_id,
        });
    }
}

/// Source-derived rows with the same direct and LearnSpell-wrapper shape as imported trainer data.
/// They prove lookup and Gates only; they are not evidence about an imported World catalogue.
#[reducer]
pub fn playerbots_fixture_provision_trainer_catalog(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    if bot.class != super::class::WARRIOR {
        return Err("trainer catalogue fixture requires a Warrior".to_string());
    }
    // This scenario supplies its own ten spell rows within the bounded profile.
    let kits = ctx.db.pkg_playerbots_kit();
    for row in kits
        .by_class_role()
        .filter((bot.class, bot.role))
        .collect::<Vec<_>>()
    {
        kits.id().delete(row.id);
    }
    for spell in [355, 2050, 139, 133] {
        if ctx.db.game_spell().spell_id().find(spell).is_none() {
            return Err(format!("seed spell {spell} missing"));
        }
    }
    for (spell, source) in [
        (PROVISION_WRONG_CLASS_SPELL, 133),
        (PROVISION_LOW_LEVEL_SPELL, 133),
        (PROVISION_PREVIOUS_RANK_SPELL, 133),
        (PROVISION_OVERFLOW_SPELL, 133),
        (PROVISION_PREVIOUS_REQUIRED, 133),
        (PROVISION_DUPLICATE_SUCCESS_SPELL, 133),
        (PROVISION_WRONG_WRAPPER_PAYLOAD, 133),
    ] {
        provision_spell_clone(ctx, spell, source)?;
    }
    for spell in [
        355,
        2050,
        139,
        133,
        PROVISION_WRONG_CLASS_SPELL,
        PROVISION_LOW_LEVEL_SPELL,
        PROVISION_PREVIOUS_RANK_SPELL,
        PROVISION_OVERFLOW_SPELL,
        PROVISION_DUPLICATE_SUCCESS_SPELL,
        PROVISION_WRONG_WRAPPER,
    ] {
        provision_kit_spell(ctx, &bot, spell);
    }
    provision_trainer(ctx, PROVISION_WARRIOR_TRAINER, super::class::WARRIOR)?;
    provision_trainer(ctx, PROVISION_OTHER_TRAINER, super::class::PALADIN)?;
    provision_wrapper(
        ctx,
        PROVISION_LEARN_WRAPPER,
        2050,
        lyracore_shared::spell::taxonomy::E_LEARN_SPELL,
    )?;
    provision_wrapper(
        ctx,
        PROVISION_CHANNEL_WRAPPER,
        139,
        crate::actor::A_PERIODIC_TRIGGER,
    )?;
    provision_wrapper(
        ctx,
        PROVISION_PROC_WRAPPER,
        133,
        crate::actor::A_PROC_TRIGGER,
    )?;
    provision_wrapper(
        ctx,
        PROVISION_WRONG_WRAPPER,
        PROVISION_WRONG_WRAPPER_PAYLOAD,
        lyracore_shared::spell::taxonomy::E_LEARN_SPELL,
    )?;

    for ordinal in 0..40u64 {
        provision_offering(
            ctx,
            5_091_000 + ordinal,
            PROVISION_WARRIOR_TRAINER,
            5_099_000 + ordinal as u32,
            1,
        );
    }
    provision_offering(ctx, 5_092_000, PROVISION_WARRIOR_TRAINER, 355, 1);
    provision_offering(
        ctx,
        5_092_001,
        PROVISION_WARRIOR_TRAINER,
        PROVISION_LEARN_WRAPPER,
        1,
    );
    provision_offering(
        ctx,
        5_092_002,
        PROVISION_WARRIOR_TRAINER,
        PROVISION_CHANNEL_WRAPPER,
        1,
    );
    provision_offering(
        ctx,
        5_092_003,
        PROVISION_WARRIOR_TRAINER,
        PROVISION_PROC_WRAPPER,
        1,
    );
    provision_offering(
        ctx,
        5_092_004,
        PROVISION_OTHER_TRAINER,
        PROVISION_WRONG_CLASS_SPELL,
        1,
    );
    provision_offering(
        ctx,
        5_092_005,
        PROVISION_WARRIOR_TRAINER,
        PROVISION_LOW_LEVEL_SPELL,
        60,
    );
    provision_offering(
        ctx,
        5_092_006,
        PROVISION_WARRIOR_TRAINER,
        PROVISION_PREVIOUS_RANK_SPELL,
        1,
    );
    provision_offering(
        ctx,
        5_092_007,
        PROVISION_WARRIOR_TRAINER,
        PROVISION_WRONG_WRAPPER,
        1,
    );
    for ordinal in 0..17u64 {
        provision_offering(
            ctx,
            5_093_000 + ordinal,
            if ordinal < 16 {
                PROVISION_OTHER_TRAINER
            } else {
                PROVISION_WARRIOR_TRAINER
            },
            PROVISION_OVERFLOW_SPELL,
            1,
        );
    }
    for ordinal in 0..17u64 {
        provision_offering(
            ctx,
            5_094_000 + ordinal,
            PROVISION_WARRIOR_TRAINER,
            PROVISION_DUPLICATE_SUCCESS_SPELL,
            1,
        );
    }
    use crate::tables::game_spell_chain;
    ctx.db
        .game_spell_chain()
        .spell_id()
        .delete(PROVISION_PREVIOUS_RANK_SPELL);
    ctx.db.game_spell_chain().insert(crate::tables::SpellChain {
        spell_id: PROVISION_PREVIOUS_RANK_SPELL,
        prev_spell: PROVISION_PREVIOUS_REQUIRED,
        first_spell: PROVISION_PREVIOUS_REQUIRED,
        rank: 2,
        req_spell: 0,
    });
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_provision_spell_action(
    ctx: &ReducerContext,
    guid: u64,
    spell_id: u32,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if !matches!(
        spell_id,
        355 | 2050
            | 139
            | 133
            | PROVISION_WRONG_CLASS_SPELL
            | PROVISION_LOW_LEVEL_SPELL
            | PROVISION_PREVIOUS_RANK_SPELL
            | PROVISION_OVERFLOW_SPELL
            | PROVISION_DUPLICATE_SUCCESS_SPELL
            | PROVISION_WRONG_WRAPPER
    ) {
        return Err("spell is outside the provisioning trainer fixture".to_string());
    }
    set_provision_action(ctx, guid, |action| {
        action == super::provisioning::ProvisionAction::Spell(spell_id)
    })
}

fn provision_state(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<super::provisioning::PlayerbotsProvisioning, String> {
    use super::provisioning::pkg_playerbots_provisioning;
    ctx.db
        .pkg_playerbots_provisioning()
        .character_guid()
        .find(guid)
        .ok_or_else(|| format!("provisioning state missing for {guid}"))
}

fn set_provision_action(
    ctx: &ReducerContext,
    guid: u64,
    wanted: impl Fn(super::provisioning::ProvisionAction) -> bool,
) -> Result<(), String> {
    use super::provisioning::pkg_playerbots_provisioning;
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    let level = crate::actor::live_entity(ctx, guid).map_or(0, |entity| entity.level);
    let cursor = super::provisioning::profile_actions(ctx, &bot, level, &mut Default::default())
        .map_err(|refusal| refusal.detail)?
        .iter()
        .position(|action| wanted(*action))
        .ok_or("profile action missing")?;
    let mut state = provision_state(ctx, guid)?;
    state.action_cursor = cursor as u16;
    state.next_repair_micros = 0;
    state.history.clear();
    ctx.db
        .pkg_playerbots_provisioning()
        .character_guid()
        .update(state);
    runner_park_for(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_provision_steps(
    ctx: &ReducerContext,
    guid: u64,
    count: u32,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if count > 64 {
        return Err("provisioning fixture step count exceeds 64".to_string());
    }
    for _ in 0..count {
        use super::provisioning::pkg_playerbots_provisioning;
        let mut state = provision_state(ctx, guid)?;
        state.next_repair_micros = 0;
        ctx.db
            .pkg_playerbots_provisioning()
            .character_guid()
            .update(state);
        let bot = ctx
            .db
            .pkg_playerbots_bot()
            .by_character()
            .filter(guid)
            .next()
            .ok_or("bot missing")?;
        let _ = super::provisioning::reconcile_due(
            ctx,
            &bot,
            ctx.timestamp.to_micros_since_unix_epoch(),
            &mut Default::default(),
        );
    }
    Ok(())
}

#[reducer]
pub fn playerbots_fixture_provision_due(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use super::provisioning::pkg_playerbots_provisioning;
    let mut state = provision_state(ctx, guid)?;
    state.next_repair_micros = 0;
    ctx.db
        .pkg_playerbots_provisioning()
        .character_guid()
        .update(state);
    runner_park_for(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_provision_reset(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use super::provisioning::pkg_playerbots_provisioning;
    let mut state = provision_state(ctx, guid)?;
    state.action_cursor = 0;
    state.next_repair_micros = 0;
    state.history.clear();
    ctx.db
        .pkg_playerbots_provisioning()
        .character_guid()
        .update(state);
    runner_park_for(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_provision_remove_recovery(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use crate::tables::game_player_spell;
    let spells = ctx.db.game_player_spell();
    for row in spells.by_character().filter(guid).collect::<Vec<_>>() {
        crate::package::fixture::forget_spell(ctx, guid, row.spell_id);
    }
    use crate::tables::game_item_instance;
    let items = ctx.db.game_item_instance();
    let mut banked_food = false;
    for mut row in items
        .by_owner_guid()
        .filter(guid)
        .filter(|row| matches!(row.entry, 117 | 118 | 159))
        .collect::<Vec<_>>()
    {
        if row.entry == 117 && !banked_food {
            row.slot = 39;
            row.stack_count = 9;
            row.update(ctx);
            banked_food = true;
        } else {
            crate::tables::ItemInstance::delete(ctx, row.guid);
        }
    }
    use super::pkg_playerbots_recovery_scan;
    ctx.db
        .pkg_playerbots_recovery_scan()
        .character_guid()
        .delete(guid);
    let mut state = provision_state(ctx, guid)?;
    state.action_cursor = 0;
    state.next_repair_micros = 0;
    state.history.clear();
    use super::provisioning::pkg_playerbots_provisioning;
    ctx.db
        .pkg_playerbots_provisioning()
        .character_guid()
        .update(state);
    runner_park_for(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_provision_full_bag(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    playerbots_fixture_provision_catalog(ctx)?;
    use crate::tables::{game_item_instance, game_item_template};
    let items = ctx.db.game_item_instance();
    for row in items
        .by_owner_guid()
        .filter(guid)
        .filter(|row| row.slot >= 19)
        .collect::<Vec<_>>()
    {
        crate::tables::ItemInstance::delete(ctx, row.guid);
    }
    ensure_profile_item(
        ctx,
        PROVISION_QUEST_ITEM,
        "Quest Keepsake",
        1,
        0,
        0,
        0,
        false,
    )?;
    ensure_profile_item(ctx, PROVISION_FILLER, "Bag Filler", 1, 0, 0, 0, false)?;
    let mut quest = ctx
        .db
        .game_item_template()
        .entry()
        .find(PROVISION_QUEST_ITEM)
        .ok_or("quest item template missing")?;
    quest.bonding = 4;
    ctx.db.game_item_template().entry().update(quest);
    crate::package::fixture::grant_item(ctx, guid, PROVISION_QUEST_ITEM, 1)?;
    crate::package::fixture::grant_item(ctx, guid, PROVISION_FILLER, 15)?;
    set_provision_action(ctx, guid, |action| {
        matches!(
            action,
            super::provisioning::ProvisionAction::Item(item)
                if item.kind == super::provisioning::ProvisionItemKind::Food
        )
    })
}

#[reducer]
pub fn playerbots_fixture_provision_missing_resource(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    playerbots_fixture_provision_catalog(ctx)?;
    use crate::tables::game_item_template;
    ctx.db.game_item_template().entry().delete(1251);
    set_provision_action(ctx, guid, |action| {
        matches!(
            action,
            super::provisioning::ProvisionAction::Item(item)
                if item.kind == super::provisioning::ProvisionItemKind::Supply
                    && item.entry == 1251
        )
    })
}

#[reducer]
pub fn playerbots_fixture_provision_missing_spell(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use crate::tables::{game_player_spell, game_spell, game_spell_effect};
    let spells = ctx.db.game_player_spell();
    for row in spells
        .by_character_spell()
        .filter((guid, 7386u32))
        .collect::<Vec<_>>()
    {
        crate::package::fixture::forget_spell(ctx, guid, row.spell_id);
    }
    ctx.db.game_spell().spell_id().delete(7386);
    let effects = ctx.db.game_spell_effect();
    for row in effects.by_spell().filter(7386u32).collect::<Vec<_>>() {
        effects.id().delete(row.id);
    }
    set_provision_action(ctx, guid, |action| {
        action == super::provisioning::ProvisionAction::Spell(7386)
    })
}

#[reducer]
pub fn playerbots_fixture_provision_wrong_class_spell(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    if ctx
        .db
        .pkg_playerbots_kit()
        .by_class_role()
        .filter((bot.class, bot.role))
        .all(|row| row.spell_id != 133)
    {
        ctx.db.pkg_playerbots_kit().insert(super::PlayerbotsKit {
            id: 0,
            class: bot.class,
            role: bot.role,
            spell_id: 133,
        });
    }
    set_provision_action(ctx, guid, |action| {
        action == super::provisioning::ProvisionAction::Spell(133)
    })
}

#[reducer]
pub fn playerbots_fixture_provision_profile_overflow(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let bot = ctx
        .db
        .pkg_playerbots_bot()
        .by_character()
        .filter(guid)
        .next()
        .ok_or("bot missing")?;
    let kits = ctx.db.pkg_playerbots_kit();
    let count = kits.by_class_role().filter((bot.class, bot.role)).count();
    for ordinal in count..=12 {
        kits.insert(super::PlayerbotsKit {
            id: 0,
            class: bot.class,
            role: bot.role,
            spell_id: 600_000 + ordinal as u32,
        });
    }
    playerbots_fixture_provision_reset(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_provision_skill_overflow(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    replace_profile_skill_availability(ctx, false)?;
    use crate::tables::game_player_skill;
    let skills = ctx.db.game_player_skill();
    for row in skills.by_character().filter(guid).collect::<Vec<_>>() {
        if row.skill_line == super::provisioning::WARRIOR_PROFILE_SKILL {
            crate::tables::PlayerSkill::delete(ctx, row.id);
        }
    }
    set_provision_action(ctx, guid, |action| {
        action
            == super::provisioning::ProvisionAction::Skill(
                super::provisioning::WARRIOR_PROFILE_SKILL,
            )
    })
}

#[reducer]
pub fn playerbots_fixture_provision_stronger_weapon(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    crate::package::fixture::grant_item(ctx, guid, 50, 1)?;
    use crate::tables::game_item_instance;
    let slot = ctx
        .db
        .game_item_instance()
        .by_owner_guid()
        .filter(guid)
        .find(|row| row.entry == 50 && row.slot >= 23)
        .map(|row| row.slot)
        .ok_or("stronger weapon was not stored")?;
    crate::actor::equip_profile_upgrade(ctx, guid, slot)
        .map_err(|refusal| refusal.as_tag().to_string())?;
    set_provision_action(ctx, guid, |action| {
        matches!(
            action,
            super::provisioning::ProvisionAction::Equip(item)
                if item.kind == super::provisioning::ProvisionItemKind::Gear
        )
    })
}

#[reducer]
pub fn playerbots_fixture_provision_bank_weapon(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    use crate::tables::game_item_instance;
    let items = ctx.db.game_item_instance();
    let mut weapon = items
        .by_owner_guid()
        .filter(guid)
        .find(|row| row.entry == 50)
        .ok_or("stronger weapon missing")?;
    weapon.slot = 39;
    weapon.update(ctx);
    runner_park_for(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_provision_equip_bank_weapon(
    ctx: &ReducerContext,
    guid: u64,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    crate::actor::equip_profile_upgrade(ctx, guid, 39)
        .map(|_| ())
        .map_err(|refusal| refusal.as_tag().to_string())
}

#[reducer]
pub fn playerbots_fixture_provision_dead(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut entity = crate::actor::live_entity(ctx, guid)?;
    entity.dead = true;
    entity.health = 0;
    entity.update(ctx);
    let mut state = provision_state(ctx, guid)?;
    state.next_repair_micros = 0;
    state.history.clear();
    use super::provisioning::pkg_playerbots_provisioning;
    ctx.db
        .pkg_playerbots_provisioning()
        .character_guid()
        .update(state);
    runner_park_for(ctx, guid)
}

#[reducer]
pub fn playerbots_fixture_provision_levelup(ctx: &ReducerContext, guid: u64) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    crate::package::character::set_character_level(ctx, guid, 9)?;
    let mut entity = crate::actor::live_entity(ctx, guid)?;
    crate::package::fixture::grant_xp(ctx, &mut entity, 1_000_000);
    entity.update(ctx);
    runner_park_for(ctx, guid)
}
