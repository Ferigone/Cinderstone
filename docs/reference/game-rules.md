# Game rules and who reads them

All 51 rules of Java 1.21 are stored, saved with the world, read from an
imported `level.dat` and set with `/gamerule` (`src/world_rules.rs`,
`src/main_kill_command.rs`). This page lists which of them already change what the
server does.

* **read** (25): every consumer of the rule that exists in the native server asks it.
* **partial** (1) and **not connected** (1): the feature exists in part; the note says what is missing.
* **no owner** (24): nothing in the native server could ask the rule yet. The note names the
  missing feature. Setting such a rule is stored and has no effect.

| Rule | Default | State | Read in `src/` | Note or missing feature |
|---|---|---|---|---|
| `announceAdvancements` | on | no owner |  | Only recipe advancements exist, and Java does not announce those. The old property `announce-player-achievements` sets the rule at start. |
| `blockExplosionDropDecay` | on | no owner |  | explosions, beds, respawn anchors |
| `commandBlockOutput` | on | no owner |  | command blocks |
| `commandModificationBlockLimit` | 32768 | no owner |  | `/fill`, `/clone`, `/fillbiome` |
| `disableElytraMovementCheck` | off | no owner |  | gliding |
| `disableRaids` | off | no owner |  | raids |
| `doDaylightCycle` | on | read | `main_kill_command.rs`, `main_random_block_ticks.rs` | Skipping the night needs beds. |
| `doEntityDrops` | on | read | `main_falling_block_physics.rs` | Falling blocks; paintings, frames and vehicles do not exist. |
| `doFireTick` | on | read | `main_fire_simulation.rs` | Fire and lava; lightning does not exist. |
| `doImmediateRespawn` | off | read | `main.rs`, `main_kill_command.rs` | Login packet and game event 11. |
| `doInsomnia` | on | no owner |  | phantoms |
| `doLimitedCrafting` | off | read | `main.rs`, `main_crafting_table.rs`, `main_kill_command.rs` | Result of both crafting grids, login packet and game event 12. |
| `doMobLoot` | on | read | `main_player_death.rs` | Read at a player's death. A player has an empty loot table and always drops its experience, so the rule changes nothing there. Mobs do not exist. |
| `doMobSpawning` | on | no owner |  | mobs |
| `doPatrolSpawning` | on | no owner |  | patrols |
| `doTileDrops` | on | read | `main_block_break.rs`, `main_fluid_simulation.rs` | Items of a block. As in Java, the experience of an ore depends on the rule as well. |
| `doTraderSpawning` | on | no owner |  | wandering traders |
| `doVinesSpread` | on | not connected | `main_random_block_ticks.rs` | The random tick reaches vines and is skipped. Spreading (#34) waits for climbing (#66), which players cannot do yet. |
| `doWardenSpawning` | on | no owner |  | sculk shriekers, wardens |
| `doWeatherCycle` | on | read | `world_context.rs` |  |
| `drowningDamage` | on | read | `main_player_damage.rs` |  |
| `enderPearlsVanishOnDeath` | on | no owner |  | ender pearls |
| `fallDamage` | on | read | `main_player_damage.rs` |  |
| `fireDamage` | on | read | `main_player_damage.rs` |  |
| `forgiveDeadPlayers` | on | read | `main_player_death.rs` | Read at a death; there is no neutral mob to calm. |
| `freezeDamage` | on | read | `main_player_damage.rs` | Powder snow, the source of freezing, has no contact yet. |
| `globalSoundEvents` | on | no owner |  | End portal frames, Wither, Ender Dragon |
| `keepInventory` | off | read | `main_player_death.rs`, `main_player_respawn.rs`, `main_item_use.rs` | Items, experience and what a respawned player gets back. |
| `lavaSourceConversion` | off | read | `main_fluid_simulation.rs` |  |
| `logAdminCommands` | on | read | `main_admin_dispatch.rs`, `main_save_all_command.rs` |  |
| `maxCommandChainLength` | 65536 | no owner |  | functions, `/execute`, command blocks |
| `maxCommandForkCount` | 65536 | no owner |  | functions, `/execute` |
| `maxEntityCramming` | 24 | read | `main_player_body.rs` | Players; the oozing effect has no slimes. |
| `mobExplosionDropDecay` | on | no owner |  | mobs, explosions |
| `mobGriefing` | on | no owner |  | Mobs and projectiles. Java does not ask the rule for a player who tramples farmland. |
| `naturalRegeneration` | on | read | `main_player_body.rs`, `main_player_food.rs` | Food and the healing of peaceful difficulty. |
| `playersNetherPortalCreativeDelay` | 1 | no owner |  | Nether portals |
| `playersNetherPortalDefaultDelay` | 80 | no owner |  | Nether portals |
| `playersSleepingPercentage` | 100 | no owner |  | beds |
| `projectilesCanBreakBlocks` | on | no owner |  | projectiles |
| `randomTickSpeed` | 3 | read | `main_random_block_ticks.rs` |  |
| `reducedDebugInfo` | off | read | `main.rs`, `main_kill_command.rs` | Login packet and entity events 22 and 23. |
| `sendCommandFeedback` | on | read | `main_admin_dispatch.rs` and the command files | Command blocks do not exist. |
| `showDeathMessages` | on | read | `main_player_death.rs` |  |
| `snowAccumulationHeight` | 1 | partial | `main_random_block_ticks.rs` | Only the test for a value above 0. No biome of a native world is cold enough for snow. |
| `spawnChunkRadius` | 2 | read | `main_kill_command.rs`, `main_worldspawn_command.rs` | Loaded chunks around the world spawn. |
| `spawnRadius` | 10 | read | `main_player_respawn.rs` | First join and respawn. |
| `spectatorsGenerateChunks` | on | no owner |  | spectator mode |
| `tntExplosionDropDecay` | off | no owner |  | explosions, primed TNT |
| `universalAnger` | off | no owner |  | neutral mobs |
| `waterSourceConversion` | on | read | `main_fluid_simulation.rs` |  |

Changing `reducedDebugInfo`, `doLimitedCrafting`, `doImmediateRespawn` or
`spawnChunkRadius` acts at once, as in Java; the other rules are asked when they
matter.

## Evidence

`tools/survival_rules_flow.mjs` plays 14 stages on the original server and on the
native one: first join, difficulty packets, messages to operators, limited crafting,
`can_place_on`, an anvil, a furnace result thrown from its slot, a chest broken while
open, death in lava with container items, building and dying above the world, death
with and without `keepInventory`, mining with and without `doTileDrops`. The results
are equal ([report](../validation/survival-rules-flow.json)). It compares what the client
saw, not the order of packets, and only the envelope of `/scoreboard` and `/team`
messages, whose inner text is still English instead of a translation key.

## Limits

- `hardcore=true` is refused for a native world, because a hardcore death needs
  spectator mode.
- Only native worlds keep chunks loaded around the spawn; imported ones do not.
- Furnaces in the outermost ticking chunks wait like block ticks do, because
  lighting up needs two more loaded chunks around them.
- A creative player can put thousands of stacks into one bundle. When it burns, the
  burst of new items can disconnect the players of the server.
- Regional difficulty (`DifficultyInstance`) and the inhabited time of chunks have
  no reader without mobs and are not kept.
