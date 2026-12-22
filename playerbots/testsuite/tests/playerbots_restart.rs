//! A Shard Start takes every bot's body, and the next decision puts it back.

mod support;
use support::Standalone;

#[test]
#[ignore = "requires the pinned Standalone and Module Wasm"]
fn a_bot_forgets_its_surroundings_at_a_restart_and_returns_at_its_next_decision() {
    let mut node = Standalone::start("playerbots-restart");
    node.publish_module();
    node.assert_call("claim_operator", &[]);
    node.assert_call("install_guid_range", &["1000000"]);
    node.clear_schedule("game_creature_move_schedule");
    node.assert_call(
        "playerbots_spawn_class_role",
        &["1", "1200", "1200", "50", "1", "0"],
    );
    let guid = &node.query_rows("SELECT character_guid FROM pkg_playerbots_bot")[0]
        ["character_guid"]
        .clone();
    let bodies = || {
        node.query_rows(&format!(
            "SELECT guid FROM game_world_entity WHERE guid = {guid}"
        ))
        .len()
    };
    node.assert_call("playerbots_fixture_runner_pass_once", &[guid]);
    assert_eq!(bodies(), 1);
    let runner = || {
        node.query_rows(&format!(
            "SELECT objective_sequence, objective, chosen, foreground FROM pkg_playerbots_runner \
             WHERE character_guid = {guid}"
        ))
        .remove(0)
    };
    let before = runner();
    assert!(before["chosen"].contains("some"), "{before:?}");

    node.assert_sql("DELETE FROM game_creature_tick_cursor");
    node.assert_call("debug_start_shard", &[]);

    assert_eq!(bodies(), 0);
    let after = runner();
    assert!(
        after["chosen"].contains("none") && after["foreground"].contains("none"),
        "{after:?}"
    );
    assert_eq!(
        [&after["objective_sequence"], &after["objective"]],
        [&before["objective_sequence"], &before["objective"]],
        "it goes on with what it was doing"
    );
    assert!(node
        .query_rows("SELECT id FROM pkg_playerbots_action")
        .is_empty());

    node.assert_call("playerbots_fixture_runner_pass_once", &[guid]);
    assert_eq!(bodies(), 1);
}
