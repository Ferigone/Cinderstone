# /enchant (#49)

`commands::enchant_command` holds the grammar of `EnchantCommand` at permission
2 and the change of the held stack; `main_enchant_command` applies it to the
main hand of one online player. The menu phase of the next tick sends the slot.

The level is checked against the maximum before anything else. An empty hand,
an unsupported item, and an enchantment that excludes a present one (the same
one included) each fail with the message of the original. Level 0 changes
nothing and reports success, as the original does.

## Evidence

`tools/anvil_result_generate.py` runs the original classes. The `enchant` rows
of `fixtures/anvil-result-vectors.json` hold 138 commands with the changed stack
and the full name, or the failure; the unit tests compare all of them, and the
command tree with the packet of the original.

## Limits

- The target is one online player name. Selectors and UUIDs are refused with a
  message, as for `/effect`, so the plural success message does not occur.
