//! A versioned catalog of quest work this Package can execute with current core operations.

use crate::tables::{
    game_character_quest, game_creature_loot, game_creature_quest, game_gameobject_loot,
    game_gameobject_quest, game_gameobject_template, game_item_template, game_quest_cast_objective,
    game_quest_event_requirement, game_quest_objective, game_quest_template,
};
use spacetimedb::{table, ReducerContext, Table};
use std::cell::OnceCell;
use std::collections::BTreeMap;

pub const CATALOG_NAME: &str = "starting-areas-supported-v3";
pub const CATALOG_REVISION: u64 = 3;
pub const CATALOG_BLUEPRINT_REVISION: &str =
    "vmangos:a8ce8ecc8e9c9d00dfe23321d0763cf8aee19677c836f1e1b9acc15fb1fbd5c9";
const DESTINATION_LIMIT: usize = 128;
const AVAILABLE_QUEST_RADIUS_YD: f32 = 1_500.0;
const WAIT_MICROS: i64 = 30_000_000;
const REFRESH_INTERVAL_MICROS: i64 = 30_000_000;
pub(super) const CATALOG_WALK_LIMIT: usize = 32;

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CatalogEntityKind {
    Creature,
    GameObject,
}

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatalogObjectiveKind {
    TalkOnly,
    KillCreature,
    CollectItem,
    UseGameObject,
    ExploreAreaTrigger,
    Escort,
    ScriptedEvent,
    Transport,
    ComplexGameObject,
}

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectiveExecutor {
    Talk,
    Attack,
    CreatureLoot,
    GameObjectLoot,
    ProvidedItem,
    SimpleGameObject,
}

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingCapability {
    MissingCatalog,
    MissingQuestTemplate,
    ChangedEligibility,
    MissingStartRelation,
    MissingStartDestination,
    MissingActualEndRelation,
    MissingActualEndDestination,
    ObjectiveMismatch,
    MissingSourceDestination,
    MissingItemTemplate,
    MissingLootSource,
    CastObjective,
    Exploration,
    Escort,
    ScriptedEvent,
    Transport,
    ComplexGameObject,
    UnknownObjective,
    MissingProvidedItem,
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug, PartialEq)]
pub struct CatalogDestination {
    pub kind: CatalogEntityKind,
    pub entry: u32,
    pub guid: u64,
    pub map_id: u32,
    pub instance_id: u64,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug, PartialEq)]
pub struct CatalogWorkArea {
    pub map_id: u32,
    pub instance_id: u64,
    pub min_x: f32,
    pub max_x: f32,
    pub min_y: f32,
    pub max_y: f32,
}

#[table(accessor = pkg_playerbots_quest_catalog, public)]
pub struct PlayerbotsQuestCatalog {
    #[primary_key]
    pub revision: u64,
    pub name: String,
    pub blueprint_revision: String,
    pub reference_source_revision: String,
    pub content_revision: String,
    pub quest_count: u32,
    pub refresh_after_micros: i64,
}

#[table(accessor = pkg_playerbots_catalog_seed, public)]
pub struct PlayerbotsCatalogSeed {
    #[primary_key]
    pub class: u8,
    pub fixture_seed: u64,
    pub catalog_revision: u64,
    pub quest_order: Vec<u32>,
}

#[table(
    accessor = pkg_playerbots_catalog_quest,
    public,
    index(accessor = by_order, btree(columns = [catalog_revision, catalog_order]))
)]
pub struct PlayerbotsCatalogQuest {
    #[primary_key]
    pub quest_entry: u32,
    pub catalog_revision: u64,
    pub catalog_order: u16,
    pub min_level: u32,
    pub required_races: u32,
    pub required_classes: u32,
    pub prerequisite_quest: u32,
    pub start_kind: CatalogEntityKind,
    pub start_entry: u32,
    pub start_destinations: Vec<CatalogDestination>,
    pub actual_ender_kind: CatalogEntityKind,
    pub actual_ender_entry: u32,
    pub actual_ender_destinations: Vec<CatalogDestination>,
    pub content_revision: String,
}

#[table(
    accessor = pkg_playerbots_catalog_objective,
    public,
    index(accessor = by_quest, btree(columns = [quest_entry]))
)]
pub struct PlayerbotsCatalogObjective {
    #[primary_key]
    pub id: u64,
    pub quest_entry: u32,
    pub objective_index: u8,
    pub kind: CatalogObjectiveKind,
    pub target_entry: u32,
    pub required_count: u32,
    pub executor: ObjectiveExecutor,
    pub source_kind: Option<CatalogEntityKind>,
    pub source_entries: Vec<u32>,
    pub source_destinations: Vec<CatalogDestination>,
    pub work_area: Option<CatalogWorkArea>,
    pub destination_evidence_revision: String,
    pub catalog_revision: u64,
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug, PartialEq)]
pub struct RetainedQuestTarget {
    pub objective_index: u8,
    pub kind: CatalogObjectiveKind,
    pub target_entry: u32,
    pub required_count: u32,
    pub executor: ObjectiveExecutor,
    pub source: Option<CatalogDestination>,
}

#[derive(spacetimedb::SpacetimeType, Clone, Debug, PartialEq)]
pub struct RetainedPosition {
    pub map_id: u32,
    pub instance_id: u64,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

#[table(accessor = pkg_playerbots_quest_objective, public)]
pub struct PlayerbotsQuestObjective {
    #[primary_key]
    pub character_guid: u64,
    pub runner_objective_identity: u64,
    pub quest_entry: u32,
    pub target: RetainedQuestTarget,
    pub actual_ender_kind: CatalogEntityKind,
    pub actual_ender_entry: u32,
    pub actual_ender: CatalogDestination,
    pub destination: CatalogDestination,
    pub destination_evidence_revision: String,
    pub catalog_revision: u64,
    pub reference_source_revision: String,
    pub content_revision: String,
    #[default(None::<CatalogWorkArea>)]
    pub work_area: Option<CatalogWorkArea>,
    #[default(None::<RetainedPosition>)]
    pub safe_position: Option<RetainedPosition>,
}

crate::character_owned!(delete, fn sweep_delete_pkg_playerbots_quest_objective(ctx, character_guid) {
    ctx.db.pkg_playerbots_quest_objective().character_guid().delete(character_guid);
});
crate::character_owned!(transfer, fn sweep_transfer_pkg_playerbots_quest_objective(ctx, character_guid, io) {
    table = pkg_playerbots_quest_objective,
    primary_key = character_guid,
});

#[derive(spacetimedb::SpacetimeType, Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuestAdmissionState {
    Admitted,
    Ineligible,
    Unsupported,
    Waiting,
}

#[table(accessor = pkg_playerbots_quest_admission, public)]
pub struct PlayerbotsQuestAdmission {
    #[primary_key]
    pub character_guid: u64,
    pub considered_quest: u32,
    pub selected_quest: Option<u32>,
    pub state: QuestAdmissionState,
    pub missing_capability: Option<MissingCapability>,
    pub detail: String,
    pub catalog_revision: u64,
    pub observed_micros: i64,
    pub wait_until_micros: i64,
}

crate::character_owned!(delete, fn sweep_delete_pkg_playerbots_quest_admission(ctx, character_guid) {
    ctx.db.pkg_playerbots_quest_admission().character_guid().delete(character_guid);
});
crate::character_owned!(not_transported, fn sweep_transfer_pkg_playerbots_quest_admission());

#[derive(Clone, Copy)]
struct EntityDefinition {
    kind: CatalogEntityKind,
    entry: u32,
}

#[derive(Clone, Copy)]
struct ObjectiveDefinition {
    index: u8,
    kind: CatalogObjectiveKind,
    target_entry: u32,
    required_count: u32,
    executor: ObjectiveExecutor,
    source_kind: Option<CatalogEntityKind>,
    source_entries: &'static [u32],
}

#[derive(Clone, Copy)]
struct QuestDefinition {
    map_id: u32,
    entry: u32,
    min_level: u32,
    required_races: u32,
    required_classes: u32,
    prerequisite_quest: u32,
    start: EntityDefinition,
    actual_ender: EntityDefinition,
    objectives: &'static [ObjectiveDefinition],
}

const fn creature(entry: u32) -> EntityDefinition {
    EntityDefinition {
        kind: CatalogEntityKind::Creature,
        entry,
    }
}

const fn gameobject(entry: u32) -> EntityDefinition {
    EntityDefinition {
        kind: CatalogEntityKind::GameObject,
        entry,
    }
}

const TALK: &[ObjectiveDefinition] = &[ObjectiveDefinition {
    index: 0,
    kind: CatalogObjectiveKind::TalkOnly,
    target_entry: 0,
    required_count: 0,
    executor: ObjectiveExecutor::Talk,
    source_kind: None,
    source_entries: &[],
}];
const Q7: &[ObjectiveDefinition] = &[ObjectiveDefinition {
    index: 0,
    kind: CatalogObjectiveKind::KillCreature,
    target_entry: 6,
    required_count: 10,
    executor: ObjectiveExecutor::Attack,
    source_kind: Some(CatalogEntityKind::Creature),
    source_entries: &[6],
}];
const Q33: &[ObjectiveDefinition] = &[ObjectiveDefinition {
    index: 0,
    kind: CatalogObjectiveKind::CollectItem,
    target_entry: 750,
    required_count: 8,
    executor: ObjectiveExecutor::CreatureLoot,
    source_kind: Some(CatalogEntityKind::Creature),
    source_entries: &[299, 69],
}];
const Q18: &[ObjectiveDefinition] = &[ObjectiveDefinition {
    index: 0,
    kind: CatalogObjectiveKind::CollectItem,
    target_entry: 752,
    required_count: 12,
    executor: ObjectiveExecutor::CreatureLoot,
    source_kind: Some(CatalogEntityKind::Creature),
    source_entries: &[38],
}];
const Q3904: &[ObjectiveDefinition] = &[ObjectiveDefinition {
    index: 0,
    kind: CatalogObjectiveKind::CollectItem,
    target_entry: 11119,
    required_count: 8,
    executor: ObjectiveExecutor::GameObjectLoot,
    source_kind: Some(CatalogEntityKind::GameObject),
    source_entries: &[161557],
}];
const Q3905: &[ObjectiveDefinition] = &[ObjectiveDefinition {
    index: 0,
    kind: CatalogObjectiveKind::CollectItem,
    target_entry: 11125,
    required_count: 1,
    executor: ObjectiveExecutor::ProvidedItem,
    source_kind: None,
    source_entries: &[],
}];

