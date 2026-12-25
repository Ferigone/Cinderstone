# Durability, enchantments and tools

What the main server does with worn, enchanted and repaired items (#49, delivery
`items.4`). The effects of the 42 vanilla enchantments are written in Rust and
found by the id of the enchantment. They are not read from the effect components of
a datapack, so a datapack cannot change them or add an enchantment (#22).

## What works

| Part | Behaviour | Source |
|---|---|---|
| Wear | Mining, hits, armor and Thorns wear items; Unbreaking draws as in Java; a broken item makes its sound and counts in the statistics; creative players wear nothing | `src/blocks/breaking/harvest.rs`, `src/main_player_attack.rs`, `src/main_player_damage.rs` |
| Tools | Speed, correct drops, Efficiency, Aqua Affinity, Fortune, Silk Touch, also for infested blocks | [block breaking](block-breaking.md) |
| Weapons | Sharpness, Smite, Bane of Arthropods, Impaling, Knockback, Fire Aspect, Sweeping Edge, Breach, mace smash and Density | `src/combat/enchantment_effects.rs`, `src/main_player_attack_effects.rs` |
| Armor | Protection family, Feather Falling, Respiration, Depth Strider, Swift Sneak, Thorns, curses | [death and damage](player-death.md), [attributes](player-effects.md) |
| Steps | Soul Speed with its wear, particles and sound; Frost Walker with frosted ice that ages, melts and is saved | `src/main_location_effects.rs`, `src/blocks/frosted_ice.rs` |
| Repair | Mending by experience orbs; repair recipes; anvil with materials, the same item and enchanted books; grindstone | [anvil](workstations-anvil.md) |
| Command | `/enchant` for one online player | [/enchant](enchant-command.md) |

`src/combat/enchantment_owners.rs` lists all 50 pairs of enchantment and effect
component with the source that applies them or the open issue they wait for. A test
fails when a pair is missing or its source no longer names it.

## Evidence

Twelve scenes were played on the original server and on this one and gave the same
results: [report](../validation/survival-tools-flow.json), made by
`tools/survival_tools_flow.mjs`. Vectors made with the original classes cover anvil
results (441), `/enchant` (138), enchanted hits (73) and falls with the mace (35).
Combat with mobs cannot be compared yet, because there are none.

## What is missing

- The enchanting table (#3).
- Bows, crossbows, tridents and fishing rods with their enchantments (#50).
- Axes, shovels, hoes, flint and steel and shears used on blocks, armor put on with a
  right click, shields and item cooldowns (#48).
- Elytra wear and Riptide (#66), Wind Burst and the knockback part of Blast
  Protection (#39), Channeling (#37).
- Looting and all effects on mobs (#53, #61, #62). The bonuses of Smite, Bane of
  Arthropods and Impaling are computed, but no target exists that they apply to.
- Durability and enchanting criteria of advancements (#26), selectors in `/enchant` (#24).
- Soul sand cannot be placed yet, so Soul Speed shows on soul soil only (#34).
- A book that holds two enchantments which exclude each other keeps the one with the
  lower registry id in the anvil; the order in Java differs between runs.
- The anvil refuses items with an explicit food component and names that contain
  selectors, scores, NBT or keybinds.

## Falling blocks beside active blocks

Sand, gravel, anvils and concrete powder need every neighbour of the place where they
start and land to be a block whose reaction is known; frosted ice is one of them. In
other cases, such as a redstone lamp, or water next to grass or sand, a landing block
becomes an item and a block that should start to fall stays. Java places the block
or lets it fall. Before, these cases stopped the server. The reason is logged once
as `falling_block_edit_refused`.
