# playerbots

A standing population of session-less Characters, so a small realm still has a party to test content
with.

A bot is a real Character on a Package-owned Account: a `game_character` row, a live
`game_world_entity` row with the PLAYER type mask, a spellbook, and durable position. What a bot does
not have is a Session — nothing calls `player_login` for it. That one difference is the design. The
bot is durable, so it survives a Gateway restart and a republish. The bot has no Session, so the
Gateway's session-less paths already treat it correctly: a player can invite it by name, and it
refuses whispers.

## Operator surface

Every verb is Operator-gated. Call them with `spacetime call <database> -- <verb> <args>`.

| verb | what it does |
| --- | --- |
| `playerbots_spawn N x y z` | Spawn `N` bots at a point, cycling the roles so the batch forms a party. |
| `playerbots_spawn_role N x y z role` | Spawn `N` bots of one role, using this Package's default class for it. |
| `playerbots_spawn_class_role N x y z class role` | Spawn `N` bots of one class and role. Refuses a pairing this Package has no kit for. |
| `playerbots_spawn_starting_area area N controller` | Spawn 1 through 50 level-one bots at imported race/class starts. Accepts Cohort or Frozen control; missing walkable ground refuses the entire batch. |
| `playerbots_populate` | Top the population up to `population_count`. Idempotent. |
| `playerbots_despawn_all` | Delete this Shard's Package-owned bots and queue Realm cleanup. A protected Character refuses the entire batch. |
| `playerbots_migrate_legacy_controllers [guids]` | Move one sorted batch of at most 16 eligible populated Legacy bots to Cohort. Transfer-owned rows wait for a later batch. |

Roles are `0` tank, `1` healer, `2` damage.

Despawn uses Core's Package deletion API. Realm name, Group, guild and directory cleanup settles
asynchronously and survives Host restart. Pending Transfer or relocation, Account Claims, Guild
Leaders and unsettled economic work refuse deletion. A bot on a legacy Account that this Package
does not own also refuses; reconcile its ownership before retrying. Revoked action consent does not
prevent deletion. Any refusal rolls back the entire despawn call, including earlier bots in the batch.

Nothing populates on its own. A realm gets bots when its Operator asks for them.

Managed Realms can set `capacity_until_micros` in this Package's Config. It is a host-issued
UTC expiry in microseconds. Once present, an expired or malformed value refuses spawning and
controller activation. The Runner freezes existing bots in bounded batches, cancelling their actions.
Renewing the lease does not resume frozen bots. The Operator must select their controllers.
An absent key preserves unmanaged Realm behavior; do not delete it to recover from a disk warning.

Starting areas are `northshire`, `coldridge`, `deathknell`, `shadowglen`, `valley-of-trials`, and
`red-cloud-mesa`. Use the World Shard containing that area's imported map. The first three use map 0;
the rest use map 1. The population uses supported Warrior, Priest and Mage kits with valid races.
Shadowglen has no Mages. Red Cloud Mesa currently has only Warriors.

Starting-area batches spread homes within 250 yards of each imported race/class start. Each bot
tries at most 100 positions, requiring finite imported ground, explicit walkable navigation and the
same imported zone. A failed search refuses the whole batch. The coordinate-based spawn commands
keep their 15-yard spread.

## Package Config

The Package seeds these keys on each Shard the first time its code runs there, and never overwrites
a value an Operator has edited. Read them with
`spacetime sql <database> "select * from game_package_config"`, change one with
`set_package_config`.

Debug builds can record each ordinary runner execution with
`set_package_config playerbots decision_timing true true`. The default is off. Each host stopwatch
log names the Character, controller generation and observation time. Its elapsed duration covers
the runner's fact reads, action Gates and state writes. It excludes the scheduler and the initial
Sessionless Action Consent check. The duration includes stopwatch overhead and stays separate from
whole-tick CPU metrics. Setting the value to `false` stops these logs. Non-debug builds do not read
this option or start a stopwatch.

`decision_profile` also defaults to false. In debug builds it records decision phases, path-search
elapsed time and expansions per pass. Path work runs separately from decision admission, so its
duration is not part of `decision_timing`. Enable profiling only for bounded measurements because
it emits several log entries per decision.

| key | default | meaning |
| --- | --- | --- |
| `population_count` | `10` | What `playerbots_populate` tops up to. |
| `home_x`, `home_y`, `home_z` | Elwynn Forest | Where a populated bot spawns, and where an ungrouped bot wanders. |
| `level_min`, `level_max` | `1`, `10` | The level band a spawned bot is created at. |

A Shard that has never run this Package's code shows no rows for it. That is the signal that the
Shard has not seeded yet, not a fault.

## Behaviour is data

`pkg_playerbots_kit` says what a `(class, role)` bot learns. `pkg_playerbots_rotation` says what it
casts, in priority order, and under what condition. Both are rows. A SQL `UPDATE` on a rotation row
changes how a bot fights while the realm is up, with no republish. The Paladin is the worked example:
one class, three roles, three different rotations, no code that knows the difference.

A `(class, role)` pair with no kit rows is a pairing this Package cannot fill, and the spawn verb
refuses it by name. Adding kit rows for a new pairing makes it legal.

## Provisioning

Spawn and level-up arm a class-and-role profile. They do not grant anything. The next admitted
`Cohort` runner pass reconciles one missing entry through the core Actor API. Survival, usable
recovery, and defense keep their higher priority. `Legacy`, `RecordOnly`, `Frozen`, a current Account
owner, and a current World Session block every provisioning gameplay write.

