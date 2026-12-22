//! A Shard Start takes every bot's body, and the next decision puts it back.

mod support;
use support::Standalone;

const TIMED_ITEM: u32 = 5_091_330;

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
            "SELECT * FROM pkg_playerbots_runner WHERE character_guid = {guid}"
        ))
        .remove(0)
    };
    node.insert_row(
        "game_item_template",
        &[
            ("entry", &TIMED_ITEM),
            ("name", &"Timed item"),
            ("max_stack", &1),
            ("duration_secs", &600),
        ],
    );
    node.assert_call("debug_grant_item", &[guid, &TIMED_ITEM.to_string(), "1"]);
    let countdown_paused = || {
        node.query_rows(&format!(
            "SELECT paused FROM game_item_lifetime WHERE owner_guid = {guid}"
        ))[0]["paused"]
            .clone()
    };
    assert_eq!(countdown_paused(), "false");
    let before = runner();
    assert!(before["chosen"].contains("some"), "{before:?}");

    let restart = || {
        node.assert_sql("DELETE FROM game_creature_tick_cursor");
        node.assert_call("debug_start_shard", &[]);
    };
    restart();

    assert_eq!(bodies(), 0);
    assert_eq!(
        countdown_paused(),
        "true",
        "a bot that was never away before leaves like any Character"
    );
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
    restart();
    assert_eq!(runner(), after, "a second start finds nothing to forget");

    node.assert_call("playerbots_fixture_runner_pass_once", &[guid]);
    assert_eq!(bodies(), 1);
    assert_eq!(countdown_paused(), "false");
}
