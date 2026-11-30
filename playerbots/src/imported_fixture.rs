#![expect(
    clippy::disallowed_fields,
    reason = "debug fixtures stage and assert stored rows"
)]

use crate::tables::{game_config, game_start_position, game_world_entity};
use spacetimedb::{reducer, table, ReducerContext, SpacetimeType, Table};

use super::{pkg_playerbots_bot, Controller};

const IMPORTED_BOT_COUNT: usize = 25;
const IMPORTED_SPOT_LIMIT: usize = 100;
const IMPORTED_SPOT_CLEARANCE_YD: f32 = 1.5;

#[derive(SpacetimeType, Clone)]
pub struct ImportedBot {
    pub character_guid: u64,
    pub class: u8,
    pub role: u8,
    pub map_id: u32,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub level: u32,
    pub xp: u32,
    pub first_due_offset_micros: i64,
}

#[table(accessor = pkg_playerbots_imported_fixture, public)]
pub struct ImportedFixture {
    #[primary_key]
    pub id: u8,
    pub seed: u32,
    pub bots: Vec<ImportedBot>,
    pub source_revision: String,
    pub dump_sha256: String,
    pub navigation: crate::actor::movement::NavigationInputs,
    pub staged_micros: i64,
    pub started_micros: Option<i64>,
}

fn imported_inputs(
    ctx: &ReducerContext,
    source_revision: &str,
    dump_sha256: &str,
) -> Result<crate::actor::movement::NavigationInputs, String> {
    for (value, length) in [(source_revision, 40), (dump_sha256, 64)] {
        if value.len() != length || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("imported fixture needs exact source and dump identities".to_string());
        }
    }
    for family in [
        "creatures",
        "items",
        "loot",
        "gossip",
        "quests",
        "gameobjects",
        "trainers",
        "casts",
        "creature-ai",
        "globals",
        "spellmeta",
        "spell",
        "dbc",
    ] {
        let revision = crate::actor::import_revision(ctx, family)
            .ok_or_else(|| format!("imported fixture is missing the {family} import"))?;
        if revision.source_sha != source_revision || revision.file_hash != dump_sha256 {
            return Err(format!("imported fixture has different {family} inputs"));
        }
    }
    let navigation = crate::actor::movement::inputs(ctx, 0);
    if !navigation.navigation_enabled
        || !navigation.collision_enabled
        || !navigation.coverage_enabled
        || navigation.imported_revision.is_none()
        || navigation.static_generation.is_none()
        || navigation.static_generation != navigation.coverage_generation
    {
        return Err(
            "imported fixture needs active navigation and complete collision coverage".to_string(),
        );
    }
    if ctx.db.game_config().id().find(0).map(|row| row.xp_rate) != Some(1.0) {
        return Err("imported fixture needs the ordinary XP rate".to_string());
    }
    Ok(navigation)
}

/// Create level-one Characters and freeze them in one transaction. Imported content stays intact.
#[reducer]
pub fn playerbots_imported_stage(
    ctx: &ReducerContext,
    seed: u32,
    source_revision: String,
    dump_sha256: String,
) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    if !(1..=30).contains(&seed) {
        return Err("imported fixture needs seed 1 through 30".to_string());
    }
    if ctx.db.pkg_playerbots_bot().count() != 0
        || ctx
            .db
            .pkg_playerbots_imported_fixture()
            .id()
            .find(0)
            .is_some()
    {
        return Err("imported fixture needs an empty roster and a fresh manifest".to_string());
    }
    let navigation = imported_inputs(ctx, &source_revision, &dump_sha256)?;
    super::ensure_defaults(ctx);
    let mut bots: Vec<ImportedBot> = Vec::with_capacity(IMPORTED_BOT_COUNT);
    let mut candidate_index = 0;
    for index in 0..IMPORTED_BOT_COUNT {
        let (class, role) = match index % 3 {
            0 => (super::class::WARRIOR, super::ROLE_TANK),
            1 => (super::class::PRIEST, super::ROLE_HEALER),
            _ => (super::class::MAGE, super::ROLE_DPS),
        };
        let start = ctx
            .db
            .game_start_position()
            .race_class()
            .find((u16::from(super::BOT_RACE) << 8) | u16::from(class))
            .ok_or("imported class start is missing")?;
        if start.map_id != 0 || start.zone_id != 12 {
            return Err("imported fixture requires the Human Northshire start".to_string());
        }
        let (x, y, z) = loop {
            if candidate_index == IMPORTED_SPOT_LIMIT {
                return Err(format!(
                    "imported bot {index} found no distinct walkable start in \
                     {IMPORTED_SPOT_LIMIT} bounded candidates"
                ));
            }
            let spot = super::spawn_spot(ctx, (start.x, start.y, start.z), candidate_index);
            candidate_index += 1;
            let ground = crate::actor::movement::ground_z(ctx, start.map_id, spot.0, spot.1);
            let separated = bots
                .iter()
                .all(|bot| (bot.x - spot.0).hypot(bot.y - spot.1) > IMPORTED_SPOT_CLEARANCE_YD);
            if ground.is_some_and(f32::is_finite)
                && crate::actor::movement::walkable(ctx, start.map_id, spot.0, spot.1) == Some(true)
                && spot.2.is_finite()
                && separated
            {
                break spot;
            }
        };
        let guid = super::spawn_one(
            ctx,
            (super::BOT_RACE, class),
            role,
            super::role_name_stem(role),
            start.map_id,
            (x, y, z),
            1,
        )?;
        super::runner::playerbots_select_controller(ctx, guid, Controller::Frozen)?;
        let entity = ctx
            .db
            .game_world_entity()
            .guid()
            .find(guid)
            .ok_or("imported bot disappeared during staging")?;
        if entity.level != 1 || entity.xp != 0 {
            return Err("imported bot must start at level one with zero XP".to_string());
        }
        bots.push(ImportedBot {
            character_guid: guid,
            class,
            role,
            map_id: entity.map_id,
            x: entity.x,
            y: entity.y,
            z: entity.z,
            level: entity.level,
            xp: entity.xp,
            first_due_offset_micros: ((index as i64 + i64::from(seed)) % 10) * 100_000,
        });
    }
    ctx.db
        .pkg_playerbots_imported_fixture()
        .insert(ImportedFixture {
            id: 0,
            seed,
            bots,
            source_revision,
            dump_sha256,
            navigation,
            staged_micros: ctx.timestamp.to_micros_since_unix_epoch(),
            started_micros: None,
        });
    Ok(())
}