Profiles make training and their bounded item grants free. They cover the configured kit, one class
weapon skill, vanilla talents, gear, four bags, food, drink, potions, ammunition, the reagents
the highest rank of each kit spell takes (read from the imported reagent rows, topped up to five
casts each reconcile, so a kit with no reagent spell stocks none), bandages, and a Hearthstone. Reconciliation only adds profile entries. It never raises level, awards
experience or quest credit, removes quest items, or replaces equal or stronger equipped gear.
Kit and rotation spell IDs name rank families. Provisioning trains the family's ranks in order,
up to the Character's level, through the ordinary trainer Gates. Combat, buffs, healing, and solo
recovery use the highest learned rank. A spell without rank metadata keeps its configured ID.
Imported Shards need the complete `spellmeta` import with both the world dump and client DBC source.

One profile accepts at most 12 kit spell rows, 16 ranks per family, 16 tabs at one tree position, and 64 talents in one
tab. Trainer admission reads at most 16 exact offerings, 16 reverse wrapper effects, and three
effects per candidate wrapper. Each limit reads one extra row to detect overflow. A larger catalogue
records a typed profile-limit outcome when that bounded prefix cannot decide admission. An eligible
offering completes admission without reading later duplicates.
Each pass scans at most 32 satisfied actions and resumes its cursor on the next pass. It still
performs at most one gameplay write. Profile revision 3 also repairs previously staged bots.

`pkg_playerbots_provisioning` records the profile, revision, free-grant policy, current cursor, next
repair time, and the last 32 typed decisions. A full inventory, missing catalogue row, death, or
combat records one explanation and backs off. Periodic repair then checks the same bounded profile
without duplicating grants or costs.

The default Warrior tank profile names Sunder Armor (7386). Today's seed-only Shard has no spell
header for it. The core Gate returns `MissingResource`, provisioning leaves the spellbook unchanged,
continues with later profile entries, and checks the spell again during periodic repair. Imported
content, or the supported role capability catalogue, must supply the real spell definition before
the profile can learn it.

`pkg_playerbots_personality` holds the part of a fight the rotation leaves open: where a bot breaks
off, and where a healer places a heal. Two bots on one rotation at the same health diverge on those
alone. The row is the floor. The retained Legacy executor can ask a Runtime Script instead. Newly
spawned Cohort bots use the rows directly.

## Solo target selection

An ungrouped Cohort bot reserves its selected creature through the retained Recovery Attempt
before combat creates a Loot Tag. Other ungrouped Cohort bots look for an unclaimed eligible
creature. If none is available, they defer that work. Claims expire after thirty seconds without
progress. They stop applying when the owner abandons the fight, fails its movement, dies, joins a
Party, leaves Cohort control, or leaves the partition. Party assistance and self-defense keep their
existing target rules, and an owner that defends itself against its claimed creature keeps the
claim.

The Runner indexes its retained solo creature in `solo_target_guid`. Selection reads only matching
owners, checks their current state, and never scans the nearby bot population. Each candidate
allows at most 16 matching owner reads; a larger stale set defers that candidate. An existing
valid claim keeps its target independently of that limit. The field is end-appended with
`u64::MAX` marking existing rows for backfill. Each Runner pass indexes at most 16 such rows before
decisions run. New claims wait until backfill finishes; existing approaches, party assistance and
self-defense remain available. Zero means no claim after backfill.

## Personality as a script

A row is one number. A script is a decision. The retained Legacy executor exposes both personality
axes as Package Events, so a Runtime Script can answer them per bot, per fight, and an Operator can
change that answer while the realm is up. The transitional cutover does not claim that these events
affect Cohort decisions.

| event | `event.actor` | `event.target` | the answer |
| --- | --- | --- | --- |
| `playerbots.flee_at` | the bot | what it is swinging at, or nil | the share of maximum health it breaks off at, 0 to 100 |
| `playerbots.heal_at` | the healer | the ally most in need of a heal | the share it heals an ally at, 0 to 100 |

**The row is the fallback, always.** A number in `0..=100` is used. Everything else is the
personality row: no script bound, a script switched off, a script that failed on syntax, one that
raised, one that ran out of Fuel, one that returned nothing, and one that returned a number that is
not a share. Out of range is refused rather than clamped — a script answering 5000 has a bug, and
clamping that to 100 would make every bot flee at full health while the log said nothing. A
fractional answer truncates, because a share is a whole percent everywhere else here.

**A heal answer can only ever tighten.** The effective threshold is the lower of the rotation row's
own share and the answer, so a script can make a healer wait longer but never out-heal its rotation.
That is the rule the personality row already had, unchanged.

**What it costs.** One `ask` per bot per think for the flee share, which is once a second; one more
for the heal share, and only for a bot whose rotation actually has a heal to place. An event nothing
is bound to is one indexed range scan and nothing else.

**What ships.** `data/.generated/personality.json`, a Script Artifact holding two scripts:

- `playerbots.cautious-flee` — a low-level bot has nothing to spend and everything to lose, so it
  bolts at 39% while a level 30 one holds to 10%. A bot already under half health leaves a little
  earlier than it would have.
- `playerbots.steady-heal` — the member with a bigger health pool than the healer's is the one
  taking the hits, so the rotation row's own share stands for it. Everybody else waits until they
  are properly hurt.

The file is **hand-written**, not generated. Its `source_hash` is 64 zeros for that reason: nothing
upstream produced it, so there is no Datascript revision to record. LyraCore#320 (TypeScript to Lua)
would generate the same artifact through the same runtime path; until it exists, hand-written Lua is
the supported way to ship a Runtime Script.

**Reconciling an edit.** Run `lyracore packages apply` to prepare and apply the whole enabled
Script Artifact plan to every Shard in your development topology. Pass Shard names to select
other targets. The command also publishes the Module because this Package contains Rust.
An apply replaces the Package Script Range, so applying one Package's artifact by itself would
remove other Packages' Runtime Scripts.

**What a script cannot do.** Nothing new. A Runtime Script sees the curated verb surface the Host
already offers — `heal`, `send_chat`, `grant_xp`, and the snapshotted Entity Handle fields — and no
query surface. These two events add a return value the Package reads; they add no verb.

## The mind

