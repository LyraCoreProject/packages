#[allow(dead_code)] // Test targets select the evidence and historical fixtures they need.
pub mod evidence;
#[allow(dead_code)]
pub mod pb002;

#[allow(dead_code)]
mod events;
#[allow(unused_imports)]
pub use events::{LiveEvents, SpellDamage};

pub use lyracore_test_support::*;

/// Tables the paired Core no longer declares; LyraCore `docs/danger-zones.md#removing-a-table`.
const CORE_DROPPED_TABLES: &[&str] = &[
    "game_account_character_owner",
    "game_account_fence",
    "game_auction_bid_decision",
    "game_bot_invite_intent",
    "game_channel_event",
    "game_channel_member",
    "game_chat_event",
    "game_creature_ai_event",
    "game_creature_move_event",
    "game_duel_event",
    "game_emote_event",
    "game_gateway_lease",
    "game_gateway_session",
    "game_guid_range_registry",
    "game_guild_fee_decision",
    "game_levelup_event",
    "game_loot_roll_promotion_receipt",
    "game_mail_delivery",
    "game_mail_escrow_reaper_schedule",
    "game_map_region",
    "game_quest_reward_spell",
    "game_region_assignment",
    "game_region_load",
    "game_roll_event",
    "game_shard_load",
    "game_shard_load_total",
    "game_spell_cooldown",
    "game_whisper_event",
    "game_xp_event",
];

/// Do what the emptying Core release's repair does before a pinned predecessor upgrades in place;
/// a dropped table that still holds a row aborts the publish.
#[allow(dead_code)]
pub fn empty_core_dropped_tables(node: &Standalone) {
    let schema = node.describe();
    let published = schema_section(&schema, "Tables")
        .as_array()
        .expect("Module tables");
    for table in CORE_DROPPED_TABLES {
        if published.iter().any(|row| row["source_name"] == *table) {
            node.assert_sql(&format!("DELETE FROM {table}"));
        }
    }
}

/// Give a pinned predecessor's `game_pending_cast` row the columns Core added since, at their
/// migration defaults.
#[allow(dead_code)]
pub fn upgraded_pending_cast(
    mut row: std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    for (field, default) in [
        ("item_target_guid", "0"),
        ("cooldown_category", "(none = ())"),
        ("cast_item_guid", "0"),
        ("began_at_micros", "0"),
        ("cast_time_ms", "0"),
    ] {
        row.entry(field.into()).or_insert_with(|| default.into());
    }
    row
}

/// Stage an active class buff before a test starts a movement, quest, or lifecycle decision.
/// Preserve the staged power budget. Buff selection and cooldown behavior have separate role tests.
#[allow(dead_code)]
pub fn stage_playerbot_buff(node: &Standalone, guid: &str) {
    let bot = node.query_rows(&format!(
        "SELECT class FROM pkg_playerbots_bot WHERE character_guid = {guid}"
    ));
    let spell = match bot[0]["class"].as_str() {
        "1" => "6673",
        "5" => "1243",
        "8" => "168",
        _ => return,
    };
    let power = node.query_rows(&format!(
        "SELECT power FROM game_world_entity WHERE guid = {guid}"
    ))[0]["power"]
        .clone();
    node.assert_sql(&format!(
        "UPDATE game_spell SET duration_ms = 3600000 WHERE spell_id = {spell}"
    ));
    node.assert_sql(&format!(
        "DELETE FROM game_global_cooldown WHERE caster_guid = {guid}"
    ));
    node.assert_call("debug_force_cast", &[guid, spell]);
    node.assert_call("debug_set_power", &[guid, &power]);
    node.assert_sql(&format!(
        "DELETE FROM game_global_cooldown WHERE caster_guid = {guid}"
    ));
    assert!(!node
        .query_rows(&format!(
            "SELECT spell_id FROM game_aura WHERE target_guid = {guid} AND spell_id = {spell}"
        ))
        .is_empty());
}