const Q179: &[ObjectiveDefinition] = &[ObjectiveDefinition {
    index: 0,
    kind: CatalogObjectiveKind::CollectItem,
    target_entry: 750,
    required_count: 8,
    executor: ObjectiveExecutor::CreatureLoot,
    source_kind: Some(CatalogEntityKind::Creature),
    source_entries: &[705, 704],
}];
const Q233: &[ObjectiveDefinition] = &[ObjectiveDefinition {
    index: 0,
    kind: CatalogObjectiveKind::CollectItem,
    target_entry: 2187,
    required_count: 1,
    executor: ObjectiveExecutor::ProvidedItem,
    source_kind: None,
    source_entries: &[],
}];
const Q364: &[ObjectiveDefinition] = &[
    ObjectiveDefinition {
        index: 0,
        kind: CatalogObjectiveKind::KillCreature,
        target_entry: 1501,
        required_count: 8,
        executor: ObjectiveExecutor::Attack,
        source_kind: Some(CatalogEntityKind::Creature),
        source_entries: &[1501],
    },
    ObjectiveDefinition {
        index: 1,
        kind: CatalogObjectiveKind::KillCreature,
        target_entry: 1502,
        required_count: 8,
        executor: ObjectiveExecutor::Attack,
        source_kind: Some(CatalogEntityKind::Creature),
        source_entries: &[1502],
    },
];
const Q456: &[ObjectiveDefinition] = &[
    ObjectiveDefinition {
        index: 0,
        kind: CatalogObjectiveKind::KillCreature,
        target_entry: 2031,
        required_count: 7,
        executor: ObjectiveExecutor::Attack,
        source_kind: Some(CatalogEntityKind::Creature),
        source_entries: &[2031],
    },
    ObjectiveDefinition {
        index: 1,
        kind: CatalogObjectiveKind::KillCreature,
        target_entry: 1984,
        required_count: 4,
        executor: ObjectiveExecutor::Attack,
        source_kind: Some(CatalogEntityKind::Creature),
        source_entries: &[1984],
    },
];
const Q457: &[ObjectiveDefinition] = &[
    ObjectiveDefinition {
        index: 0,
        kind: CatalogObjectiveKind::KillCreature,
        target_entry: 2032,
        required_count: 7,
        executor: ObjectiveExecutor::Attack,
        source_kind: Some(CatalogEntityKind::Creature),
        source_entries: &[2032],
    },
    ObjectiveDefinition {
        index: 1,
        kind: CatalogObjectiveKind::KillCreature,
        target_entry: 1985,
        required_count: 7,
        executor: ObjectiveExecutor::Attack,
        source_kind: Some(CatalogEntityKind::Creature),
        source_entries: &[1985],
    },
];
const Q747: &[ObjectiveDefinition] = &[
    ObjectiveDefinition {
        index: 0,
        kind: CatalogObjectiveKind::CollectItem,
        target_entry: 4739,
        required_count: 7,
        executor: ObjectiveExecutor::CreatureLoot,
        source_kind: Some(CatalogEntityKind::Creature),
        source_entries: &[2955],
    },
    ObjectiveDefinition {
        index: 1,
        kind: CatalogObjectiveKind::CollectItem,
        target_entry: 4740,
        required_count: 7,
        executor: ObjectiveExecutor::CreatureLoot,
        source_kind: Some(CatalogEntityKind::Creature),
        source_entries: &[2955],
    },
];
const Q788: &[ObjectiveDefinition] = &[ObjectiveDefinition {
    index: 0,
    kind: CatalogObjectiveKind::KillCreature,
    target_entry: 3098,
    required_count: 10,
    executor: ObjectiveExecutor::Attack,
    source_kind: Some(CatalogEntityKind::Creature),
    source_entries: &[3098],
}];

const QUESTS: &[QuestDefinition] = &[
    QuestDefinition {
        map_id: 0,
        entry: 783,
        min_level: 1,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 0,
        start: creature(823),
        actual_ender: creature(197),
        objectives: TALK,
    },
    QuestDefinition {
        map_id: 0,
        entry: 7,
        min_level: 1,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 783,
        start: creature(197),
        actual_ender: creature(197),
        objectives: Q7,
    },
    QuestDefinition {
        map_id: 0,
        entry: 5261,
        min_level: 1,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 783,
        start: creature(823),
        actual_ender: creature(196),
        objectives: TALK,
    },
    QuestDefinition {
        map_id: 0,
        entry: 33,
        min_level: 1,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 5261,
        start: creature(196),
        actual_ender: creature(196),
        objectives: Q33,
    },
    QuestDefinition {
        map_id: 0,
        entry: 18,
        min_level: 2,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 783,
        start: creature(823),
        actual_ender: creature(823),
        objectives: Q18,
    },
    QuestDefinition {
        map_id: 0,
        entry: 3903,
        min_level: 2,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 0,
        start: creature(823),
        actual_ender: creature(9296),
        objectives: TALK,
    },
    QuestDefinition {
        map_id: 0,
        entry: 3904,
        min_level: 2,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 3903,
        start: creature(9296),
        actual_ender: creature(9296),
        objectives: Q3904,
    },
    QuestDefinition {
        map_id: 0,
        entry: 3905,
        min_level: 2,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 3904,
        start: creature(9296),
        actual_ender: creature(952),
        objectives: Q3905,
    },
    QuestDefinition {
        map_id: 0,
        entry: 40,
        min_level: 7,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 0,
        start: creature(241),
        actual_ender: creature(240),
        objectives: TALK,
    },
    QuestDefinition {
        map_id: 0,
        entry: 35,
        min_level: 7,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 40,
        start: creature(240),
        actual_ender: creature(261),
        objectives: TALK,
    },
    QuestDefinition {
        map_id: 0,
        entry: 37,
        min_level: 7,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 35,
        start: creature(261),
        actual_ender: gameobject(55),
        objectives: TALK,
    },
    QuestDefinition {
        map_id: 0,
        entry: 45,
        min_level: 7,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 37,
        start: gameobject(55),
        actual_ender: gameobject(56),
        objectives: TALK,
    },
    QuestDefinition {
        map_id: 0,
        entry: 179,
        min_level: 1,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 0,
        start: creature(658),
        actual_ender: creature(658),
        objectives: Q179,
    },
    QuestDefinition {
        map_id: 0,
        entry: 233,
        min_level: 1,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 0,
        start: creature(658),
        actual_ender: creature(714),
        objectives: Q233,
    },
    QuestDefinition {
        map_id: 0,
        entry: 363,
        min_level: 1,
        required_races: 16,
        required_classes: 0,
        prerequisite_quest: 0,
        start: creature(1568),
        actual_ender: creature(1569),
        objectives: TALK,
    },
    QuestDefinition {
        map_id: 0,
        entry: 364,
        min_level: 1,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 0,
        start: creature(1569),
        actual_ender: creature(1569),
        objectives: Q364,
    },
    QuestDefinition {
        map_id: 1,
        entry: 456,
        min_level: 1,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 0,
        start: creature(2079),
        actual_ender: creature(2079),
        objectives: Q456,
    },
    QuestDefinition {
        map_id: 1,
        entry: 457,
        min_level: 1,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 456,
        start: creature(2079),
        actual_ender: creature(2079),
        objectives: Q457,
    },
    QuestDefinition {
        map_id: 1,
        entry: 458,
        min_level: 1,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 0,
        start: creature(2077),
        actual_ender: creature(1992),
        objectives: TALK,
    },
    QuestDefinition {
        map_id: 1,
        entry: 747,
        min_level: 1,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 0,
        start: creature(2980),
        actual_ender: creature(2980),
        objectives: Q747,
    },
    QuestDefinition {
        map_id: 1,
        entry: 752,
        min_level: 1,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 0,
        start: creature(2981),
        actual_ender: creature(2991),
        objectives: TALK,
    },
    QuestDefinition {
        map_id: 1,
        entry: 788,
        min_level: 1,
        required_races: 0,
        required_classes: 0,
        prerequisite_quest: 0,
        start: creature(3143),
        actual_ender: creature(3143),
        objectives: Q788,
    },
];

fn objective_id(quest_entry: u32, objective_index: u8) -> u64 {
    (u64::from(quest_entry) << 8) | u64::from(objective_index)
}