One `game_tick_pass!`, with each bot throttled to a decision a second. There is no Package-owned
schedule row, so a republish cannot leave the bots pointing at a reducer the new wasm no longer has.

Each pass executes at most 16 due bots. It examines at most the 128 oldest due roster rows and gives
up to four slots to Cohort bots with active Companion Orders. The remaining slots go to the oldest
other work. An unused companion slot is available to background work. This keeps an attended party
responsive alongside the measured 100-bot background population while preserving at least 12
background slots per full pass. Larger populations can put a companion beyond the bounded scan;
inspect scheduler lag before claiming capacity for that workload.

Each decision, in order: put a body back on if the bot has none; get back up if dead; break off if
hurt past the personality threshold, as a Runtime Script or the personality row settled it; follow a leader who has crossed into another map or instance of
this Shard; cross a Shard boundary when the party is not on this one at all; quest, unless a player leads the
party; fight what is on the party; otherwise follow the leader, or wander near home.

`pkg_playerbots_goal` holds what the bot settled on and when it settled on it. Read it to see what a
party is doing:

| kind | meaning |
| --- | --- |
| `0` | following the leader |
| `1` | fighting |
| `2` | broken off, running home |
| `3` | wandering near home, ungrouped |
| `4` | off its home ground with no party on this Shard, waiting |
| `5` | a Transfer Intent is out; the bot is crossing |
| `6` | running to a quest giver, back to the one that ends a quest, or back to its home ground |
| `7` | working a quest objective |
| `8` | no quest work available; killing for experience |
| `9` | dead; releasing to the graveyard and resurrecting there |

The same row carries `stalled_since_micros`. It is `0` while the bot is getting on with things and
the wall-clock time it got stuck otherwise:

```sql
select character_guid, kind, stalled_since_micros, stall_warned from pkg_playerbots_goal
where stalled_since_micros <> 0;
```

It is a separate column because `since_micros` cannot answer the question. That one restarts every
time the goal CHANGES, so a bot flapping between walking back for a turn-in and grinding looks brand
new on every tick you read it, however long it has been getting nowhere.

Three things stop the clock, and they are outcomes rather than goals: a quest accepted, a quest
turned in, and a swing at something a held quest names. A walk is not one of them. Reading the goal
kind instead was the first version of this and it under-reported the case the clock was added for —
the speculative walk back to the quest hub records `6`, so a bot flapping between the hub and its
grinding ground cleared its own evidence on every excursion. Joining a PLAYER's party stops the clock
as well: a bot following a player does no quest work, so nothing there could ever clear it.

A bot that has been stalled for a minute says so once in the log, with what to read next, and
`stall_warned` is the latch that makes it once. A window on the clock cannot: any gap in the think —
scheduler jitter, a republish, a tick spent walking back inside the leash — steps over the window
and the warning is lost while the clock runs on.

Every action leaves through a core operation the player path also uses — the actor verbs for attack,
stop, cast, invite-accept, quest accept and turn-in, loot, release and resurrect, and the shared
creature leg writer for movement. The Package decides what to do; the core decides whether it is
allowed.

## Questing

An ungrouped bot works quests around its home point: take one, kill what it names, take what the
kill leaves, hand it back. A bot with nothing to take and nothing to work kills for experience
instead. Both are visible in the goal table.

One rule decides whether a quest is worth walking to, and it is the core's own rule rather than a
copy of it. The Package calls `crate::quest::accept_gates`, the same function `apply_accept_quest`
applies before it opens a quest-log row: level, race, class, the previous step in the chain, and
whether the bot already holds the quest, in that order. The core accept is still what answers for
real. Picking any other way is how a bot ends up running to a giver, being refused for a
prerequisite it has never done, and running there again the next second, which is what the July
foundation did on an imported node.

The Package used to carry a copy of those Gates plus a copy of the core's completeness test, and
four source scanners to hold the copies in place. The core made both seams callable, so the copies
and the scanners are gone. Two questions are all that is left:

- One Gate the core's own does not answer, because the core reaches it last: a quest that hands an
  item over on accept needs a free bag slot, and the accept grants that item from inside its effects
  after every Gate has passed. The Package asks it after `accept_gates`, so the order still matches.
- Whether the turn-in would be accepted, which is `crate::quest::quest_is_complete` plus the
  deadline. That function answers objectives only and never reads the deadline, so the deadline is
  asked here, first — between a timed quest running out and the sweep that marks it failed, the row
  still reads active.

A bot never abandons a quest. The log row is the only memory it has that it already chose one, and
dropping the row is what lets the loop back in — so a quest a bot cannot finish holds its slot for
good. A bot works three at a time, which is what keeps one such quest from ending its career.

That is why selection asks a question of its own after the accept gate, and why that question may
only ever be stricter. A quest whose objectives are all "use this gameobject" or "explore this
place" can never be finished by a bot: both are credited from a message a client sends, and a bot
has no client. It is not taken. Neither is a quest that carries an event requirement, whatever its
objectives say: that credit is written by an EventAI action on a creature the objective rows never
name, so the bot has nothing to aim at and the turn-in would refuse forever. A quest with no
objectives at all IS taken, because that is the talk-to quest that opens most chains, complete the
moment it is accepted. A quest that mixes something the bot can do with something it cannot is taken
too: part of it is worth watching.

Where a quest was taken is remembered on the goal row, because a bot ranges further than it can see
and the giver is usually out of sight by the time the work is done. Without that bookmark a quest
taken at the edge of a bot's patch could never be handed back.

A bot that ends up holding quests it can make no progress on says so, in the log after a minute and
in `pkg_playerbots_goal.stalled_since_micros` from the first tick. It also stops walking back on
spec once the clock has run, so a stuck quest costs a slot rather than a leg a second.

A bot takes coin and wanted quest items only from a creature corpse eligible to its Character. The
Module's death entitlement gives quest credit to eligible Characters, regardless of which unit lands
the lethal hit. It cannot sell and it cannot destroy, so anything else it picked up it would keep for
the rest of its life, filling the bag that taking a quest needs room in, for copper it can never
realise. Leaving the trash on the corpse is what keeps the bag usable, and it is why the bot never
has to reserve a slot against its own looting.