/// Require the parked imported roster to match its manifest and the supplied geometry exactly.
#[cfg(feature = "debug_reducers")]
#[reducer]
pub fn playerbots_fixture_imported_staged(ctx: &ReducerContext) -> Result<(), String> {
    use super::runner::pkg_playerbots_runner;

    crate::package::require_operator(ctx)?;
    let fixture = ctx
        .db
        .pkg_playerbots_imported_fixture()
        .id()
        .find(0)
        .ok_or("imported fixture has not been staged")?;
    if fixture.started_micros.is_some()
        || fixture.bots.len() != IMPORTED_BOT_COUNT
        || ctx.db.pkg_playerbots_bot().count() as usize != IMPORTED_BOT_COUNT
        || ctx.db.pkg_playerbots_runner().count() as usize != IMPORTED_BOT_COUNT
        || crate::actor::movement::inputs(ctx, 0) != fixture.navigation
    {
        return Err("imported fixture is not an exact parked roster".to_string());
    }
    let mut guids = std::collections::BTreeSet::new();
    for (index, staged) in fixture.bots.iter().enumerate() {
        let bot = ctx
            .db
            .pkg_playerbots_bot()
            .by_character()
            .filter(staged.character_guid)
            .next()
            .ok_or("staged imported bot is absent")?;
        let entity = ctx
            .db
            .game_world_entity()
            .guid()
            .find(staged.character_guid)
            .ok_or("staged imported Character is absent")?;
        let runner = ctx
            .db
            .pkg_playerbots_runner()
            .character_guid()
            .find(staged.character_guid)
            .ok_or("staged imported Runner is absent")?;
        let expected_offset = ((index as i64 + i64::from(fixture.seed)) % 10) * 100_000;
        if !guids.insert(staged.character_guid)
            || bot.class != staged.class
            || bot.role != staged.role
            || bot.controller != Controller::Frozen
            || bot.home_map != staged.map_id
            || bot.home_x != staged.x
            || bot.home_y != staged.y
            || bot.home_z != staged.z
            || entity.map_id != staged.map_id
            || entity.x != staged.x
            || entity.y != staged.y
            || entity.z != staged.z
            || entity.level != staged.level
            || entity.xp != staged.xp
            || staged.level != 1
            || staged.xp != 0
            || staged.first_due_offset_micros != expected_offset
            || runner.objective.is_some()
            || runner.foreground.is_some()
            || !crate::actor::movement::ground_z(ctx, staged.map_id, staged.x, staged.y)
                .is_some_and(f32::is_finite)
            || crate::actor::movement::walkable(ctx, staged.map_id, staged.x, staged.y)
                != Some(true)
        {
            return Err(format!(
                "imported bot {index} differs from its parked manifest"
            ));
        }
    }
    Ok(())
}

/// Start the complete roster once. The ordinary scheduler owns all later progression.
#[reducer]
pub fn playerbots_imported_begin(ctx: &ReducerContext) -> Result<(), String> {
    crate::package::require_operator(ctx)?;
    let mut fixture = ctx
        .db
        .pkg_playerbots_imported_fixture()
        .id()
        .find(0)
        .ok_or("imported fixture has not been staged")?;
    if fixture.started_micros.is_some() {
        return Ok(());
    }
    if imported_inputs(ctx, &fixture.source_revision, &fixture.dump_sha256)? != fixture.navigation {
        return Err("imported geometry changed after staging".to_string());
    }
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    for staged in &fixture.bots {
        super::runner::playerbots_select_controller(
            ctx,
            staged.character_guid,
            Controller::Cohort,
        )?;
        let mut bot = ctx
            .db
            .pkg_playerbots_bot()
            .by_character()
            .filter(staged.character_guid)
            .next()
            .ok_or("staged imported bot is absent")?;
        bot.next_think_micros = now.saturating_add(staged.first_due_offset_micros);
        ctx.db.pkg_playerbots_bot().id().update(bot);
    }
    fixture.started_micros = Some(now);
    ctx.db
        .pkg_playerbots_imported_fixture()
        .id()
        .update(fixture);
    Ok(())
}
