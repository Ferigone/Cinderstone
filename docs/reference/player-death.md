# Damage, death and respawn in Main (#54)

Target: Minecraft Java **1.21**, protocol **767**. This page describes what the
server does for `survival_combat.3` and the Main side of `survival_combat.2`, how
it was checked, and what it leaves out.

## What works

| Area | Behaviour | Code |
| --- | --- | --- |
| Health | `Player.hurt` and `LivingEntity.hurt`: difficulty scaling, the 20 ticks of protection after a hit, armor, toughness, Protection enchantments, absorption, armor wear, exhaustion, sounds, statistics, the hurt animation and knockback | `src/main_player_damage.rs`, `src/combat`, `src/living_entities` |
| Sources | Falling, the void, drowning, fire, lava, suffocation, starvation, the world border, falling blocks and anvils, cramming, other players and `/kill`, with their gamerules | `src/main_player_body.rs`, `src/main_player_environment.rs`, `src/main_falling_block_damage.rs` |
| Fighting | `Player.attack` against players: attack strength, critical hits, sprint knockback, sweeping, Sharpness, Knockback, Fire Aspect, tool wear, particles, reach, teams and the `pvp` property | `src/main_player_attack.rs` |
| Death | `ServerPlayer.die`: the death screen, the message from the combat tracker with its team visibility, dropped inventory, Curse of Vanishing, experience orbs, statistics and scoreboard criteria; the body vanishes after 20 ticks | `src/main_player_death.rs` |
| Respawn | `PlayerList.respawn` with the same entity ID, the spawn search around the world spawn, `keepInventory`, the last death location, `doImmediateRespawn` | `src/main_player_respawn.rs`, `src/respawn_position.rs` |
| Commands | `/kill` for oneself or one online player; `/gamerule` for every rule, with the packets some rules send at a change. Rules are saved with the world, and `doDaylightCycle` moves or stops the clock | `src/main_kill_command.rs`, `src/commands` |
| Saves | A player who leaves dead comes back dead; the last death location is stored and is part of the `player.dat` import and export | `src/player_data.rs`, `src/player_nbt.rs` |

New players now start in survival mode, the vanilla default. Set
`gamemode=creative` in `server.properties` for the earlier behaviour.

## Order of a tick

A hit found while the body of a player moves is queued when it concerns another
player, or when the state of the victim is on loan to the running tick. Queued
hits are applied before the health packet of the same tick. Deaths are processed
where the world is at hand: after the body tick, after a movement packet, after
the falling-block phase and after an attack or `/kill`. A dead player has no body
tick, but its food, time statistics and private health and experience packets go on
until the respawn. Its movement, digging, item use, attacks and menu clicks are ignored; chat
and the respawn button work.

When the body vanishes, or at the respawn, the session forgets its entities and
chunks in one ordered event (`PlayerEvent::LeftLevel`). Until the chunks around
the new position are loaded, the server ignores movement.

## Evidence

- `tools/death_order_flow.mjs` runs the same two deaths and respawns on the
  **original 1.21 server** and on this one, with the dying player and a bystander,
  without and with `keepInventory`. All eight packet sequences are equal
  ([recorded report](../validation/death-order-flow.json)). The comparison covers
  the order and main contents of the packets named in the report. It leaves out
  chunks, time, thrown items and orbs, movement, sounds, tab-list and command-tree
  packets, equipment, velocity, and the moment at which the respawned player sees the
  bystander again.
- `tools/survival_death_flow.mjs` plays a lethal fall, the drops and orbs, a dead
  player that tries to dig, the respawn, picking the drops up, `/kill` with
  `keepInventory`, a sword fight to the death, a restart while one player is dead,
  death in lava, a fall into shallow water, burning with Fire Protection, cramming,
  and rules that outlive a restart ([recorded report](../validation/survival-death-flow.json)).
- `tools/melee_enchantment_oracle.java` runs the original `Player.attack` between
  two players with a third one near them. 73 hits with Thorns, Fire Aspect,
  a sword sweep, a mace, Density and Breach end in the same health, velocities, wear,
  sounds and next random numbers here (`fixtures/melee-enchantment-vectors.json`).
  The file also holds the protection from all 47 damage types, the weapon values
  against seven kinds of victims and falls after a smash.
- Library tests cover the damage type table, attributes, enchantment effects,
  death messages, the respawn search and both commands.

Run them with `node tools/survival_death_flow.mjs BINARY REPORT` and
`node tools/death_order_flow.mjs BINARY SERVER_JAR REPORT --accept-eula`
(`npm ci` first). The original server is not part of this repository, and the last
argument accepts the [Minecraft EULA](https://aka.ms/MinecraftEULA).

These are local protocol-client results in the native flat world. They are not a
graphical-client check or a comparison of complete worlds.

## Limits

- **No damage in play yet:** lightning, explosions, projectiles and mobs do not
  exist. Blocks that act on an entity (cactus, magma, berry bushes, campfires,
  powder snow) cannot be placed; the freezing damage itself is implemented.
- Beds and respawn anchors do not set a respawn point. Everyone returns to the
  world spawn. There is only the Overworld.
- Hardcore worlds and spectator mode are not supported.
- Shields and the Wind Burst enchantment do nothing. Status effects and their
  limits have [their own page](player-effects.md).
- An attacker killed by Thorns dies at the end of the hit, not inside it. The
  drops are the same.
- Entities on shoulders and the advancement criteria of damage and death are absent.
- A menu closes at the death, not when the body vanishes 20 ticks later.
- `/kill` takes one online name that has finished joining. Selectors and other
  entities are refused.
- Drops need loaded chunks and a settled world. If they fail, the event
  `player_death_drops_kept` is logged and the player respawns with the items.
- The respawn search ignores other entities.