A quest that hands an item over on accept is not chosen when the bag is full, because the core
refuses it there. Handing back is split. A quest with collected items to give back is always walked
to, because the turn-in removes them before it grants the reward, exactly so a full bag can still
finish a collect quest — and that is the only thing that ever gives a bot a slot back, so refusing
to set off would shut it. A quest with nothing to give back has nothing to free, so on a full bag it
is not walked to at all: that trip could only end in a Refusal.

## Legacy serendipity

The retained Legacy executor can initiate a group while populated Legacy rows finish their cutover.
New Cohort bots do not initiate this grouping path.

An ungrouped bot with quest work in its log looks around about every fifteen seconds, staggered by
Character so two bots on one pad never look on the same second. It invites the first fellow quester
it finds within forty yards: another Character, alive, on its own team, in no party, and holding one
of the quests the bot is still working. The shared quest is the whole rule — the invite means "we
are both killing these", so without one there is nothing to say. A bot target answers for itself; a
player gets the ordinary invite dialog from their own client.

The Package decides and the Gateway executes. Party membership is authoritative on the realm's own
directory database, which a Package can never reach, so the bot writes one intent row and stops —
the same split a Shard crossing uses. Everything that could refuse the invite is the core's answer,
on the correct authority.

A bot-led party quests. Every bot in it works its own log on its own leash, and only the fight is
shared. Without that, two bots that found each other would both stop questing, and a population that
had all paired off would never invite anybody again.

The party ends with the work. On each think, a bot that LEADS its party and shares no un-rewarded
quest with anybody else in it leaves. Leadership passes by the core's rule and a party of one
disbands, so a player who was invited sees the party end when the two of you are done. That leave
takes the same relay the invite does, for the same reason.

## Death

Death is part of the loop, for every bot, in a party or not. A dead bot releases to the graveyard
and resurrects there, one step per tick. The quest log survives both, so the bot resumes the quest
it died on rather than choosing again.

Releasing can move the bot to another map, because the graveyard a death in a dungeon resolves to is
outside it, and a cross-map placement takes the bot's live entity with it. The Character row
remembers that the bot was a ghost, and the tick rebuilds it as one. Without that the bot would come
back alive on the spot, with no resurrection, no sickness and its corpse left behind.

## Crossing a Shard boundary

Follow and Assist use current party locations certified by Realm-core to follow the selected member
through a supported portal. Stay and Target keep their work local. The Package reads the imported
source volume and landing for triggers 78, 119 and 121, selects a route to the member's map, and
approaches its source volume through ordinary movement. The Core AreaTrigger operation checks
party authority, instance admission and the exact destination before creating a durable Transfer
Intent. A missing route records a bounded Refusal.

Before export, the runner advances its generation and clears local foreground work, progress
snapshots, target identities and route state. It retains the Bot Objective and a checkpoint of
its purpose and bounded Recovery state. The Gateway claims the exact Intent, completes Escrow,
repairs party mirrors and releases the matching arrival fence. Pending authoritative Transfer state keeps the
bot from rebuilding a body or starting another action, including through a Gateway restart.

After release, ordinary runner work rebuilds the body and checks destination facts. A compatible
Quest keeps its objective identity and deadline while rebuilding destinations and Recovery against
current content and Navigation Inputs. An incompatible purpose records a typed Refusal before
executing replacement work. Companion Orders retain the selected member and are checked against
current party authority. A crossing within one Shard still waits for the Gateway to complete its
exact durable Intent before body reconstruction.

## Durable Package rows

A restart retains these rows, but it takes every unit out of the world. So Shard Start clears from
the runner what a Transfer clears and deletes the action observations, because both name units and
casts that are gone. A bot gets its body back at its next decision, and a Frozen one when it gets
another controller.

Character deletion removes every Character-owned row through its registered indexed sweep.
Successful Transfer removes source ownership through the same Core sweep after import. The
destination either receives the retained row or rebuilds local state as listed below.

| Character-owned row | Transfer rule |
| --- | --- |
| `pkg_playerbots_bot` | Move controller, class, role, home and due state. Allocate a new local row id. |
| `pkg_playerbots_personality` | Move thresholds. Allocate a new local row id. |
| `pkg_playerbots_runner` | Move the normalized runner, generation, objective and checkpoint. Clear local foreground, candidates, progress observations, targets and route state before export. Rebuild eligible work after arrival. |
| `pkg_playerbots_companion_order` | Move the authenticated order, revision, bounded history and issuer fences. Recheck current party authority on use. |
| `pkg_playerbots_provisioning` | Move the retained profile, stage and cursor. Check destination inventory and spell facts before each operation. |
| `pkg_playerbots_quest_objective` | Move retained Quest meaning. Reconcile source destinations against destination content and Navigation Inputs, or record why the objective changed. |
| `pkg_playerbots_action` | Do not transport local action observations. Destination actions produce new observations. |
| `pkg_playerbots_recovery_scan` | Do not transport local rotation row ids or scan cursors. Restart the scan against destination facts. |
| `pkg_playerbots_quest_admission` | Recompute admission against the destination catalog. |
| `pkg_playerbots_goal` | Delete the local Legacy goal with the source Character. It does not travel. |

The following rows belong to the Shard. Character deletion and Transfer leave them in place.

| Row | Purpose |
| --- | --- |
| `pkg_playerbots_scheduler` | Local scheduler observations. |
| `pkg_playerbots_kit`, `pkg_playerbots_rotation` | Local class and role content. |
| `pkg_playerbots_quest_catalog`, `pkg_playerbots_catalog_seed`, `pkg_playerbots_catalog_quest`, `pkg_playerbots_catalog_objective` | Local supported catalog and derived content evidence. |