fn destinations(
    ctx: &ReducerContext,
    entity: EntityDefinition,
    map_id: u32,
    instance_id: u64,
) -> Vec<CatalogDestination> {
    let mut found: Vec<_> = match entity.kind {
        CatalogEntityKind::Creature => {
            crate::actor::creature_spawn_evidence(ctx, entity.entry, map_id, DESTINATION_LIMIT)
                .into_iter()
                .map(|spawn| CatalogDestination {
                    kind: entity.kind,
                    entry: entity.entry,
                    guid: spawn.guid,
                    map_id: spawn.map_id,
                    instance_id,
                    x: spawn.x,
                    y: spawn.y,
                    z: spawn.z,
                })
                .collect()
        }
        CatalogEntityKind::GameObject => crate::actor::gameobject_destination_evidence(
            ctx,
            entity.entry,
            map_id,
            instance_id,
            DESTINATION_LIMIT,
        )
        .into_iter()
        .map(|spawn| CatalogDestination {
            kind: entity.kind,
            entry: entity.entry,
            guid: spawn.guid,
            map_id: spawn.map_id,
            instance_id: spawn.instance_id,
            x: spawn.x,
            y: spawn.y,
            z: spawn.z,
        })
        .collect(),
    };
    found.sort_by_key(|destination| destination.guid);
    found
}

fn source_destinations(
    ctx: &ReducerContext,
    source_kind: Option<CatalogEntityKind>,
    entries: &[u32],
    map_id: u32,
    instance_id: u64,
) -> Vec<CatalogDestination> {
    let Some(kind) = source_kind else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries {
        found.extend(destinations(
            ctx,
            EntityDefinition {
                kind,
                entry: *entry,
            },
            map_id,
            instance_id,
        ));
    }
    found.sort_by_key(|destination| destination.guid);
    found
}

fn current_catalog_destination(
    ctx: &ReducerContext,
    entity: EntityDefinition,
    catalog: &[CatalogDestination],
    map_id: u32,
    instance_id: u64,
) -> Option<CatalogDestination> {
    // Creature spawns are map-scoped. The exact catalog row supplies their instance, and the
    // Character must already occupy that same partition before it can be used here.
    if !catalog
        .iter()
        .any(|destination| (destination.map_id, destination.instance_id) == (map_id, instance_id))
    {
        return None;
    }
    destinations(ctx, entity, map_id, instance_id)
        .into_iter()
        .find(|current| catalog.contains(current))
}

fn work_area(destinations: &[CatalogDestination]) -> Option<CatalogWorkArea> {
    let first = destinations.first()?;
    let mut area = CatalogWorkArea {
        map_id: first.map_id,
        instance_id: first.instance_id,
        min_x: first.x,
        max_x: first.x,
        min_y: first.y,
        max_y: first.y,
    };
    for destination in destinations.iter().skip(1).filter(|destination| {
        (destination.map_id, destination.instance_id) == (area.map_id, area.instance_id)
    }) {
        area.min_x = area.min_x.min(destination.x);
        area.max_x = area.max_x.max(destination.x);
        area.min_y = area.min_y.min(destination.y);
        area.max_y = area.max_y.max(destination.y);
    }
    Some(area)
}

fn hash_u64(hasher: &mut blake3::Hasher, value: u64) {
    hasher.update(&value.to_le_bytes());
}

fn hash_destination(hasher: &mut blake3::Hasher, destination: &CatalogDestination) {
    hasher.update(&[destination.kind as u8]);
    hash_u64(hasher, u64::from(destination.entry));
    hash_u64(hasher, destination.guid);
    hash_u64(hasher, u64::from(destination.map_id));
    hash_u64(hasher, destination.instance_id);
    hash_u64(hasher, u64::from(destination.x.to_bits()));
    hash_u64(hasher, u64::from(destination.y.to_bits()));
    hash_u64(hasher, u64::from(destination.z.to_bits()));
}

fn observed_content_revision(ctx: &ReducerContext) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"playerbots-observed-catalog-v1");
    for definition in QUESTS.iter().copied() {
        for value in [
            definition.entry,
            definition.map_id,
            definition.min_level,
            definition.required_races,
            definition.required_classes,
            definition.prerequisite_quest,
            definition.start.entry,
            definition.actual_ender.entry,
        ] {
            hash_u64(&mut hasher, u64::from(value));
        }
        hasher.update(&[
            definition.start.kind as u8,
            definition.actual_ender.kind as u8,
        ]);
        if let Some(template) = ctx.db.game_quest_template().entry().find(definition.entry) {
            hasher.update(&[1]);
            for value in [
                template.entry,
                template.min_level,
                template.required_races,
                template.required_classes,
                template.prev_quest_id,
                template.src_item,
                template.src_item_count,
            ] {
                hash_u64(&mut hasher, u64::from(value));
            }
        } else {
            hasher.update(&[0]);
        }
        hasher.update(&[
            relation_exists(
                ctx,
                definition.start.kind,
                definition.start.entry,
                definition.entry,
                crate::actor::quest_role::START,
            ) as u8,
            relation_exists(
                ctx,
                definition.actual_ender.kind,
                definition.actual_ender.entry,
                definition.entry,
                crate::actor::quest_role::END,
            ) as u8,
        ]);
        let mut entity_destinations = destinations(ctx, definition.start, definition.map_id, 0);
        entity_destinations.extend(destinations(
            ctx,
            definition.actual_ender,
            definition.map_id,
            0,
        ));
        for destination in &entity_destinations {
            hash_destination(&mut hasher, destination);
        }
        let mut core: Vec<_> = ctx
            .db
            .game_quest_objective()
            .by_quest()
            .filter(definition.entry)
            .collect();
        core.sort_by_key(|objective| objective.obj_index);
        for objective in core {
            hasher.update(&[objective.obj_index, objective.kind]);
            hash_u64(&mut hasher, u64::from(objective.target_entry));
            hash_u64(&mut hasher, u64::from(objective.required_count));
        }
        for objective in definition.objectives.iter().copied() {
            hasher.update(&[
                objective.index,
                objective.kind as u8,
                objective.executor as u8,
                objective.source_kind.map_or(u8::MAX, |kind| kind as u8),
            ]);
            hash_u64(&mut hasher, u64::from(objective.target_entry));
            hash_u64(&mut hasher, u64::from(objective.required_count));
            if objective.kind == CatalogObjectiveKind::CollectItem {
                if let Some(item) = ctx
                    .db
                    .game_item_template()
                    .entry()
                    .find(objective.target_entry)
                {
                    hasher.update(&[1]);
                    hash_u64(&mut hasher, u64::from(item.entry));
                    hash_u64(&mut hasher, u64::from(item.max_stack));
                    hash_u64(&mut hasher, u64::from(item.max_count));
                } else {
                    hasher.update(&[0]);
                }
            }
            for entry in objective.source_entries {
                hash_u64(&mut hasher, u64::from(*entry));
                for destination in destinations(
                    ctx,
                    EntityDefinition {
                        kind: objective.source_kind.unwrap_or(CatalogEntityKind::Creature),
                        entry: *entry,
                    },
                    definition.map_id,
                    0,
                ) {
                    hash_destination(&mut hasher, &destination);
                }
                if objective.source_kind == Some(CatalogEntityKind::Creature) {
                    let mut creature_loot: Vec<_> = ctx
                        .db
                        .game_creature_loot()
                        .by_creature()
                        .filter(entry)
                        .collect();
                    creature_loot.sort_by_key(|loot| loot.id);
                    for loot in creature_loot {
                        for value in [loot.item_entry, loot.chance_bp, loot.count] {
                            hash_u64(&mut hasher, u64::from(value));
                        }
                        hasher.update(&[loot.quest_only as u8]);
                    }
                }
                if objective.source_kind == Some(CatalogEntityKind::GameObject) {
                    if let Some(template) = ctx.db.game_gameobject_template().entry().find(entry) {
                        hasher.update(&[template.type_id]);
                        for value in [template.data0, template.data1, template.lock_id] {
                            hash_u64(&mut hasher, u64::from(value));
                        }
                        let mut gameobject_loot: Vec<_> = ctx
                            .db
                            .game_gameobject_loot()
                            .by_loot()
                            .filter(template.data1)
                            .collect();
                        gameobject_loot.sort_by_key(|loot| loot.id);
                        for loot in gameobject_loot {
                            for value in [loot.item_entry, loot.chance_bp, loot.count] {
                                hash_u64(&mut hasher, u64::from(value));
                            }
                            hasher.update(&[loot.quest_only as u8]);
                        }
                    }
                }
            }
        }
        hasher.update(&[
            ctx.db
                .game_quest_event_requirement()
                .by_quest()
                .filter(definition.entry)
                .next()
                .is_some() as u8,
            ctx.db
                .game_quest_cast_objective()
                .by_quest()
                .filter(definition.entry)
                .next()
                .is_some() as u8,
        ]);
    }
    format!("observed-catalog-v1:{}", hasher.finalize().to_hex())
}

fn runtime_reference_revision(ctx: &ReducerContext) -> String {
    let mut reference = String::from("import-meta-v1");
    let mut found = false;
    for family in ["quests", "creatures", "gameobjects", "loot"] {
        reference.push(';');
        reference.push_str(family);
        reference.push('=');
        if let Some(meta) = crate::actor::import_revision(ctx, family) {
            found = true;
            if meta.source_sha.is_empty() && meta.file_hash.is_empty() {
                reference.push_str("unknown");
            } else {
                reference.push_str(if meta.source_sha.is_empty() {
                    "unknown"
                } else {
                    &meta.source_sha
                });
                reference.push('@');
                reference.push_str(if meta.file_hash.is_empty() {
                    "unknown"
                } else {
                    &meta.file_hash
                });
            }
        } else {
            reference.push_str("unknown");
        }
    }
    if found {
        reference
    } else {
        "unknown".to_string()
    }
}

