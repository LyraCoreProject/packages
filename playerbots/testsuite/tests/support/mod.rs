#[allow(dead_code)] // Test targets select the evidence and historical fixtures they need.
pub mod evidence;
#[allow(dead_code)]
pub mod pb002;

#[allow(dead_code)]
mod events;
#[allow(unused_imports)]
pub use events::{LiveEvents, SpellDamage};

pub use lyracore_test_support::*;

/// One terrain cell as `debug_put_terrain_cells` takes it: 145 heights, no liquid.
#[allow(dead_code)]
pub fn terrain_cell(
    cell_x: u16,
    cell_y: u16,
    heights: Vec<f32>,
    area_id: u32,
) -> serde_json::Value {
    serde_json::json!({
        "cell_x": cell_x,
        "cell_y": cell_y,
        "heights": heights,
        "liquid_level": 0.0,
        "has_liquid": false,
        "area_id": area_id,
        "deep_water_tiles": 0,
    })
}

/// Writes `cells` into the fixture terrain of `map_id`, 64 at a time.
#[allow(dead_code)]
pub fn put_terrain_cells(node: &Standalone, map_id: u32, cells: &[serde_json::Value]) {
    for batch in cells.chunks(64) {
        node.assert_call(
            "debug_put_terrain_cells",
            &[
                &map_id.to_string(),
                &serde_json::Value::from(batch.to_vec()).to_string(),
            ],
        );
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