Debug fixture rows hold private setup and evidence. They are excluded from the production row
contract.

## Turning playerbots off

Run `lyracore packages disable playerbots` with the Realm up, then `lyracore packages apply`. Before the move, `disable` runs Core's Package Teardown on every Shard.
Teardown empties every `pkg_playerbots_*` table and deletes this Package's Package Config. Every bot
in the roster becomes a Dormant Character: offline, with no live entity, and with its Account and
Character rows kept. The roster includes bots that crossed from another Shard and bots on Accounts
made before Package-owned Accounts. Teardown refuses while a bot is crossing between Shards; re-run
`disable` when the crossing settles.

`lyracore packages enable playerbots` and a publish bring the Package back with empty tables and
default Config. Populate it again. The old bots stay Dormant, and new bots take new names.

## Limits

- Movement is a straight line. Bots do not use navigation data.
- A leader who logs out is a leader who is not on this Shard, so the bots go home after the wait.
- A party the leader has LEFT is led by whichever bot inherited it, and a bot leader is on this
  Shard by definition — so those bots never go home as a party. They dissolve it instead: the
  inherited leader shares no quest with anybody, leaves, and whoever inherits next does the same,
  until the party is gone and each bot is questing on its own again.
- A crossing is aimed at a portal into the destination map. A dungeon map with no imported portal
  row is a dungeon the bots cannot follow anybody into; they wait, then go home.
- A bot in a PLAYER-led party does not quest. It follows the leader, which is what a player
  invited it for. A bot-led party quests, and its leader disbands it once the shared work is done.
- A bot quests within 150 yards of its home point and looks 60 yards ahead. Move the home point to
  move the patch.
- The objectives a bot works are the ones it can kill, and the ones it fills by looting what it
  kills. A quest made only of the two it cannot work is never taken. A quest that mixes the two IS
  taken, and holds one of its three slots until the Operator does something about it; the stall
  column is where that shows up.
- A bot takes the first reward choice, because it has no gear plan to pick against.
- A personality script answers a share and nothing else. It cannot pick a target, cast, move a bot
  or read the world beyond the two Entity Handles the event carries, because the Runtime Script Host
  offers nothing else and this Package added no verb to it.
- Editing `personality.json` changes nothing until it is applied to every Shard. There is no watcher
  and no automatic reload; a Shard that missed the apply keeps the scripts it last got.
- A bot picks its own fights only inside its own level band: no more than three levels up, nothing
  so far down that the kill pays no experience, and never an elite. With nothing in the band in
  sight it wanders instead.
- A bot with a full backpack keeps grinding and keeps handing quests back, but stops taking quests
  that hand an item over on accept. Nothing on the Package surface sells or destroys, so the only
  thing that frees a slot is a collect quest's own turn-in.
- The bot asks a stricter question about bag space than the core does. The core tops up a partial
  stack of the same item before it needs a slot; the bot only asks whether a slot is free. It can
  therefore pass on a quest the core would have given it. That is deliberate: passing on a quest is
  harmless, taking one and being refused at the giver is the loop.
- A quest whose ender is neither in sight nor at the giver the bot took it from cannot be handed
  back. The bot makes the trip to the giver once, finds nothing, and after that its stall column
  says so.
- The stall clock cannot tell a quest creature on a long respawn from one that does not live near
  the bot at all. Both leave the bot grinding with a kill objective it cannot serve, so a healthy
  bot in a thin spawn area can warn at a minute. Read its `game_character_quest` rows before acting
  on the warning; the fix would need a respawn timetable the Package has no read of.

## Action fixture

`testsuite/tests/playerbots_rewrite.rs` drives real Package requests through a private
Standalone. From the Collection checkout, run:

```sh
./.github/check-playerbots.sh /path/to/LyraCore test --locked \
  --test playerbots_rewrite -- --ignored --test-threads=1
```

The input record is `fixtures/actions.json`. Each run records the tested core and collection commits,
whether either worktree is dirty, the Package Content Identity, and the Module wasm identity under
`/tmp/lyracore-standalone-logs`. Successful cases also save action, quest, cast, and position observations there. Content comes from core seeds and reserved fixture rows. Obstructions
come from synthetic navigation cells. No imported client geometry is present, and these cases do not
prove imported-world routing or real-client appearance.

The fixture uses the existing gameplay operations. A Cast Handle correlates a scheduled spell with
its terminal outcome; accepting an attack does not certify a hit or quest credit. The bounded
`pkg_playerbots_action` table retains the latest observation of each action kind per Character.

The rewrite adopts AzerothCore's decision grammar in Rust. The reference inventory at
`b949b50bfcdd4fab937781bac2d7765e39330e4b` counts 2,967 lines for the selection kernel and 243,560 for
the whole runtime. Even the kernel retains C++ host pointers and packet-bearing events. Porting that
runtime would require synthetic WotLK World Sessions, packet queues, and host objects before replacing
them with LyraCore's Module operations. Keeping typed decisions and durable identifiers beside the
existing cast, combat, navigation, quest, and item operations is the smaller total implementation.
The counts describe the reference source, not an estimate of the Rust rewrite.

When sharing `CARGO_TARGET_DIR` between checkouts, clean the Module after changing the worktree or
installed Package inventory. Its build script discovers Package files and hooks. A shared cache can
otherwise reuse discovery output from the previous checkout. Dependency artifacts can stay cached.

Cast observations retain the original Cast Handle while waiting. Instant effects resolve in the
request itself, before any scheduled completion callback. `CastResolved` means effects dispatched;
a projectile can still be in flight. Channel requests explicitly return `UnsupportedChannel` until
channel ownership is implemented. Targeted casts currently have no shared line-of-sight Gate; this
fixture does not invent a line-of-sight refusal. Actor requests also retain the existing spellbook
bypass; later capability selection must require known, supported spells.

