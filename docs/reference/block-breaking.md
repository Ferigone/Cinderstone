# Block breaking, drops and tools in Main (#35, #23)

Target: Minecraft Java **1.21**, protocol **767**. This page describes what the
server does for `block_interactions.4` and the Main side of `commands_data.5`,
how it was checked, and what it leaves out.

## What works

| Area | Behaviour | Code |
| --- | --- | --- |
| Digging | `ServerPlayerGameMode`: start, abort, stop, delayed destruction, crack stages for other players, acknowledgements, instant and creative breaking | `src/blocks/breaking`, `src/main_block_break.rs` |
| Speed | `Tool` component rules, Efficiency, Aqua Affinity, water and airborne penalties, correct-tool check; the player receives its mining attributes | `src/blocks/breaking/tool.rs`, `mining.rs` |
| Drops | The block's loot table with the tool, Fortune, Silk Touch and shears; `popResource` offsets from the level random; block experience as orbs | `src/blocks/breaking/harvest.rs`, `src/loot` |
| Side effects | Tool wear and breaking, exhaustion 0.005, mined/used/broken statistics, Mending repair by orbs | `src/main_block_break.rs`, `src/main_experience.rs` |
| Containers | Chests, barrels and furnaces drop contents (and stored recipe experience) and themselves; either half of a double chest can be broken | `src/main_block_break.rs` |
| Container loot | An unresolved `LootTable`/`LootTableSeed` is rolled at the first opening or at destruction, in item components and across restarts | `src/main_container_loot.rs`, `src/native_container_loot.rs` |
| Random sequences | `random_sequences.dat` is created from the world seed, saved with the world and restored | `src/main_random_sequences.rs` |
| Game modes | Survival, creative and adventure; `/gamemode`; the `gamemode` property for new players; items are used up outside creative mode | `src/main_gamemode.rs`, `src/main_item_use.rs` |
| Protection | Spawn protection for breaking, placing and item use; adventure mode needs `can_break` | `src/main_block_break.rs`, `src/main_world_interactions.rs` |
| Lost support | Torches, carpets, lanterns, wall signs, cocoa, coral and doors leave with their block; water washes blocks away; both drop their loot | `src/world_interactions.rs`, `src/main_fluid_simulation.rs` |

## Rules for unported parts

An effect that has no native owner is skipped and logged **once** per kind. It
does not end the level tick, disconnect a player or stop later building. An edit
of the level tick that cannot be owned leaves the block as it is
(`tick_edit_refused`). A refused player edit is logged with its reason
(`world_edit_refused`) and the client gets the real block back.

World changes, light and acknowledgements travel in the same ordered channel as
entity events. They used to have their own channel, and an older water update
could then replace a block the player had just placed, on the client only.

## Evidence

- `fixtures/block-break-vectors.json`: break times, tool damage, drops and
  experience produced by the unchanged Java classes
  (`tools/block_break_generate.py`, `tools/block_break_oracle.java`), including
  stone with and without a pickaxe, ores with Fortune, leaves with shears and the
  flint chance of gravel. `src/blocks/breaking/tests.rs` replays them.
- Four local flows with a stock protocol client, each on its own scratch world
  ([recorded report](../validation/survival-breaking-flows.json)):
  - `tools/survival_mining_flow.mjs`: break times, crack stages, drops, tool
    wear, statistics, spawn protection, and the same items, experience and saved
    exhaustion after a restart;
  - `tools/survival_items_flow.mjs`: used-up items, buckets, seeded and unseeded
    container loot, adventure mode, an iron door, a washed-away torch;
  - `tools/survival_robustness_flow.mjs`: edits that used to stop building, the
    level tick or the server;
  - `tools/survival_edges_flow.mjs`: the same for lava beside wood, a flow that
    leaves the loaded area, a candle between two water sources, a lever under
    water, rain on cauldrons, and an item dropped below the surface.

  Run them with `node tools/<flow>.mjs BINARY REPORT` (`npm ci` first).

These are local protocol-client results in the native flat world. They are not a
graphical-client check, a comparison of complete worlds or a performance claim.

## Limits

- **No damage or death.** A survival player does not lose health yet (#54); each
  damage source is logged once.
- New players start in creative mode unless `gamemode=survival` is set, until #54.
- `/gamemode spectator` is refused. The anvil can be used in creative mode only.
- `can_place_on` is not evaluated, so adventure players cannot place blocks.
- Not breakable: open barrels, containers with an open menu, infested blocks, the
  dragon egg, and blocks with a block entity that has no native owner. Attacking a
  note block does not play it.
- Haste and Mining Fatigue wait for status effects.
- Vines, glow lichen, dripstone, mushrooms, sugar cane, cactus, snow layers and
  bells do not yet leave with their support.
- Redstone torches, plants without static collision, and blocks that act on an
  entity on or in them (redstone ore, magma, a filled cauldron) cannot be placed.
- Mining attributes are sent to the player itself, not to observers.
- Drops of blocks that lost their support during a tick are rolled at the end of
  that phase. The random order of door sounds differs from Java.
- Unported random ticks and lightning are skipped. Rain does not fill cauldrons.
- Two-block plants cannot be broken either (they cannot be placed yet).
- A fluid or scheduled redstone edit that needs chunks beyond the loaded area waits and is
  tried again; other tick edits there are dropped with a log line.
- Spreading water recomputes light for every edited block and still delays ticks;
  the server logs `server_tick_overload`.
- Loot: `set_components` supports armor trims only (the only use in vanilla data),
  and player-, storage- and structure-based hooks have no Main owner. Mob, fishing
  and archaeology tables wait for the systems that roll them. Datapack loot tables
  are not loaded.
