# Status effects, attributes and potions in Main (#56)

Target: Minecraft Java **1.21**, protocol **767**. This page describes what the
server does for `survival_combat.4`, how it was checked, and what it leaves out.

## What works

| Area | Behaviour | Code |
| --- | --- | --- |
| Effects | `LivingEntity.tickEffects`: durations, stacking with hidden effects, infinite effects, refusal of a weaker effect, particles, the invisible and glowing flags | `src/player_effects.rs`, `src/effects` |
| Actions | Regeneration, poison, wither, hunger, saturation, absorption, instant health and damage, with their intervals and floors | `src/player_effects.rs`, `src/effects/mob_effects.rs` |
| Attributes | All 28 player attributes with base values and modifiers from effects, equipment, enchantments, sprinting and commands; sent to the player and to those who see it | `src/player_attributes.rs`, `src/main_player_effects.rs` |
| Damage | Resistance, Fire Resistance, Strength, Weakness, absorption hearts, a changed maximum health, and the three effects of a totem | `src/main_player_damage.rs`, `src/main_player_attack.rs` |
| Digging | Haste, Conduit Power, Mining Fatigue and the mining attributes | `src/main_block_break.rs` |
| Movement | Speed, Slowness, Jump Boost, Levitation, Slow Falling, Dolphin's Grace, gravity, step height and safe fall distance | `src/main_player_motion.rs`, `src/player_body.rs` |
| Boots | Soul Speed with its speed, particles, sound and wear; Frost Walker with ice that ages, melts and survives a restart | `src/combat/location_effects.rs`, `src/main_location_effects.rs`, `src/blocks/frosted_ice.rs` |
| Reach and luck | `block_interaction_range` and `entity_interaction_range` for blocks, players and menus; `luck` for loot | `src/main.rs`, `src/main_container_loot.rs` |
| Items | Drinkable potions with custom effects, milk, honey, suspicious stew, ominous bottles, food effects and the turtle helmet | `src/main_item_use.rs`, `src/item_use.rs` |
| Commands | `/effect give` and `clear`, every form of `/attribute` | `src/main_effect_command.rs`, `src/commands` |
| Saves | Effects, attribute bases and permanent modifiers survive leaving, a restart, and the `player.dat` import and export; a respawn keeps base values and drops effects. As in Java, the base movement speed comes from the abilities at login | `src/player_nbt.rs`, `src/player_data.rs` |

A held or worn item with a reach modifier no longer closes a workstation menu: the
menu now uses the real attribute.

## Order of a tick

Effects tick in the body of the player, before equipment changes and item use.
Health, particles and flags are entity data and go out once per tick. Changed
attributes follow them when `ServerEntity.sendChanges` would send them: every
second tick, or together with entity data. A snapshot of the players leaves
fields that wait for that packet alone, so nothing is sent twice.

An outcome without an owner (see the limits) is skipped and logged once as
`effect_outcome_unavailable`. It does not end the tick or the connection.

## Evidence

- `tools/effects_order_flow.mjs` plays the same 20 stages on the **original 1.21
  server** and on this one and compares the packets of the player and a bystander:
  equipment, both commands with their errors, stacking, infinite effects, damage
  limits, golden apple, milk, honey, potions, stew, ominous bottle, logging in
  again, death and respawn. All 40 sequences are equal
  ([recorded report](../validation/effects-order-flow.json)).
  Effects, attributes, entity data, sounds and the remaining packets are compared
  as separate sequences, because their relative order depends on the tick in which
  a command arrives. The order inside a run of effect packets is ignored: the
  original walks its effects by an identity hash that differs in every run. Not
  compared: the sounds of putting on armor, the second chat line of a syntax error,
  the packets about the bystander itself, repeats when a bystander starts to see the
  player, what a respawned player picks up, and, for logging in again, everything
  but effects and attributes.
- `tools/survival_effects_flow.mjs` measures digging with Haste and Mining Fatigue,
  hits with Strength and Resistance, a fall with and without Slow Falling, a totem,
  an invisible player that sneaks, and effects, a changed base value and extra
  health after a restart ([recorded report](../validation/survival-effects-flow.json)).
- `fixtures/effect-trace-vectors.json` holds 140 traces recorded from a player
  object of the original code (`tools/effect_trace_generate.py`). 139 are
  reproduced: state and numbers bit for bit, and the effect packets and sounds; the one with a totem and Wither is left out, because the
  library test has no totem. The outcome of protection after a hit is taken from
  the recording.
- `fixtures/item-effect-components-vectors.json` covers the network, disk and
  creative forms of the four item components that carry effects.

Run the flows with `node tools/effects_order_flow.mjs BINARY SERVER_JAR REPORT
--accept-eula` and `node tools/survival_effects_flow.mjs BINARY REPORT` (`npm ci`
first). The original server is not part of this repository, and the last argument
of the first command accepts the [Minecraft EULA](https://aka.ms/MinecraftEULA).

These are local protocol-client results in the native flat world. They are not a
graphical-client check or a claim of complete vanilla parity.

## Limits

- A save keeps 63 hidden effects below one effect; the original keeps up to 255.
- **No outcome yet:** Bad Omen, Raid Omen, Trial Omen and Hero of the Village
  persist and expire, but there are no raids, trials or trades. Infested, Oozing,
  Weaving and Wind Charged create no mobs, cobwebs or bursts. Chorus fruit does not
  teleport.
- **Missing sources:** splash and lingering potions, tipped arrows, beacons,
  conduits, wither roses and mobs. The brewing recipes are not used by a brewing
  stand yet. A water bottle does not turn dirt into mud.
- Frost Walker freezes the water right after the tick or packet of the player, not
  in the middle of it. Blocks whose surroundings are not loaded stay water. Soul
  sand cannot be placed yet, so Soul Speed needs soul soil.
- `/attribute` stores `scale`, but the hitbox stays.
- Elytra, climbing, vehicles and spectators have no movement owner.
- Both commands take one online name. Selectors are refused, so the feedback for
  several targets cannot appear.
- Two effects that act in the same tick run in registry order here and in a random
  order in the original.
- Armor and offhand stacks make their equip sound when a menu click, the swap
  key or a creative slot puts them on. A right click with armor in the hand does not put it on yet.
- The bottle of a potion that kills its drinker can be among the drops.
- Advancement criteria about effects and used items have no listeners.
- Players without a native body keep their effects, which do not tick.