Movement observations retain complete, partial, blocked, and direct planning status, clipping,
coverage, and a last-advance time measured from successive actual positions. Complete planning is
separate from arrival. Attack acceptance is separate from quest credit; the quest progress clock
resets only when objective counts increase or a synchronous quest operation succeeds.

Quest interactions finish synchronously. The core plans collect-item consumption and all rewards
before changing inventory, so a caught turn-in Refusal leaves items, money, experience, and the quest
unchanged. The fixture covers an invalid reward choice, full inventory, successful retry after a
slot is freed, and a source-item acceptance refusal. Imported item uniqueness limits now apply to
storage and reward exchanges, including bank holdings and other rewards in the same exchange.

The quest catalog fixture runs only on a private Standalone with an empty Import Catalogue. Its first
stage refuses if a required Northshire row or Fixture-Reserved Identifier already exists, then records
private fixture ownership. Repeating that stage is a no-op. Any later import makes every quest fixture
operation refuse before mutation. The low quest and world entries retain their Northshire meaning, but
the fixture definitions are synthetic stand-ins and do not prove an imported-world run. Static
relation, objective, and loot rows use the project-wide Fixture-Reserved Identifier band.

`pkg_playerbots_goal.quest_credit` is an end-appended nullable count with a null default. The first
observation establishes its baseline without clearing an existing stall. Later increases count as
progress. The fixture exercises an existing stalled goal with nonzero objective credit and this
migration default; it does not claim to publish an older Package binary before upgrading it.

## Durable controller and objective

Cohort movement continues on the Core movement tick while the decision queue waits. Each pass
checks at most 1,024 due movements in each queue, independently of the 256-decision budget.
Continuing paths and pending searches keep separate due order. Each pass starts at most 32 searches
within the shared route-expansion budget.
It retains the selected Candidate, target, and Route Path. The Core and client traverse the same
waypoints without waiting for another decision at each turn. The planner retains at most 64 points
and 112 yards, then fits the route to the client's quarter-yard coordinates. It plans the next
section before the current section ends, or sooner if a moving target changes its destination by
more than two yards. Current collision Gates still apply during travel, and changed navigation
inputs cancel a retained path.
The movement pass leaves the decision and objective progress clocks alone. Cancellation checks
include controller generation, ownership, consent, casts, control, death, partition changes, and
new Companion Orders. A ready cast, attack, or interaction can interrupt travel. An arrived
movement waits for the next decision to observe arrival. Legacy movement keeps its existing legs.

`pkg_playerbots_movement` retains each active movement's due time and pending-search flag. Polling an
unchanged path updates this small row every 500 ms without rewriting the Runner's decision, history,
or recovery evidence. The queue survives restart, is removed on Character deletion, and does not
cross a Shard Boundary. The destination selects movement from its own facts after Transfer.

The existing `pkg_playerbots_runner.movement_due_micros` column remains for additive migration.
Each pass moves at most 1,024 finite due times into the new queue and sets the old column to
`i64::MAX`. Saving a new decision also moves its requested due time into the queue, preserving any
earlier queued request. Frozen and inactive rows have no movement queue entry. Publishing this
change preserves existing rows and needs no destructive migration or manual backfill.

`playerbots_select_controller(guid, controller)` selects one supported controller for that
Character. The SpacetimeDB argument names remain `legacy`, `recordOnly`, `cohort`, and `frozen`
because the enum is stored data. A new `legacy` request is refused before consent or Runner state
changes.

| Controller | Behavior |
| --- | --- |
| Legacy | Existing quest and party policy for populated rows awaiting the bounded cutover. New selection is refused. |
| RecordOnly | Records the new decision without issuing gameplay from either controller. |
| Cohort | Runs the durable objective and typed action runner. |
| Frozen | Cancels Package casts and movement, stops bot attacks, and prevents new bot work. |

Selection also updates core-owned session-less action consent. Cohort allows group admission;
RecordOnly and Frozen suppress it. The Legacy migration retains its prior allowed consent. Every
accepted selection clears this Character's unclaimed Group Intents, including a repeated selection.
A group action admitted before the selection may finish at Realm-core afterwards. There is no atomic
operation across Shards.

Every gameplay entry checks current Account Claim and Fence ownership and Character World Session
status. A human taking ownership suspends the bot even before `online` changes. Cancellation matches
the Package cast identity or movement start time, so it preserves a human's later work. Bot control
can resume after ownership ends. The ownership Gate permits an absent body for Legacy restoration;
group admission additionally requires a live entity.

The Cohort behavior follows the durable leader of a human-led party. It refreshes the leader's
position without replacing the companion objective, so a moving leader cannot restart a retained
cast. An injured same-partition party member outranks follow when the Priest knows a supported
healing rotation spell. Range or line of sight becomes a movement prerequisite that retains the
member identity across movement legs even if another member becomes more injured. A blocked route
remains visible as a CastingPosition wait. A completed, cancelled, or refused cast releases the
foreground action so the next pass can heal again or resume follow.

Starter roles keep their stored role across every companion objective. The private role fixture
validates levels 5 and 10 against source-derived classic training levels. At level 5, normal
Character creation and provisioning give the Warrior Heroic Strike 78 and Battle Stance 2457, the
Priest Smite 585 and Lesser Heal 2050, and the Mage Fireball 133 and Frost Armor 168. Taunt 355 and
Renew 139 remain unavailable until levels 10 and 8. At level 10, seed-only demo provisioning admits
both and the role cases exercise them. Imported Shards still require real trainer offerings. The
Warrior tanks through accepted melee when Taunt or Sunder Armor 7386 is not learned or lacks a usable
spell definition, and uses learned Heroic Strike when rage permits. A queued strike keeps its swing
timer and reserves its rage until the swing fires. The Priest heals a wounded member before it uses
Smite. The Mage uses Fireball from casting range and never receives a melee fallback from its
companion damage role.

