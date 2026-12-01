//! A populated Package upgrade must preserve retained movement before continuation starts.

mod support;
use std::collections::BTreeMap;
use std::time::Duration;
use support::{poll_until, Standalone, POLL_TIMEOUT};

fn runner(node: &Standalone, bot: &str) -> BTreeMap<String, String> {
    node.query_rows(&format!(
        "SELECT * FROM pkg_playerbots_runner WHERE character_guid = {bot}"
    ))
    .into_iter()
    .next()
    .expect("runner missing")
}

fn position(node: &Standalone, bot: &str) -> f32 {
    node.query_rows(&format!(
        "SELECT x FROM game_world_entity WHERE guid = {bot}"
    ))[0]["x"]
        .parse()
        .unwrap()
}

#[test]
#[ignore = "requires preceding movement Wasm, SpacetimeDB, and the playerbots Package"]
fn playerbots_movement_upgrade_preserves_the_retained_destination() {
    let previous = std::env::var_os("PLAYERBOTS_MOVEMENT_PRECEDING_WASM")
        .expect("PLAYERBOTS_MOVEMENT_PRECEDING_WASM must name the preceding Module");
    let mut node = Standalone::start("playerbots-movement-upgrade");
    node.publish_module_bytes(&std::fs::read(previous).unwrap());
    node.assert_call("claim_operator", &[]);
    node.assert_call("install_guid_range", &["1000000"]);
    node.assert_call("playerbots_spawn_role", &["1", "1200", "1200", "50", "1"]);
    node.assert_call("playerbots_fixture_prepare", &[]);
    let bot = node.query_rows("SELECT character_guid FROM pkg_playerbots_bot")[0]["character_guid"]
        .clone();
    node.assert_call("playerbots_fixture_runner_stage", &[&bot, "false"]);
    for controller in [r#"{"frozen":[]}"#, r#"{"cohort":[]}"#] {
        node.assert_call("playerbots_select_controller", &[&bot, controller]);
    }
    assert!(poll_until(POLL_TIMEOUT, || runner(&node, &bot)
        ["foreground"]
        .contains("movement")));
    node.assert_call("playerbots_fixture_runner_stage", &[&bot, "false"]);
    let before = runner(&node, &bot);
    assert!(!before.contains_key("movement_due_micros"));
    crate::support::empty_core_dropped_tables(&node);
    node.publish_module();
    let migrated = runner(&node, &bot);
    for (field, value) in &before {
        assert_eq!(migrated[field], *value, "migration changed {field}");
    }
    assert_eq!(migrated["movement_due_micros"], i64::MAX.to_string());
    std::thread::sleep(Duration::from_secs(1));
    node.assert_call("playerbots_fixture_runner_pass_once", &[&bot]);
    assert!(
        node.query_rows(&format!(
            "SELECT due_micros FROM pkg_playerbots_movement WHERE character_guid = {bot}"
        ))[0]["due_micros"]
            .parse::<i64>()
            .unwrap()
            < i64::MAX
    );
    assert!(poll_until(Duration::from_secs(6), || (position(
        &node, &bot
    ) - 1238.0)
        .abs()
        < 0.1));
    std::fs::write(
        support::log_dir().join(format!("{}-migration.json", node.shard_name())),
        serde_json::to_vec_pretty(&serde_json::json!({"before": before, "migrated": migrated,
            "arrived": runner(&node, &bot)}))
        .unwrap(),
    )
    .unwrap();
}

