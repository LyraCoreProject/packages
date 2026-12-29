#[allow(dead_code)] // Test targets select the evidence and historical fixtures they need.
pub mod evidence;
#[allow(dead_code)]
pub mod pb002;

#[allow(dead_code)]
mod events;
#[allow(unused_imports)]
pub use events::{LiveEvents, SpellDamage};

pub use lyracore_test_support::*;

// Core seeds only the Human Warrior. Package Characters need an exact start for their class.
#[allow(dead_code)]
pub fn install_caster_starts(node: &Standalone) {
    use lyracore_shared::constants::start_human_warrior as start;
    for class in [5u8, 8] {
        node.insert_row(
            "game_start_position",
            &[
                (
                    "race_class",
                    &((u16::from(start::RACE) << 8) | u16::from(class)),
                ),
                ("race", &start::RACE),
                ("class", &class),
                ("map_id", &start::MAP_ID),
                ("zone_id", &start::ZONE_ID),
                ("x", &start::X),
                ("y", &start::Y),
                ("z", &start::Z),
                ("orientation", &start::ORIENTATION),
                ("display_id", &49),
            ],
        );
    }
}

#[allow(dead_code)]
pub fn clear_initial_imports(node: &Standalone) {
    clear_stamps(
        node,
        &[("client_state_backfill", "0"), ("weather_seed", "33")],
    );
}

#[allow(dead_code)]
pub fn clear_preceding_imports(node: &Standalone) {
    clear_stamps(node, &[("weather_seed", "2")]);
}

fn clear_stamps(node: &Standalone, expected: &[(&str, &str)]) {
    let mut rows =
        node.query_rows("SELECT family, source_sha, file_hash, row_count FROM game_import_meta");
    rows.sort_by(|left, right| left["family"].cmp(&right["family"]));
    assert_eq!(
        rows.len(),
        expected.len(),
        "unexpected initial Import Catalogue: {rows:?}"
    );
    for (row, &(family, count)) in rows.iter().zip(expected) {
        assert_eq!(row["family"], family);
        assert_eq!(row["source_sha"], "");
        assert_eq!(row["file_hash"], "");
        assert_eq!(row["row_count"], count);
    }
    for (family, count) in expected {
        node.assert_sql(&format!(
            "DELETE FROM game_import_meta WHERE family = '{family}' AND source_sha = '' AND file_hash = '' AND row_count = {count}"
        ));
    }
    assert!(node.query_rows("SELECT * FROM game_import_meta").is_empty());
}

fn quest_cells() -> impl Iterator<Item = (u16, u16)> {
    let x0 = lyracore_shared::terrain::cell_index(1_150.0).unwrap();
    let x1 = lyracore_shared::terrain::cell_index(1_400.0).unwrap();
    let y0 = lyracore_shared::terrain::cell_index(1_150.0).unwrap();
    let y1 = lyracore_shared::terrain::cell_index(1_250.0).unwrap();
    (x0.min(x1)..=x0.max(x1)).flat_map(move |x| (y0.min(y1)..=y0.max(y1)).map(move |y| (x, y)))
}

fn quest_navigation_rows() -> String {
    quest_cells()
        .map(|(x, y)| format!("0,{x},{y},50,,"))
        .collect::<Vec<_>>()
        .join(";")
}

// Outdoor graveyard selection needs the area at the site of death.
#[allow(dead_code)]
pub fn stage_quest_graveyard_area(node: &Standalone) {
    let cells: Vec<_> = quest_cells()
        .map(|(x, y)| terrain_cell(x, y, vec![50.0; 145], 12))
        .collect();
    put_terrain_cells(node, 0, &cells);
}

#[allow(dead_code)]
pub fn stage_quest_geometry(node: &Standalone) {
    replace_navigation_rows(node, &quest_navigation_rows());
    node.assert_call("debug_set_nav_enabled", &["true"]);
}

#[allow(dead_code)]
pub fn stage_preceding_quest_geometry(node: &Standalone) {
    node.assert_call("import_nav_chunks", &[&quest_navigation_rows()]);
    node.assert_call("debug_set_nav_enabled", &["true"]);
}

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

/// Writes navigation `rows` into the fixture navigation, as `debug_put_navigation_cells` does.
/// Rows are `map,x,y,base_z,walk,obs` separated by `;`, with `walk` and `obs` in hex; an empty
/// `walk` is all walkable and an empty `obs` holds no obstruction.
#[allow(dead_code)]
pub fn put_navigation_rows(node: &Standalone, rows: &str) {
    let hex = |text: &str| -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&text[at..at + 2], 16).expect("navigation row hex"))
            .collect()
    };
    let mut by_map: std::collections::BTreeMap<u32, Vec<serde_json::Value>> = Default::default();
    for row in rows.split(';').filter(|row| !row.is_empty()) {
        let fields: Vec<&str> = row.split(',').collect();
        assert_eq!(fields.len(), 6, "navigation row {row}");
        let walk = if fields[4].is_empty() {
            vec![0xff; lyracore_shared::nav::WALK_BYTES]
        } else {
            hex(fields[4])
        };
        by_map
            .entry(fields[0].parse().unwrap())
            .or_default()
            .push(serde_json::json!({
                "cell_x": fields[1].parse::<u16>().unwrap(),
                "cell_y": fields[2].parse::<u16>().unwrap(),
                "base_z": fields[3].parse::<f32>().unwrap(),
                "walk": walk,
                "obs": hex(fields[5]),
            }));
    }
    for (map_id, cells) in by_map {
        for batch in cells.chunks(32) {
            node.assert_call(
                "debug_put_navigation_cells",
                &[
                    &map_id.to_string(),
                    &serde_json::Value::from(batch.to_vec()).to_string(),
                ],
            );
        }
    }
}

/// Clears the fixture navigation of every map, then writes `rows` as `put_navigation_rows` does.
#[allow(dead_code)]
pub fn replace_navigation_rows(node: &Standalone, rows: &str) {
    for map in node.query_rows(
        "SELECT map_id FROM game_geometry_generation WHERE kind = 1 AND source_identity = 'fixture'",
    ) {
        node.assert_call("debug_clear_navigation_cells", &[&map["map_id"]]);
    }
    put_navigation_rows(node, rows);
}

/// The (map, cell x, cell y) of each navigation cell the Shard holds.
#[allow(dead_code)]
pub fn navigation_cells(node: &Standalone) -> Vec<(u32, u16, u16)> {
    node.query_rows("SELECT key FROM game_navigation_cell")
        .iter()
        .map(|row| {
            let key: u64 = row["key"].parse().unwrap();
            ((key >> 32) as u32, (key >> 16) as u16, key as u16)
        })
        .collect()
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

#[allow(dead_code)]
pub fn upgrade_playerbots(node: &mut Standalone, current: &[u8]) {
    node.assert_call("debug_prepare_playerbots_upgrade", &[]);
    node.publish_module_bytes(current);
    // A publish keeps the running Shard. The pre-0.1 fixture predates its tick cursor.
    node.insert_row("game_creature_tick_cursor", &[("id", &0), ("tick", &0)]);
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
        ("explicit_self", "false"),
        ("extras", "(none = ())"),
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