A leader's selected target affects a companion only after current melee, casting, or active threat
shows that the party is already fighting it. The selected engaged target wins over retained and
fallback targets. A retained target survives later decisions until it dies, disappears, or becomes
controlled. Stun, polymorph, fear, and root all exclude an enemy from damage selection. A pending
party control cast excludes it before the aura lands. The runner stops its own cast, movement, and
melee when a control hold preempts the fight.

Assist normally uses the named member's current selected, engaged target. A live, sessionless
Cohort member's active Target order is explicit fight authority when the same current party leader
issued both commands, even before that member attacks. The exact target must still be alive,
hostile, uncontrolled, and in the companion's partition. A Refusal for that target does not select
another fight.

Solo questing, grinding, self-defense, and companion combat share class spell selection, healing,
and buff checks. Party orders supply fight targets and movement constraints. Solo bots include themselves
when a rotation names an ally heal or buff. Instant rage self-buffs, including Battle Shout, are
considered during combat before ordinary attacks, without spending rage reserved for a queued strike.
Other maintenance buffs wait until combat ends.

Rotation rows can name a self or party buff. The same core cast Gate checks the
spellbook, level, resource, range, and line of sight before the action runs. Missing range or line of
sight retains the buff target while the bot repairs its position. Active exact auras and equally
strong or stronger members of an exclusive buff family satisfy the row, so the bot does not refresh
them. Oversized or ambiguous aura, family, threat, enemy, pending-cast, and rotation reads hold and
record their typed Party or role read failure instead of choosing from a partial scan.
The shipped rotation and kit gain Heroic Strike only when both still match a preceding shipped
catalogue. Any Operator customization preserves both tables.
The `class_defaults_revision` Config row records that check once. Later Operator deletions remain
in place even when they happen to recreate a preceding catalogue.
The Paladin rotations keep Seal of Righteousness 21084 up, the rank whose Judgement Core casts;
Core supersedes the starting 20154 with it. A Paladin bot below level 4 cannot learn 21084 or
Judgement, so it casts no Seal. A rotation row has no level gate or fallback spell, so 20154 does
not stay in the catalogue. The shipped rows that still name 20154 move to 21084 only when both
tables match the catalogue before that change; `seal_of_righteousness_revision` records the check
once.
An ungrouped Cohort returns to its roster home point. A bot-led party does not activate companion
control. A membership whose parent Group is unavailable holds the existing objective and records the
typed failure. The transitional Legacy executor remains only for populated rows that have not yet
migrated.

A dead companion retains its role and objective while it releases and uses the spirit healer. Once
alive, it regroups with the same leader. Survival movement has priority over healing while the bot
is away from a safe destination. At a reached destination, survival is complete and usable recovery
can run. If recovery is missing, the runner leaves lower-priority maintenance reachable instead of
hiding it behind a Survival Hold.

Recovery scans at most 24 indexed healing rotation rows and revalidates at most two retained
rows per pass. Learned channels are excluded during that scan, before priority chooses the retained
rotation. The separate
`pkg_playerbots_recovery_scan` explanation records its indexed cursor, scanned row count,
and Pending or Complete stage. A first incomplete scan selects Recovery Hold. A completed missing-spell result keeps lower-priority
actions eligible while later scans continue. Completed
scans restart on the next pass, so inserted or edited rows are reconsidered. A retained
spell is checked against its current class, role, condition, and exact learned-spell row
before use. Defense in this controller responds to the live attacker recorded by incoming
damage; target acquisition and assistance remain downstream work.

The normal Package tick reads the `(next_think_micros, id)` index and processes at most 16 due bots.
Excess bots keep their due time. They precede bots whose turn already advanced the clock. The
scheduler row reports the processed identities and the oldest deferred lag. Runner rows backfill
only for that bounded batch, or for one explicitly selected bot.

`pkg_playerbots_runner` is the explanation read. It reports the retained objective and destination,
chosen target and reason, ordered candidates, foreground cast or movement, latest outcome, progress
age at `observed_micros`, retry count, next eligible time, and catalog revision. It retains eight
meaningful transitions, four failures and four deferred destinations per Character. Movement,
combat, cast and quest evidence have separate clocks. An accepted attack does not advance any of
them. A completed cast records dispatched effects, and does not complete the return-home objective.

One foreground action retains the controller generation and partition. A higher-priority action
cancels incompatible work before starting. Pending casts retain the core scheduled identity and
refresh its current due time after direct-damage pushback. After a movement request, arrival requires a later position
observation. Recovery Attempts keep the useful purpose through movement prerequisites and approach
changes. Ten seconds without progress selects a side approach; twenty selects the opposite side;
thirty defers that work for thirty seconds. Follow retains the leader identity while coordinates
change. Attack admission and recovery side steps do not reset a stalled fight. Observed movement
along the owned Core leg counts even when a Partial route first moves away from its goal.

Four Recovery Attempts fit in retained memory, with at most three ordinary attempts so a heal can
still start. A failed fight leaves another eligible target available. Tactical healing and defense
clear their own stalled work without extending an unrelated objective's clock. Navigation Inputs
include modes, active generations and the revision of successful terrain or navigation imports.
Changed inputs invalidate failure evidence. Unknown route coverage records missing imported
coverage; it does not claim a verified obstacle. Controlled quest targets produce a named wait,
and an incomplete target or aura read cancels obsolete quest combat before the next decision.


The selector allows at most 24 candidates, depth four, 16 transitions and one route request with
4096 expansions per decision. These limits also apply to prerequisites, alternatives and continuers.
Strategies use typed triggers and integer priority adjustments. Each Candidate carries a typed action
payload, reason and objective identity. Movement names Home, an Entity, or an ally whose casting
position is required. Cast carries its spell and target; Attack carries its target. There is no
string registry.