pub(super) fn refresh_catalog(ctx: &ReducerContext, reference_source_revision: &str) {
    let content_revision = observed_content_revision(ctx);
    let headers = ctx.db.pkg_playerbots_quest_catalog();
    headers.revision().delete(CATALOG_REVISION);
    headers.insert(PlayerbotsQuestCatalog {
        revision: CATALOG_REVISION,
        name: CATALOG_NAME.to_string(),
        blueprint_revision: CATALOG_BLUEPRINT_REVISION.to_string(),
        reference_source_revision: reference_source_revision.to_string(),
        content_revision: content_revision.clone(),
        quest_count: QUESTS.len() as u32,
        refresh_after_micros: ctx
            .timestamp
            .to_micros_since_unix_epoch()
            .saturating_add(REFRESH_INTERVAL_MICROS),
    });
    let seeds = ctx.db.pkg_playerbots_catalog_seed();
    for (class, fixture_seed) in [(1, 783_001), (5, 783_005), (8, 783_008)] {
        seeds.class().delete(class);
        seeds.insert(PlayerbotsCatalogSeed {
            class,
            fixture_seed,
            catalog_revision: CATALOG_REVISION,
            quest_order: QUESTS.iter().map(|quest| quest.entry).collect(),
        });
    }
    let quests = ctx.db.pkg_playerbots_catalog_quest();
    let objectives = ctx.db.pkg_playerbots_catalog_objective();
    for definition in QUESTS.iter().copied() {
        let template = ctx.db.game_quest_template().entry().find(definition.entry);
        let start_destinations = destinations(ctx, definition.start, definition.map_id, 0);
        let actual_ender_destinations =
            destinations(ctx, definition.actual_ender, definition.map_id, 0);
        let eligibility = template
            .map(|template| {
                (
                    template.min_level,
                    template.required_races,
                    template.required_classes,
                    template.prev_quest_id,
                )
            })
            .unwrap_or((
                definition.min_level,
                definition.required_races,
                definition.required_classes,
                definition.prerequisite_quest,
            ));
        quests.quest_entry().delete(definition.entry);
        quests.insert(PlayerbotsCatalogQuest {
            quest_entry: definition.entry,
            catalog_revision: CATALOG_REVISION,
            catalog_order: QUESTS
                .iter()
                .position(|entry| entry.entry == definition.entry)
                .unwrap_or_default() as u16,
            min_level: eligibility.0,
            required_races: eligibility.1,
            required_classes: eligibility.2,
            prerequisite_quest: eligibility.3,
            start_kind: definition.start.kind,
            start_entry: definition.start.entry,
            start_destinations,
            actual_ender_kind: definition.actual_ender.kind,
            actual_ender_entry: definition.actual_ender.entry,
            actual_ender_destinations: actual_ender_destinations.clone(),
            content_revision: content_revision.clone(),
        });
        for row in objectives
            .by_quest()
            .filter(definition.entry)
            .collect::<Vec<_>>()
        {
            objectives.id().delete(row.id);
        }
        for objective in definition.objectives.iter().copied() {
            let mut evidence = source_destinations(
                ctx,
                objective.source_kind,
                objective.source_entries,
                definition.map_id,
                0,
            );
            if objective.kind == CatalogObjectiveKind::TalkOnly
                || objective.executor == ObjectiveExecutor::ProvidedItem
            {
                evidence = actual_ender_destinations.clone();
            }
            let id = objective_id(definition.entry, objective.index);
            objectives.insert(PlayerbotsCatalogObjective {
                id,
                quest_entry: definition.entry,
                objective_index: objective.index,
                kind: objective.kind,
                target_entry: objective.target_entry,
                required_count: objective.required_count,
                executor: objective.executor,
                source_kind: objective.source_kind,
                source_entries: objective.source_entries.to_vec(),
                work_area: work_area(&evidence),
                source_destinations: evidence,
                destination_evidence_revision: content_revision.clone(),
                catalog_revision: CATALOG_REVISION,
            });
        }
    }
}

#[cfg(feature = "debug_reducers")]
fn same_catalog_header(left: &PlayerbotsQuestCatalog, right: &PlayerbotsQuestCatalog) -> bool {
    // A refresh writes the next refresh time, so it is scheduling metadata rather than cache
    // identity. Every identity and content field must still match.
    left.revision == right.revision
        && left.name == right.name
        && left.blueprint_revision == right.blueprint_revision
        && left.reference_source_revision == right.reference_source_revision
        && left.content_revision == right.content_revision
        && left.quest_count == right.quest_count
}

#[cfg(feature = "debug_reducers")]
fn same_catalog_seed(left: &PlayerbotsCatalogSeed, right: &PlayerbotsCatalogSeed) -> bool {
    left.class == right.class
        && left.fixture_seed == right.fixture_seed
        && left.catalog_revision == right.catalog_revision
        && left.quest_order == right.quest_order
}

#[cfg(feature = "debug_reducers")]
fn same_catalog_quest(left: &PlayerbotsCatalogQuest, right: &PlayerbotsCatalogQuest) -> bool {
    left.quest_entry == right.quest_entry
        && left.catalog_revision == right.catalog_revision
        && left.catalog_order == right.catalog_order
        && left.min_level == right.min_level
        && left.required_races == right.required_races
        && left.required_classes == right.required_classes
        && left.prerequisite_quest == right.prerequisite_quest
        && left.start_kind == right.start_kind
        && left.start_entry == right.start_entry
        && left.start_destinations == right.start_destinations
        && left.actual_ender_kind == right.actual_ender_kind
        && left.actual_ender_entry == right.actual_ender_entry
        && left.actual_ender_destinations == right.actual_ender_destinations
        && left.content_revision == right.content_revision
}

#[cfg(feature = "debug_reducers")]
fn same_catalog_objective(
    left: &PlayerbotsCatalogObjective,
    right: &PlayerbotsCatalogObjective,
) -> bool {
    left.id == right.id
        && left.quest_entry == right.quest_entry
        && left.objective_index == right.objective_index
        && left.kind == right.kind
        && left.target_entry == right.target_entry
        && left.required_count == right.required_count
        && left.executor == right.executor
        && left.source_kind == right.source_kind
        && left.source_entries == right.source_entries
        && left.source_destinations == right.source_destinations
        && left.work_area == right.work_area
        && left.destination_evidence_revision == right.destination_evidence_revision
        && left.catalog_revision == right.catalog_revision
}

/// Remove only the exact generated cache which `playerbots_spawn` creates on a fresh private
/// fixture database. Returning an error rolls the reducer transaction back to the original rows.
#[cfg(feature = "debug_reducers")]
pub(super) fn clear_private_fixture_catalog(ctx: &ReducerContext) -> Result<(), String> {
    let expected_quests = QUESTS.len();
    let expected_objectives: usize = QUESTS.iter().map(|quest| quest.objectives.len()).sum();
    let headers: Vec<_> = ctx
        .db
        .pkg_playerbots_quest_catalog()
        .iter()
        .take(2)
        .collect();
    let mut seeds: Vec<_> = ctx
        .db
        .pkg_playerbots_catalog_seed()
        .iter()
        .take(4)
        .collect();
    let mut quests: Vec<_> = ctx
        .db
        .pkg_playerbots_catalog_quest()
        .iter()
        .take(expected_quests + 1)
        .collect();
    let mut objectives: Vec<_> = ctx
        .db
        .pkg_playerbots_catalog_objective()
        .iter()
        .take(expected_objectives + 1)
        .collect();
    let cache_is_in_use = ctx
        .db
        .pkg_playerbots_quest_objective()
        .iter()
        .next()
        .is_some()
        || ctx
            .db
            .pkg_playerbots_quest_admission()
            .iter()
            .next()
            .is_some();
    if headers.is_empty() {
        if seeds.is_empty() && quests.is_empty() && objectives.is_empty() && !cache_is_in_use {
            return Ok(());
        }
        return Err("destination catalogue fixture state is occupied".to_string());
    }
    let header = headers
        .first()
        .filter(|_| headers.len() == 1)
        .ok_or("destination catalogue fixture state is occupied")?;
    if header.revision != CATALOG_REVISION
        || header.name != CATALOG_NAME
        || header.blueprint_revision != CATALOG_BLUEPRINT_REVISION
        || header.reference_source_revision != "unknown"
        || header.content_revision != observed_content_revision(ctx)
        || usize::try_from(header.quest_count).ok() != Some(expected_quests)
        || seeds.len() != 3
        || quests.len() != expected_quests
        || objectives.len() != expected_objectives
        || cache_is_in_use
    {
        return Err("destination catalogue fixture state is occupied".to_string());
    }
    seeds.sort_by_key(|row| row.class);
    quests.sort_by_key(|row| row.quest_entry);
    objectives.sort_by_key(|row| row.id);
    let expected_seed_classes = [1u8, 5, 8];
    let mut expected_quest_entries: Vec<_> = QUESTS.iter().map(|quest| quest.entry).collect();
    let mut expected_objective_tuples: Vec<_> = QUESTS
        .iter()
        .flat_map(|quest| {
            quest.objectives.iter().map(|objective| {
                (
                    objective_id(quest.entry, objective.index),
                    quest.entry,
                    objective.index,
                )
            })
        })
        .collect();
    expected_quest_entries.sort_unstable();
    expected_objective_tuples.sort_unstable();
    if seeds.iter().map(|row| row.class).collect::<Vec<_>>() != expected_seed_classes
        || quests.iter().map(|row| row.quest_entry).collect::<Vec<_>>() != expected_quest_entries
        || objectives
            .iter()
            .map(|row| (row.id, row.quest_entry, row.objective_index))
            .collect::<Vec<_>>()
            != expected_objective_tuples
    {
        return Err("destination catalogue fixture state is occupied".to_string());
    }

    refresh_catalog(ctx, "unknown");
    let canonical_header = ctx
        .db
        .pkg_playerbots_quest_catalog()
        .revision()
        .find(CATALOG_REVISION)
        .expect("catalog refresh inserts its header");
    let mut canonical_seeds: Vec<_> = ctx
        .db
        .pkg_playerbots_catalog_seed()
        .iter()
        .take(4)
        .collect();
    let mut canonical_quests: Vec<_> = ctx
        .db
        .pkg_playerbots_catalog_quest()
        .iter()
        .take(expected_quests + 1)
        .collect();
    let mut canonical_objectives: Vec<_> = ctx
        .db
        .pkg_playerbots_catalog_objective()
        .iter()
        .take(expected_objectives + 1)
        .collect();
    canonical_seeds.sort_by_key(|row| row.class);
    canonical_quests.sort_by_key(|row| row.quest_entry);
    canonical_objectives.sort_by_key(|row| row.id);
    if canonical_seeds.len() != seeds.len()
        || canonical_quests.len() != quests.len()
        || canonical_objectives.len() != objectives.len()
        || !same_catalog_header(header, &canonical_header)
        || !seeds
            .iter()
            .zip(&canonical_seeds)
            .all(|(left, right)| same_catalog_seed(left, right))
        || !quests
            .iter()
            .zip(&canonical_quests)
            .all(|(left, right)| same_catalog_quest(left, right))
        || !objectives
            .iter()
            .zip(&canonical_objectives)
            .all(|(left, right)| same_catalog_objective(left, right))
    {
        return Err("destination catalogue fixture state is occupied".to_string());
    }
    ctx.db
        .pkg_playerbots_quest_catalog()
        .revision()
        .delete(CATALOG_REVISION);
    for row in canonical_seeds {
        ctx.db
            .pkg_playerbots_catalog_seed()
            .class()
            .delete(row.class);
    }
    for row in canonical_quests {
        ctx.db
            .pkg_playerbots_catalog_quest()
            .quest_entry()
            .delete(row.quest_entry);
    }
    for row in canonical_objectives {
        ctx.db
            .pkg_playerbots_catalog_objective()
            .id()
            .delete(row.id);
    }
    Ok(())
}