#[test]
#[ignore = "requires preceding Runner Wasm, SpacetimeDB, and the playerbots Package"]
fn playerbots_movement_queue_survives_populated_upgrade_and_restart() {
    let current = support::module_bytes();
    let previous = std::env::var_os("PLAYERBOTS_RUNNER_PRECEDING_WASM")
        .expect("PLAYERBOTS_RUNNER_PRECEDING_WASM must name the preceding Module");
    let mut node = Standalone::start_persistent("playerbots-movement-queue-upgrade");
    node.publish_module_bytes(&std::fs::read(previous).unwrap());
    node.assert_call("claim_operator", &[]);
    node.assert_call("install_guid_range", &["1000000"]);
    node.assert_call("playerbots_spawn_role", &["1", "1200", "1200", "50", "1"]);
    node.assert_call("playerbots_fixture_prepare", &[]);
    let bot = node.query_rows("SELECT character_guid FROM pkg_playerbots_bot")[0]["character_guid"]
        .clone();
    node.assert_call("playerbots_fixture_runner_stage", &[&bot, "false"]);
    for controller in [r#"{"frozen":[]}"#, r#"{"cohort":[]}"#] {
        node.assert_call("playerbots_select_controller", &[&bot, controller]);
    }
    assert!(poll_until(POLL_TIMEOUT, || runner(&node, &bot)
        ["foreground"]
        .contains("movement")));
    node.assert_call("playerbots_fixture_runner_stage", &[&bot, "false"]);
    node.clear_schedule("game_creature_move_schedule");
    node.assert_sql(&format!(
        "UPDATE pkg_playerbots_runner SET movement_due_micros = {} WHERE character_guid = {bot}",
        i64::MAX - 1
    ));
    let spline = node.query_rows(&format!(
        "SELECT start_micros, dur_ms FROM game_creature_spline WHERE guid = {bot}"
    ));
    let arrival_micros = spline[0]["start_micros"].parse::<u128>().unwrap()
        + u128::from(spline[0]["dur_ms"].parse::<u32>().unwrap()) * 1000;
    let before = runner(&node, &bot);
    assert_ne!(before["movement_due_micros"], i64::MAX.to_string());
    crate::support::empty_core_dropped_tables(&node);
    node.publish_module_bytes(current);
    assert_eq!(runner(&node, &bot), before);
    assert!(node
        .query_rows("SELECT * FROM pkg_playerbots_movement")
        .is_empty());
    node.assert_call("playerbots_fixture_runner_pass", &[]);
    let queue = node.query_rows("SELECT * FROM pkg_playerbots_movement");
    assert_eq!(queue.len(), 1);
    let migrated = runner(&node, &bot);
    assert_eq!(migrated["movement_due_micros"], i64::MAX.to_string());
    for field in [
        "history",
        "chosen",
        "objective",
        "observed_micros",
        "next_eligible_micros",
    ] {
        assert_eq!(migrated[field], before[field], "migration changed {field}");
    }
    node.restart_persistent();
    assert_eq!(
        node.query_rows("SELECT * FROM pkg_playerbots_movement"),
        queue
    );
    assert_eq!(runner(&node, &bot), migrated);
    assert!(poll_until(POLL_TIMEOUT, || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros()
            >= arrival_micros
    }));
    assert!((position(&node, &bot) - 1238.0).abs() > 0.1);
    node.assert_sql(&format!(
        "UPDATE pkg_playerbots_movement SET due_micros = 0 WHERE character_guid = {bot}"
    ));
    node.assert_call("playerbots_fixture_runner_pass", &[]);
    assert!(
        (position(&node, &bot) - 1238.0).abs() < 0.1,
        "continuation must catch up the elapsed spline before planning"
    );
    assert!(node
        .query_rows("SELECT * FROM pkg_playerbots_movement")
        .is_empty());
    node.assert_call("debug_repair_after_publish", &[]);
    assert!(
        poll_until(Duration::from_secs(8), || {
            (position(&node, &bot) - 1238.0).abs() < 0.1
                && node
                    .query_rows("SELECT * FROM pkg_playerbots_movement")
                    .is_empty()
        }),
        "retained movement did not finish: runner={:?}, queue={:?}",
        runner(&node, &bot),
        node.query_rows("SELECT * FROM pkg_playerbots_movement")
    );
    std::fs::write(
        support::log_dir().join(format!("{}-migration.json", node.shard_name())),
        serde_json::to_vec_pretty(
            &serde_json::json!({"before": before, "migrated": migrated, "queue": queue,
            "arrived": runner(&node, &bot)}),
        )
        .unwrap(),
    )
    .unwrap();
}

#[test]
#[ignore = "requires preceding movement Wasm, SpacetimeDB, and the playerbots Package"]
fn playerbots_waypoint_upgrade_preserves_an_existing_single_leg() {
    let previous = std::env::var_os("PLAYERBOTS_MOVEMENT_PRECEDING_WASM")
        .expect("PLAYERBOTS_MOVEMENT_PRECEDING_WASM must name the preceding Module");
    let mut node = Standalone::start("playerbots-waypoint-upgrade");
    node.publish_module_bytes(&std::fs::read(previous).unwrap());
    node.assert_call("claim_operator", &[]);
    node.assert_call("install_guid_range", &["1000000"]);
    node.assert_call("playerbots_spawn_role", &["1", "1200", "1200", "50", "1"]);
    node.assert_call("playerbots_fixture_prepare", &[]);
    let bot = node.query_rows("SELECT character_guid FROM pkg_playerbots_bot")[0]["character_guid"]
        .clone();
    node.clear_schedule("game_creature_move_schedule");
    node.assert_call("playerbots_fixture_runner_stage", &[&bot, "false"]);
    node.assert_call("playerbots_fixture_move", &[&bot, "1240"]);
    let before = node.query_rows(&format!(
        "SELECT * FROM game_creature_spline WHERE guid = {bot}"
    ));
    assert_eq!(before.len(), 1);
    assert!(!before[0].contains_key("path"));
    let characters = node.query_rows("SELECT guid, name FROM game_character");
    crate::support::empty_core_dropped_tables(&node);
    node.publish_module();
    let migrated = node.query_rows(&format!(
        "SELECT * FROM game_creature_spline WHERE guid = {bot}"
    ));
    assert_eq!(migrated.len(), 1);
    for (field, value) in &before[0] {
        assert_eq!(migrated[0][field], *value, "migration changed {field}");
    }
    assert!(migrated[0]["path"].contains("none"));
    assert_eq!(
        node.query_rows("SELECT guid, name FROM game_character"),
        characters
    );
    std::fs::write(
        support::log_dir().join(format!("{}-migration.json", node.shard_name())),
        serde_json::to_vec_pretty(&serde_json::json!({"before": before, "migrated": migrated}))
            .unwrap(),
    )
    .unwrap();
}
