// SPDX-License-Identifier: GPL-2.0-only
//! `/enchant` for one online player.
use super::*;
use mc121_rust::{
    commands::{effect_command, enchant_command::{self, EnchantError}},
    components::text::Component,
};

impl Server {
    pub(super) fn execute_enchant_command(&self, line: &str, source: Option<i32>, permission: u8) -> Result<()> {
        let action = match enchant_command::parse(line, permission) {
            Ok(action) => action,
            Err(EnchantError::Syntax(error)) => return self.gamemode_failure(source, effect_command::syntax_failure(&error)),
            Err(EnchantError::UnsupportedTarget) => {
                return self.gamemode_failure(source, Component::literal("The enchant target must be one online player name"))
            }
        };
        let players = self.players.write().map_err(|_| anyhow!("players poisoned"))?;
        let target = players.registry.get_by_name(&action.target).filter(|player| !player.removed).cloned();
        let container = target.as_ref().and_then(|player| players.containers.get(&player.entity_id)).cloned();
        let (Some(target), Some(container)) = (target, container) else {
            drop(players);
            return self.effect_target_missing(source, true);
        };
        let answer = container.transact(|menu| Ok((enchant_main_hand(menu, &action, &target.profile.name)?, vec![])))?;
        let name = Component::from_json(&main_scoreboard::decorated_name(&players.gameplay.scoreboard, &target.profile))?;
        drop(players);
        println!("{}", json!({"event":"enchant_command","source":source,"target":target.entity_id,"changed":answer.is_ok()}));
        match answer {
            Ok(()) => self.command_component_feedback(source, enchant_command::success(action.enchantment, action.level, name)?, true, false, Some(1)),
            Err(failure) => self.gamemode_failure(source, failure),
        }
    }
}

/// The menu phase of the next level tick sends the changed slot.
fn enchant_main_hand(menu: &mut PlayerContainer, action: &enchant_command::Action, name: &str) -> Result<std::result::Result<(), Component>> {
    let mut held = menu.inventory.selected_stack(0)?.clone();
    let answer = enchant_command::enchant_held(&mut held, action.enchantment, action.level, name)?;
    if answer.is_ok() {
        menu.set_inventory_slot(36 + menu.inventory.selected_hotbar(), held)?;
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc121_rust::{inventory::PlayerInventory, item_use::item_id, loot::enchant::item_enchantments};

    #[test]
    fn only_the_selected_slot_changes_and_a_failure_changes_nothing() -> Result<()> {
        let mut inventory = PlayerInventory::new();
        inventory.set_creative_slot(36, ItemStack::new(item_id("iron_sword")?, 1)?)?;
        inventory.set_creative_slot(38, ItemStack::new(item_id("iron_sword")?, 1)?)?;
        inventory.set_selected_hotbar(2)?;
        let mut menu = PlayerContainer::from_inventory(inventory);
        let mut run = |line: &str| {
            let action = enchant_command::parse(line, 2).ok().expect("a valid command");
            enchant_main_hand(&mut menu, &action, "Bob").unwrap().is_ok()
        };
        assert!(run("enchant Bob sharpness 3"));
        assert!(!run("enchant Bob sharpness 4"));
        assert!(!run("enchant Bob protection"));
        assert_eq!(item_enchantments(menu.inventory.slot(38).unwrap(), false).unwrap(), [("minecraft:sharpness".to_owned(), 3)]);
        assert!(item_enchantments(menu.inventory.slot(36).unwrap(), false).unwrap().is_empty());
        Ok(())
    }
}