/// Recheck observed catalog inputs at most once per interval for the whole Shard.
pub(super) fn ensure_catalog(ctx: &ReducerContext) {
    let now = ctx.timestamp.to_micros_since_unix_epoch();
    if ctx
        .db
        .pkg_playerbots_quest_catalog()
        .revision()
        .find(CATALOG_REVISION)
        .is_some_and(|header| header.refresh_after_micros > now)
    {
        return;
    }
    let observed_revision = observed_content_revision(ctx);
    let reference_revision = runtime_reference_revision(ctx);
    let current = ctx
        .db
        .pkg_playerbots_quest_catalog()
        .revision()
        .find(CATALOG_REVISION);
    match current {
        Some(mut header)
            if header.content_revision == observed_revision
                && header.reference_source_revision == reference_revision =>
        {
            header.refresh_after_micros = now.saturating_add(REFRESH_INTERVAL_MICROS);
            ctx.db
                .pkg_playerbots_quest_catalog()
                .revision()
                .update(header);
        }
        _ => refresh_catalog(ctx, &reference_revision),
    }
}

fn relation_exists(
    ctx: &ReducerContext,
    kind: CatalogEntityKind,
    entry: u32,
    quest_entry: u32,
    role: u8,
) -> bool {
    match kind {
        CatalogEntityKind::Creature => ctx
            .db
            .game_creature_quest()
            .by_creature()
            .filter(entry)
            .any(|row| row.quest_entry == quest_entry && row.role == role),
        CatalogEntityKind::GameObject => ctx
            .db
            .game_gameobject_quest()
            .by_gameobject()
            .filter(entry)
            .any(|row| row.quest_entry == quest_entry && row.role == role),
    }
}