The earlier additive migration appends `controller = Legacy` and `scheduler_lag_micros = 0` to the
roster. That default preserves the serialized meaning of populated rows. New constructors now write
Cohort explicitly. The bounded cutover accepts at most 16 sorted Character GUIDs, changes each
eligible Legacy row through the normal controller transition exactly once, and safely replays
already migrated or missing rows. A durable Transfer Intent, Runner checkpoint, fenced Character, or
old IN_TRANSIT goal leaves that row unchanged for a later batch after its existing settlement path.
The roster selector and normalized runner now travel with the Character. Local foreground work and
progress observations are cleared before export. The [durable row rules](#durable-package-rows)
define deletion and Transfer for each production Package table. Publication requires the schema
review described in LyraCore's `docs/danger-zones.md`.

The populated recovery migration starts from clean merged Core
`00e87fd12f793527c9d60fdcd4ec949025753f82` and Package Collection
`52ccca86418e66aac2d3034071be070659ca7ac7`. For a manual run, check out both revisions and build
the preceding Module with Rust 1.93.0, target `wasm32-unknown-unknown`, profile `release`, and
feature `debug_reducers`. Use the preceding collection's `.github/check-core-tip.sh` wrapper so
the build includes `dungeons`, `example`, `fire_nova`, and `playerbots`. Keep an immutable copy
of the resulting Wasm outside the current build directory.

Set these inputs before running the ignored `playerbots_recovery` target:

| Variable | Value |
| --- | --- |
| `PLAYERBOTS_RECOVERY_PRECEDING_CORE` | Absolute path to the clean Core checkout above |
| `PLAYERBOTS_RECOVERY_PRECEDING_COLLECTION` | Absolute path to the clean Package checkout above |
| `PLAYERBOTS_RECOVERY_PRECEDING_WASM` | Absolute path to the immutable preceding Wasm |
| `PLAYERBOTS_RECOVERY_PRECEDING_MANIFEST` | Absolute path to its build manifest JSON |

The [canonical workflow](../.github/workflows/core-tip.yml), step
`Build the merged PB-007 Wasm for populated recovery migration`, contains the exact build command
and manifest builder. Run that builder against the preceding checkouts and Wasm. It records both
commit and tree identities, the Package content identity, clean state, toolchain, build settings,
installed Packages, Wasm size and SHA-256. The test checks those values against the actual files
and checkouts before upgrading the populated private Standalone. Keep the current Package wrapper
active for the complete test run so any Module rebuild uses the current Package collection.

The companion migration appends nullable leader and injured-member identities to each runner row.
Its populated upgrade case starts from merged PB-002 core
`e6bd8e0b8a7c0c4ffd1c44c1531c36dbc6f6894d` and collection
`08851bb7a160b0a7e593618d5ae7df154b612dca`. It publishes a retained return-home objective and cast
foreground, upgrades the same private Standalone, and checks that both values survive while the new
identity fields receive their null defaults. Set `PLAYERBOTS_COMPANION_PRECEDING_WASM` to that
immutable Wasm when running the companion target outside CI.

Fresh Shards seed Lesser Heal 2050 as a heal for a named ally. Existing Shards keep their stored
spell definitions when the Module is published, so the normal `debug_repair_after_publish` step
updates only the complete former canonical seed shape. Imported or tuned 2050 rows remain unchanged;
merging or publishing the source without that repair step does not change them.

The durable fixture now includes populated migration. Before running the complete ignored target,
build Module Wasm from core `7c14033d58e10278f931b875264952cda765e1cd` with collection
`558c02667470bce504550395d9ad022be913d8ed`, retain an immutable copy, and set
`PLAYERBOTS_PRECEDING_WASM` to that path. Package CI performs this build automatically. The case
publishes that preceding Wasm, populates real bot, goal, quest and action rows, then upgrades the
same private Standalone to the current Wasm. It records both Wasm identities and asserts the old
rows survive, selector defaults apply, and backfill takes bounded passes.

SpacetimeDB 2.14 rejects SQL writes to scheduled tables. Current fixtures stop schedules through
Core's `clear_schedule` test API. CI builds the older Runner, capacity, movement, target-claim and
Transfer migration baselines with `.github/build-baseline-with-schedule-control.py CORE COMMAND`.
This wrapper temporarily adds an Operator-only debug reducer from
`.github/fixtures/baseline-schedule.rs`, runs the build, and restores the source even if the build
fails. Historical gameplay and table layouts stay intact; these are instrumented test binaries.
The build log records the fixture SHA-256, and the Transfer manifest also records and verifies it.
The external accepted PB011 artifact test still requires its original runtime and is not covered
by this fixture adaptation.

The debug-only `playerbots_load_stage(count, seed)` prepares a fresh roster of 10, 25 or 100 bots
in a repeating Warrior, Priest and Mage sequence. It records each position, class, role and first
due offset. The declared flat terrain and navigation cells cannot replace existing input.
A navigation wall at x 1400 spans y 1190 through 1225. The manifest records each blocked sub-cell.
Routes can pass either end of the wall inside the staged terrain. Navigation must be enabled.
`playerbots_load_begin()` activates the cohort once. Ordinary scheduled decisions then move each
bot toward a home point 700 yards away. No fixture operation drives decisions during measurement.
This measures the declared movement workload. Imported-world and companion capacity need their own
observations.

### Class behavior verification

Run `.github/check-playerbots-class-behavior.sh /path/to/LyraCore` from this collection.
The script runs `testsuite/tests/playerbots_class_behavior.rs` from this Package. It links the
Collection through `check-core-tip.sh`, uses Core's `lyracore-test-support` crate, and runs against
private Standalone Shards with Core's pinned toolchain. Test files stay in the Package checkout.
The checks cover solo and grouped starter casts, healing, buff retention, queued rage, swing firing,
and preservation of Operator rotation edits. They do not establish attended client acceptance.

Capacity scheduling requires Core `9863e59d2b8cfc91fa9f731be8380a09a1d273af` or a descendant. It adds the
partition and creature-entry index used by crowded target searches. CI selects the paired Core
revision and retains the earlier revisions used by migration tests.