fn missing(kind: MissingCapability, detail: impl Into<String>) -> AdmissionRefusal {
    AdmissionRefusal::Unsupported {
        capability: kind,
        detail: detail.into(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum AdmissionRefusal {
    Ineligible(String),
    Unsupported {
        capability: MissingCapability,
        detail: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct QuestAdmission {
    pub quest_entry: u32,
    pub start: Option<CatalogDestination>,
    pub target: RetainedQuestTarget,
    pub actual_ender: CatalogDestination,
    pub destination: CatalogDestination,
    pub destination_evidence_revision: String,
    pub content_revision: String,
    pub work_area: Option<CatalogWorkArea>,
}

pub(super) enum ReconcileResult {
    Found(QuestAdmission),
    Missing,
    ReadLimit,
}

fn objective_rows(ctx: &ReducerContext, quest_entry: u32) -> Vec<PlayerbotsCatalogObjective> {
    let mut rows: Vec<_> = ctx
        .db
        .pkg_playerbots_catalog_objective()
        .by_quest()
        .filter(quest_entry)
        .collect();
    rows.sort_by_key(|row| row.objective_index);
    rows
}

fn source_gate(
    ctx: &ReducerContext,
    catalog: &PlayerbotsCatalogObjective,
    require_current_destination: bool,
    character: &crate::tables::WorldEntity,
) -> Result<Option<CatalogDestination>, AdmissionRefusal> {
    let mut entries = Vec::new();
    match catalog.executor {
        ObjectiveExecutor::Talk | ObjectiveExecutor::ProvidedItem => return Ok(None),
        ObjectiveExecutor::Attack => entries.extend(catalog.source_entries.iter().copied()),
        ObjectiveExecutor::CreatureLoot => {
            entries.extend(catalog.source_entries.iter().copied().filter(|entry| {
                ctx.db
                    .game_creature_loot()
                    .by_creature()
                    .filter(entry)
                    .any(|loot| {
                        loot.item_entry == catalog.target_entry
                            && loot.chance_bp > 0
                            && loot.count > 0
                    })
            }));
            if entries.is_empty() {
                return Err(missing(
                    MissingCapability::MissingLootSource,
                    "no catalog creature drops the required item",
                ));
            }
        }
        ObjectiveExecutor::GameObjectLoot => {
            let mut has_template = false;
            let mut has_simple_chest = false;
            for entry in catalog.source_entries.iter().copied() {
                let Some(template) = ctx.db.game_gameobject_template().entry().find(entry) else {
                    continue;
                };
                has_template = true;
                let simple =
                    template.type_id == crate::actor::go_type::CHEST && template.lock_id == 0;
                has_simple_chest |= simple;
                if simple
                    && ctx
                        .db
                        .game_gameobject_loot()
                        .by_loot()
                        .filter(template.data1)
                        .any(|loot| {
                            loot.item_entry == catalog.target_entry
                                && loot.chance_bp > 0
                                && loot.count > 0
                        })
                {
                    entries.push(entry);
                }
            }
            if entries.is_empty() {
                return Err(if has_template && !has_simple_chest {
                    missing(
                        MissingCapability::ComplexGameObject,
                        "GameObject loot source requires unsupported behavior",
                    )
                } else {
                    missing(
                        MissingCapability::MissingLootSource,
                        "no simple chest source drops the required item",
                    )
                });
            }
        }
        ObjectiveExecutor::SimpleGameObject => {
            entries.extend(catalog.source_entries.iter().copied().filter(|entry| {
                ctx.db
                    .game_gameobject_template()
                    .entry()
                    .find(entry)
                    .is_some_and(|template| {
                        template.type_id == crate::actor::go_type::GOOBER && template.lock_id == 0
                    })
            }));
            if entries.is_empty() {
                return Err(missing(
                    MissingCapability::ComplexGameObject,
                    "GameObject requires unsupported behavior",
                ));
            }
        }
    }
    match source_destinations(
        ctx,
        catalog.source_kind,
        &entries,
        character.map_id,
        character.instance_id,
    )
    .into_iter()
    .find(|current| catalog.source_destinations.contains(current))
    {
        Some(destination) => Ok(Some(destination)),
        None if !require_current_destination => Ok(None),
        None => Err({
            missing(
                MissingCapability::MissingSourceDestination,
                match catalog.executor {
                    ObjectiveExecutor::Attack => "kill target has no stored destination",
                    ObjectiveExecutor::CreatureLoot => {
                        "creature drop source has no stored destination"
                    }
                    ObjectiveExecutor::GameObjectLoot => {
                        "GameObject drop source has no imported spawn"
                    }
                    ObjectiveExecutor::SimpleGameObject => {
                        "GameObject objective has no imported spawn"
                    }
                    ObjectiveExecutor::Talk | ObjectiveExecutor::ProvidedItem => unreachable!(),
                },
            )
        }),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AdmissionKind {
    Available,
    Held,
}

fn executor_gate(
    ctx: &ReducerContext,
    character: &crate::tables::WorldEntity,
    admission_kind: AdmissionKind,
    quest: &PlayerbotsCatalogQuest,
    catalog: &PlayerbotsCatalogObjective,
    core: Option<&crate::tables::QuestObjective>,
) -> Result<Option<CatalogDestination>, AdmissionRefusal> {
    match catalog.kind {
        CatalogObjectiveKind::ExploreAreaTrigger => {
            return Err(missing(
                MissingCapability::Exploration,
                "area-trigger exploration has no sessionless executor",
            ));
        }
        CatalogObjectiveKind::Escort => {
            return Err(missing(
                MissingCapability::Escort,
                "escort state has no quest executor",
            ));
        }
        CatalogObjectiveKind::ScriptedEvent => {
            return Err(missing(
                MissingCapability::ScriptedEvent,
                "scripted event credit has no quest executor",
            ));
        }
        CatalogObjectiveKind::Transport => {
            return Err(missing(
                MissingCapability::Transport,
                "transport steps have no quest executor",
            ));
        }
        CatalogObjectiveKind::ComplexGameObject => {
            return Err(missing(
                MissingCapability::ComplexGameObject,
                "complex GameObject behavior is outside the supported executor",
            ));
        }
        CatalogObjectiveKind::TalkOnly => {
            if core.is_some() {
                return Err(missing(
                    MissingCapability::ObjectiveMismatch,
                    "talk-only catalog entry has a core objective",
                ));
            }
            if catalog.executor != ObjectiveExecutor::Talk {
                return Err(missing(
                    MissingCapability::ObjectiveMismatch,
                    "talk-only entry does not name the talk executor",
                ));
            }
            Ok(None)
        }
        CatalogObjectiveKind::KillCreature => {
            let Some(core) = core else {
                return Err(missing(
                    MissingCapability::ObjectiveMismatch,
                    "kill objective is absent from core content",
                ));
            };
            if core.kind != crate::actor::objective_kind::KILL_CREATURE
                || core.target_entry != catalog.target_entry
                || core.required_count != catalog.required_count
                || catalog.executor != ObjectiveExecutor::Attack
            {
                return Err(missing(
                    MissingCapability::ObjectiveMismatch,
                    "kill objective differs from the catalog",
                ));
            }
            source_gate(
                ctx,
                catalog,
                admission_kind == AdmissionKind::Available,
                character,
            )
        }
        CatalogObjectiveKind::CollectItem => {
            let Some(core) = core else {
                return Err(missing(
                    MissingCapability::ObjectiveMismatch,
                    "collect objective is absent from core content",
                ));
            };
            if core.kind != crate::actor::objective_kind::COLLECT_ITEM
                || core.target_entry != catalog.target_entry
                || core.required_count != catalog.required_count
            {
                return Err(missing(
                    MissingCapability::ObjectiveMismatch,
                    "collect objective differs from the catalog",
                ));
            }
            if ctx
                .db
                .game_item_template()
                .entry()
                .find(catalog.target_entry)
                .is_none()
            {
                return Err(missing(
                    MissingCapability::MissingItemTemplate,
                    "collect objective item is absent",
                ));
            }
            match catalog.executor {
                ObjectiveExecutor::ProvidedItem => {
                    let template = ctx
                        .db
                        .game_quest_template()
                        .entry()
                        .find(quest.quest_entry)
                        .ok_or_else(|| {
                            missing(
                                MissingCapability::MissingQuestTemplate,
                                "quest template disappeared",
                            )
                        })?;
                    if template.src_item != catalog.target_entry
                        || template.src_item_count.max(1) < catalog.required_count
                    {
                        return Err(missing(
                            MissingCapability::MissingLootSource,
                            "acceptance no longer supplies the required item",
                        ));
                    }
                    if admission_kind == AdmissionKind::Held
                        && crate::actor::item_count(ctx, character.guid, catalog.target_entry)
                            < catalog.required_count
                    {
                        return Err(missing(
                            MissingCapability::MissingProvidedItem,
                            "provided delivery item is no longer carried",
                        ));
                    }
                    Ok(None)
                }
                ObjectiveExecutor::CreatureLoot | ObjectiveExecutor::GameObjectLoot => source_gate(
                    ctx,
                    catalog,
                    admission_kind == AdmissionKind::Available,
                    character,
                ),
                _ => {
                    return Err(missing(
                        MissingCapability::ObjectiveMismatch,
                        "collect objective names the wrong executor",
                    ));
                }
            }
        }
        CatalogObjectiveKind::UseGameObject => {
            let Some(core) = core else {
                return Err(missing(
                    MissingCapability::ObjectiveMismatch,
                    "GameObject objective is absent from core content",
                ));
            };
            if core.kind != crate::actor::objective_kind::USE_GAMEOBJECT
                || core.target_entry != catalog.target_entry
                || core.required_count != catalog.required_count
                || catalog.executor != ObjectiveExecutor::SimpleGameObject
            {
                return Err(missing(
                    MissingCapability::ObjectiveMismatch,
                    "GameObject objective differs from the catalog",
                ));
            }
            source_gate(
                ctx,
                catalog,
                admission_kind == AdmissionKind::Available,
                character,
            )
        }
    }
}

// The runner refreshes the catalog before the batch. Only definition rows are shared.
#[derive(Default)]
pub(super) struct Catalog {
    reference_revision: OnceCell<String>,
    quests: BTreeMap<u32, Option<CatalogEntry>>,
    order: Option<Vec<u32>>,
}

struct CatalogEntry {
    quest: PlayerbotsCatalogQuest,
    template: OnceCell<Option<crate::tables::QuestTemplate>>,
    objectives: OnceCell<Result<QuestObjectives, AdmissionRefusal>>,
}

impl CatalogEntry {
    fn new(quest: PlayerbotsCatalogQuest) -> Self {
        Self {
            quest,
            template: OnceCell::new(),
            objectives: OnceCell::new(),
        }
    }
}

impl Catalog {
    fn reference_revision(&self, ctx: &ReducerContext) -> &str {
        self.reference_revision.get_or_init(|| {
            ctx.db
                .pkg_playerbots_quest_catalog()
                .revision()
                .find(CATALOG_REVISION)
                .map_or_else(
                    || "unknown".to_string(),
                    |header| header.reference_source_revision,
                )
        })
    }

    fn entry(&mut self, ctx: &ReducerContext, entry: u32) -> Option<&CatalogEntry> {
        self.quests
            .entry(entry)
            .or_insert_with(|| {
                ctx.db
                    .pkg_playerbots_catalog_quest()
                    .quest_entry()
                    .find(entry)
                    .map(CatalogEntry::new)
            })
            .as_ref()
    }

    fn ordered(&mut self, ctx: &ReducerContext) -> Vec<u32> {
        self.order
            .get_or_insert_with(|| {
                let quests = ctx
                    .db
                    .pkg_playerbots_catalog_quest()
                    .by_order()
                    .filter((CATALOG_REVISION, 0u16..=u16::MAX));
                super::ordered::first(quests, CATALOG_WALK_LIMIT, |quest| quest.catalog_order)
                    .into_iter()
                    .map(|quest| {
                        let entry = quest.quest_entry;
                        self.quests
                            .entry(entry)
                            .or_insert_with(|| Some(CatalogEntry::new(quest)));
                        entry
                    })
                    .collect()
            })
            .clone()
    }
}

struct QuestObjectives {
    core: Vec<crate::tables::QuestObjective>,
    catalog: Vec<PlayerbotsCatalogObjective>,
}

fn read_objectives(
    ctx: &ReducerContext,
    quest: &PlayerbotsCatalogQuest,
) -> Result<QuestObjectives, AdmissionRefusal> {
    let quest_entry = quest.quest_entry;
    if !relation_exists(
        ctx,
        quest.start_kind,
        quest.start_entry,
        quest_entry,
        crate::actor::quest_role::START,
    ) {
        return Err(missing(
            MissingCapability::MissingStartRelation,
            "catalog start giver does not offer the quest",
        ));
    }
    if !relation_exists(
        ctx,
        quest.actual_ender_kind,
        quest.actual_ender_entry,
        quest_entry,
        crate::actor::quest_role::END,
    ) {
        return Err(missing(
            MissingCapability::MissingActualEndRelation,
            "catalog actual ender does not end the quest",
        ));
    }
    if ctx
        .db
        .game_quest_event_requirement()
        .by_quest()
        .filter(quest_entry)
        .next()
        .is_some()
    {
        return Err(missing(
            MissingCapability::ScriptedEvent,
            "quest requires scripted event credit",
        ));
    }
    if ctx
        .db
        .game_quest_cast_objective()
        .by_quest()
        .filter(quest_entry)
        .next()
        .is_some()
    {
        return Err(missing(
            MissingCapability::CastObjective,
            "quest requires a cast objective",
        ));
    }
    let mut core: Vec<_> = ctx
        .db
        .game_quest_objective()
        .by_quest()
        .filter(quest_entry)
        .collect();
    core.sort_by_key(|objective| objective.obj_index);
    let catalog = objective_rows(ctx, quest_entry);
    let talk_only = catalog.len() == 1 && catalog[0].kind == CatalogObjectiveKind::TalkOnly;
    if (!talk_only && catalog.len() != core.len()) || (talk_only && !core.is_empty()) {
        return Err(missing(
            MissingCapability::ObjectiveMismatch,
            "core objective count differs from the catalog",
        ));
    }
    Ok(QuestObjectives { core, catalog })
}

fn inspect(
    ctx: &ReducerContext,
    catalog: &mut Catalog,
    character_guid: u64,
    quest_entry: u32,
    admission_kind: AdmissionKind,
) -> Result<QuestAdmission, AdmissionRefusal> {
    let active = if admission_kind == AdmissionKind::Held {
        Some(
            crate::actor::character_quest(ctx, character_guid, quest_entry)
                .filter(|row| !row.rewarded && !row.failed)
                .ok_or_else(|| AdmissionRefusal::Ineligible("quest is not active".to_string()))?,
        )
    } else {
        None
    };
    let row = catalog.entry(ctx, quest_entry).ok_or_else(|| {
        missing(
            MissingCapability::MissingCatalog,
            "quest is not in the supported catalog",
        )
    })?;
    let quest = &row.quest;
    let template = row
        .template
        .get_or_init(|| ctx.db.game_quest_template().entry().find(quest_entry))
        .as_ref()
        .ok_or_else(|| {
            missing(
                MissingCapability::MissingQuestTemplate,
                "quest template is absent",
            )
        })?;
    if (
        template.min_level,
        template.required_races,
        template.required_classes,
        template.prev_quest_id,
    ) != (
        quest.min_level,
        quest.required_races,
        quest.required_classes,
        quest.prerequisite_quest,
    ) {
        return Err(missing(
            MissingCapability::ChangedEligibility,
            "live quest eligibility differs from the catalog",
        ));
    }
    let character = crate::actor::live_entity(ctx, character_guid)
        .map_err(|_| AdmissionRefusal::Ineligible("Character is not in the world".to_string()))?;
    let held = if admission_kind == AdmissionKind::Available {
        let held = crate::actor::quest_acceptance(ctx, &character, template)
            .map_err(AdmissionRefusal::Ineligible)?;
        let at = crate::actor::position(ctx, &character);
        if !quest.start_destinations.is_empty()
            && !quest.start_destinations.iter().any(|destination| {
                (destination.map_id, destination.instance_id)
                    == (character.map_id, character.instance_id)
                    && (destination.x - at.x).hypot(destination.y - at.y)
                        <= AVAILABLE_QUEST_RADIUS_YD
            })
        {
            return Err(AdmissionRefusal::Ineligible(
                "quest giver is outside the local search area".to_string(),
            ));
        }
        held
    } else {
        active
    };
    let objectives = row
        .objectives
        .get_or_init(|| read_objectives(ctx, quest))
        .as_ref()
        .map_err(Clone::clone)?;
    let QuestObjectives { core, catalog } = objectives;
    let talk_only = catalog.len() == 1 && catalog[0].kind == CatalogObjectiveKind::TalkOnly;
    let mut gated = Vec::with_capacity(catalog.len());
    for catalog_objective in catalog {
        let core_objective = core
            .iter()
            .find(|objective| objective.obj_index == catalog_objective.objective_index);
        let source = executor_gate(
            ctx,
            &character,
            admission_kind,
            quest,
            catalog_objective,
            core_objective,
        )?;
        gated.push((catalog_objective, source));
    }
    let (selected, source) = gated
        .iter()
        .find(|(objective, _)| {
            core.iter()
                .find(|core| core.obj_index == objective.objective_index)
                .is_none_or(|core| {
                    let count = if core.kind == crate::actor::objective_kind::COLLECT_ITEM {
                        crate::actor::item_count(ctx, character_guid, core.target_entry)
                    } else {
                        held.as_ref()
                            .and_then(|row| row.counts.get(core.obj_index as usize).copied())
                            .unwrap_or(0)
                    };
                    count < core.required_count
                })
        })
        .or_else(|| gated.first())
        .ok_or_else(|| {
            missing(
                MissingCapability::ObjectiveMismatch,
                "catalog has no objective classification",
            )
        })?;
    let retained = (admission_kind == AdmissionKind::Held)
        .then(|| {
            ctx.db
                .pkg_playerbots_quest_objective()
                .character_guid()
                .find(character_guid)
        })
        .flatten()
        .filter(|retained| {
            let reference_source_revision = ctx
                .db
                .pkg_playerbots_quest_catalog()
                .revision()
                .find(CATALOG_REVISION)
                .map_or_else(
                    || "unknown".to_string(),
                    |header| header.reference_source_revision,
                );
            retained.quest_entry == quest_entry
                && retained.catalog_revision == CATALOG_REVISION
                && retained.reference_source_revision == reference_source_revision
                && retained.content_revision == quest.content_revision
                && retained.destination_evidence_revision == selected.destination_evidence_revision
                && retained.actual_ender_kind == quest.actual_ender_kind
                && retained.actual_ender_entry == quest.actual_ender_entry
                && retained.target.objective_index == selected.objective_index
                && retained.target.kind == selected.kind
                && retained.target.target_entry == selected.target_entry
                && retained.target.required_count == selected.required_count
                && retained.target.executor == selected.executor
                && retained.work_area == selected.work_area
        });
    let start = (admission_kind == AdmissionKind::Available)
        .then(|| {
            current_catalog_destination(
                ctx,
                EntityDefinition {
                    kind: quest.start_kind,
                    entry: quest.start_entry,
                },
                &quest.start_destinations,
                character.map_id,
                character.instance_id,
            )
        })
        .flatten();
    if admission_kind == AdmissionKind::Available && start.is_none() {
        return Err(missing(
            MissingCapability::MissingStartDestination,
            "start giver has no stored destination",
        ));
    }
    let actual_ender = if admission_kind == AdmissionKind::Available
        && quest.start_kind == quest.actual_ender_kind
        && quest.start_entry == quest.actual_ender_entry
        && quest.start_destinations == quest.actual_ender_destinations
    {
        start.clone()
    } else {
        current_catalog_destination(
            ctx,
            EntityDefinition {
                kind: quest.actual_ender_kind,
                entry: quest.actual_ender_entry,
            },
            &quest.actual_ender_destinations,
            character.map_id,
            character.instance_id,
        )
    }
    .or_else(|| {
        retained
            .as_ref()
            .map(|retained| retained.actual_ender.clone())
            .filter(|destination| {
                (destination.map_id, destination.instance_id)
                    == (character.map_id, character.instance_id)
            })
    })
    .ok_or_else(|| {
        missing(
            MissingCapability::MissingActualEndDestination,
            "actual ender has no stored destination",
        )
    })?;
    let source = source.clone().or_else(|| {
        retained
            .as_ref()
            .and_then(|retained| retained.target.source.clone())
            .filter(|destination| {
                (destination.map_id, destination.instance_id)
                    == (character.map_id, character.instance_id)
            })
    });
    let complete = held
        .as_ref()
        .is_some_and(|row| crate::actor::quest_complete(ctx, row));
    let destination = if admission_kind == AdmissionKind::Available {
        start
            .clone()
            .expect("available admission checked its current start destination")
    } else if complete || talk_only || selected.executor == ObjectiveExecutor::ProvidedItem {
        actual_ender.clone()
    } else {
        source.clone().ok_or_else(|| {
            missing(
                MissingCapability::MissingSourceDestination,
                "selected objective has no destination",
            )
        })?
    };
    Ok(QuestAdmission {
        quest_entry,
        start,
        target: RetainedQuestTarget {
            objective_index: selected.objective_index,
            kind: selected.kind,
            target_entry: selected.target_entry,
            required_count: selected.required_count,
            executor: selected.executor,
            source: source.clone(),
        },
        actual_ender,
        destination,
        destination_evidence_revision: selected.destination_evidence_revision.clone(),
        content_revision: quest.content_revision.clone(),
        work_area: selected.work_area.clone(),
    })
}

#[cfg(feature = "debug_reducers")]
pub(super) fn admit_available(
    ctx: &ReducerContext,
    character_guid: u64,
    quest_entry: u32,
) -> Result<QuestAdmission, AdmissionRefusal> {
    ensure_catalog(ctx);
    inspect(
        ctx,
        &mut Catalog::default(),
        character_guid,
        quest_entry,
        AdmissionKind::Available,
    )
}

#[cfg(feature = "debug_reducers")]
pub(super) fn admit_held(
    ctx: &ReducerContext,
    character_guid: u64,
    quest_entry: u32,
) -> Result<QuestAdmission, AdmissionRefusal> {
    ensure_catalog(ctx);
    inspect(
        ctx,
        &mut Catalog::default(),
        character_guid,
        quest_entry,
        AdmissionKind::Held,
    )
}

fn deferred_admission(
    admission: &QuestAdmission,
    deferred: &[super::runner::DeferredDestination],
) -> bool {
    deferred.iter().any(|blocked| {
        let destination = &blocked.destination;
        destination.map_id == admission.destination.map_id
            && destination.instance_id == admission.destination.instance_id
            && destination.x == admission.destination.x
            && destination.y == admission.destination.y
            && destination.z == admission.destination.z
    })
}

pub(super) fn reconcile_active(
    ctx: &ReducerContext,
    catalog: &mut Catalog,
    character_guid: u64,
    deferred: &[super::runner::DeferredDestination],
) -> ReconcileResult {
    let previous = ctx
        .db
        .pkg_playerbots_quest_admission()
        .character_guid()
        .find(character_guid);
    let replacing = previous.is_some();
    let record = |considered, selected, refusal: Option<&AdmissionRefusal>| {
        write_admission(
            ctx,
            character_guid,
            replacing,
            considered,
            selected,
            refusal,
        )
    };
    let reconsider = previous
        .filter(|row| row.missing_capability.is_some())
        .map(|row| row.considered_quest);
    let retained = ctx
        .db
        .pkg_playerbots_quest_objective()
        .character_guid()
        .find(character_guid)
        .map(|row| row.quest_entry);
    let active: Vec<_> = ctx
        .db
        .game_character_quest()
        .by_character_active()
        .filter((character_guid, false, false))
        .take(crate::actor::MAX_QUEST_LOG_SIZE + 1)
        .collect();
    if active.len() > crate::actor::MAX_QUEST_LOG_SIZE {
        return ReconcileResult::ReadLimit;
    }
    let mut retained_available = retained
        .filter(|entry| !active.iter().any(|quest| quest.quest_entry == *entry))
        .filter(|entry| {
            catalog
                .entry(ctx, *entry)
                .is_some_and(|row| row.quest.catalog_revision == CATALOG_REVISION)
        })
        .and_then(|entry| {
            inspect(
                ctx,
                catalog,
                character_guid,
                entry,
                AdmissionKind::Available,
            )
            .ok()
        })
        .filter(|admission| !deferred_admission(admission, deferred));
    let mut held: Vec<_> = active
        .into_iter()
        .filter_map(|row| {
            let quest = &catalog.entry(ctx, row.quest_entry)?.quest;
            (quest.catalog_revision == CATALOG_REVISION)
                .then_some((quest.quest_entry, quest.catalog_order))
        })
        .collect();
    held.sort_by_key(|(entry, order)| {
        (
            u8::from(Some(*entry) != reconsider),
            u8::from(Some(*entry) != retained),
            *order,
            *entry,
        )
    });
    let mut first_refusal = None;
    for (entry, _) in held {
        match inspect(ctx, catalog, character_guid, entry, AdmissionKind::Held) {
            Ok(admission) if deferred_admission(&admission, deferred) => {}
            Ok(admission) => {
                // An expired retry must not replace the retained Bot Objective for another quest giver.
                let admission = retained_available.take().unwrap_or(admission);
                if let Some((considered, refusal)) = first_refusal.as_ref() {
                    record(*considered, Some(admission.quest_entry), Some(refusal));
                } else {
                    record(admission.quest_entry, Some(admission.quest_entry), None);
                }
                return ReconcileResult::Found(admission);
            }
            Err(refusal @ AdmissionRefusal::Unsupported { .. }) => {
                first_refusal.get_or_insert((entry, refusal));
            }
            Err(AdmissionRefusal::Ineligible(_)) => {}
        }
    }
    if let Some((entry, refusal)) = first_refusal.as_ref() {
        record(*entry, None, Some(refusal));
        return ReconcileResult::Missing;
    }
    let mut entries = catalog.ordered(ctx);
    if let Some(admission) = &retained_available {
        if !entries.contains(&admission.quest_entry) {
            entries.push(admission.quest_entry);
        }
    }
    let mut available_refusal = None;
    for entry in entries {
        let admission =
            if let Some(quest) = retained_available.take_if(|quest| quest.quest_entry == entry) {
                Ok(quest)
            } else {
                inspect(
                    ctx,
                    catalog,
                    character_guid,
                    entry,
                    AdmissionKind::Available,
                )
            };
        match admission {
            Ok(admission) if deferred_admission(&admission, deferred) => {}
            Ok(admission) => {
                let admission = retained_available.take().unwrap_or(admission);
                let entry = admission.quest_entry;
                if let Some((considered, refusal)) = available_refusal.as_ref() {
                    record(*considered, Some(entry), Some(refusal));
                } else {
                    record(entry, Some(entry), None);
                }
                return ReconcileResult::Found(admission);
            }
            Err(AdmissionRefusal::Ineligible(_)) => {}
            Err(refusal @ AdmissionRefusal::Unsupported { .. }) => {
                available_refusal.get_or_insert((entry, refusal));
            }
        }
    }
    if let Some((entry, refusal)) = available_refusal.as_ref() {
        record(*entry, None, Some(refusal));
    }
    ReconcileResult::Missing
}

pub(super) fn retain(
    ctx: &ReducerContext,
    catalog: &Catalog,
    character_guid: u64,
    runner_objective_identity: u64,
    admission: QuestAdmission,
) {
    let reference_source_revision = catalog.reference_revision(ctx).to_owned();
    let row = PlayerbotsQuestObjective {
        character_guid,
        runner_objective_identity,
        quest_entry: admission.quest_entry,
        target: admission.target,
        actual_ender_kind: admission.actual_ender.kind,
        actual_ender_entry: admission.actual_ender.entry,
        actual_ender: admission.actual_ender,
        destination: admission.destination,
        destination_evidence_revision: admission.destination_evidence_revision,
        catalog_revision: CATALOG_REVISION,
        reference_source_revision,
        content_revision: admission.content_revision,
        work_area: admission.work_area,
        safe_position: None,
    };
    let rows = ctx.db.pkg_playerbots_quest_objective();
    if rows.character_guid().find(character_guid).is_some() {
        rows.character_guid().update(row);
    } else {
        rows.insert(row);
    }
}

pub(super) fn retained_matches(
    ctx: &ReducerContext,
    catalog: &Catalog,
    character_guid: u64,
    admission: &QuestAdmission,
) -> bool {
    let reference_source_revision = catalog.reference_revision(ctx);
    ctx.db
        .pkg_playerbots_quest_objective()
        .character_guid()
        .find(character_guid)
        .is_some_and(|row| {
            row.quest_entry == admission.quest_entry
                && row.target == admission.target
                && row.actual_ender_kind == admission.actual_ender.kind
                && row.actual_ender_entry == admission.actual_ender.entry
                && row.actual_ender == admission.actual_ender
                && row.destination == admission.destination
                && row.destination_evidence_revision == admission.destination_evidence_revision
                && row.catalog_revision == CATALOG_REVISION
                && row.reference_source_revision == reference_source_revision
                && row.content_revision == admission.content_revision
                && row.work_area == admission.work_area
        })
}

pub(super) fn clear_retained(ctx: &ReducerContext, character_guid: u64) {
    ctx.db
        .pkg_playerbots_quest_objective()
        .character_guid()
        .delete(character_guid);
}

pub(super) fn retained(
    ctx: &ReducerContext,
    character_guid: u64,
) -> Option<PlayerbotsQuestObjective> {
    ctx.db
        .pkg_playerbots_quest_objective()
        .character_guid()
        .find(character_guid)
}

pub(super) fn active_wait_until(ctx: &ReducerContext, character_guid: u64) -> Option<i64> {
    let admission = ctx
        .db
        .pkg_playerbots_quest_admission()
        .character_guid()
        .find(character_guid)
        .filter(|row| row.state == QuestAdmissionState::Waiting)?;
    crate::actor::character_quest(ctx, character_guid, admission.considered_quest)
        .is_some_and(|quest| !quest.rewarded && !quest.failed)
        .then_some(admission.wait_until_micros)
}

#[cfg(feature = "debug_reducers")]
pub(super) fn record_admission(
    ctx: &ReducerContext,
    character_guid: u64,
    considered_quest: u32,
    selected_quest: Option<u32>,
    refusal: Option<&AdmissionRefusal>,
) {
    let replacing = ctx
        .db
        .pkg_playerbots_quest_admission()
        .character_guid()
        .find(character_guid)
        .is_some();
    write_admission(
        ctx,
        character_guid,
        replacing,
        considered_quest,
        selected_quest,
        refusal,
    )
}

fn write_admission(
    ctx: &ReducerContext,
    character_guid: u64,
    replacing: bool,
    considered_quest: u32,
    selected_quest: Option<u32>,
    refusal: Option<&AdmissionRefusal>,
) {
    let (state, capability, detail, wait_until_micros) = match refusal {
        None => (QuestAdmissionState::Admitted, None, String::new(), 0),
        Some(AdmissionRefusal::Ineligible(detail)) => {
            (QuestAdmissionState::Ineligible, None, detail.clone(), 0)
        }
        Some(AdmissionRefusal::Unsupported { capability, detail }) => (
            if selected_quest.is_some() {
                QuestAdmissionState::Unsupported
            } else {
                QuestAdmissionState::Waiting
            },
            Some(*capability),
            detail.clone(),
            ctx.timestamp
                .to_micros_since_unix_epoch()
                .saturating_add(WAIT_MICROS),
        ),
    };
    let row = PlayerbotsQuestAdmission {
        character_guid,
        considered_quest,
        selected_quest,
        state,
        missing_capability: capability,
        detail,
        catalog_revision: CATALOG_REVISION,
        observed_micros: ctx.timestamp.to_micros_since_unix_epoch(),
        wait_until_micros,
    };
    let rows = ctx.db.pkg_playerbots_quest_admission();
    if replacing {
        rows.character_guid().update(row);
    } else {
        rows.insert(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_catalog_has_one_class_independent_order() {
        let entries: Vec<_> = QUESTS.iter().map(|quest| quest.entry).collect();
        assert_eq!(
            entries,
            [
                783, 7, 5261, 33, 18, 3903, 3904, 3905, 40, 35, 37, 45, 179, 233, 363, 364, 456,
                457, 458, 747, 752, 788
            ]
        );
        assert!(QUESTS.iter().all(|quest| quest.required_classes == 0));
        assert!(QUESTS.len() <= CATALOG_WALK_LIMIT);
    }

    #[test]
    fn mixed_requirements_need_every_executor() {
        let supported = [
            CatalogObjectiveKind::KillCreature,
            CatalogObjectiveKind::CollectItem,
        ];
        let mixed = [
            CatalogObjectiveKind::KillCreature,
            CatalogObjectiveKind::Escort,
        ];
        let has_executor = |kind| {
            matches!(
                kind,
                CatalogObjectiveKind::TalkOnly
                    | CatalogObjectiveKind::KillCreature
                    | CatalogObjectiveKind::CollectItem
                    | CatalogObjectiveKind::UseGameObject
            )
        };
        assert!(supported.into_iter().all(has_executor));
        assert!(!mixed.into_iter().all(has_executor));
    }

    #[test]
    fn harvest_is_collect_item_backed_by_gameobject_loot() {
        let objective = Q3904[0];
        assert_eq!(objective.kind, CatalogObjectiveKind::CollectItem);
        assert_eq!(objective.executor, ObjectiveExecutor::GameObjectLoot);
        assert_eq!(objective.target_entry, 11119);
        assert_eq!(objective.source_entries, [161557]);
    }
}
