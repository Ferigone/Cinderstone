// SPDX-License-Identifier: GPL-2.0-only
//! `/effect` and `/attribute` for one online player.
use super::*;
use mc121_rust::{
    combat::attributes::PlayerAttribute,
    commands::{
        attribute_command::{self, AttributeError},
        effect_command::{self, EffectError},
    },
    components::text::Component,
    player_effects::{self, Effect},
};

/// What a command answers: the message, whether other operators see it, and
/// the result.
type Feedback = (Component, bool, i32);

impl Server {
    pub(super) fn effect_target_missing(&self, source: Option<i32>, named: bool) -> Result<()> {
        let key = if named { "argument.entity.notfound.entity" } else { "permissions.requires.entity" };
        self.gamemode_failure(source, Component::from_json(&json!({"translate":key}))?)
    }

    pub(super) fn execute_effect_command(&self, line: &str, source: Option<i32>, permission: u8) -> Result<()> {
        use effect_command::Operation;
        let action = match effect_command::parse(line, permission) {
            Ok(action) => action,
            Err(EffectError::Syntax(error)) => return self.gamemode_failure(source, effect_command::syntax_failure(&error)),
            Err(EffectError::UnsupportedTarget) => {
                return self.gamemode_failure(source, Component::literal("The effect target must be one online player name"))
            }
        };
        let mut players = self.players.write().map_err(|_| anyhow!("players poisoned"))?;
        let target = match &action.target {
            Some(name) => players.registry.get_by_name(name),
            None => source.and_then(|id| players.registry.get(id)),
        };
        let Some(target) = target.filter(|player| !player.removed).cloned() else {
            drop(players);
            return self.effect_target_missing(source, action.target.is_some());
        };
        let id = target.entity_id;
        let events = &self.entity_events;
        let changed = players.with_registered_effects(id, events, |host| match action.operation {
            Operation::Give { effect, duration, amplifier, visible, .. } => {
                player_effects::add_effect(host, Effect::with_flags(effect, duration, amplifier, false, visible, visible))
            }
            Operation::ClearAll => player_effects::remove_all_effects(host),
            Operation::Clear { effect, .. } => player_effects::remove_effect(host, effect),
        });
        let name = Component::from_json(&main_scoreboard::decorated_name(&players.gameplay.scoreboard, &target.profile))?;
        drop(players);
        println!("{}", json!({"event":"effect_command","source":source,"target":id,"changed":changed}));
        let success = match (changed, action.operation) {
            // Without a body there is nothing to hold an effect: the player is
            // still joining, or this world profile has no native bodies.
            (None, _) => {
                return self.gamemode_failure(source, Component::literal("This player is still joining or cannot have effects in this world"))
            }
            (Some(false), operation) => return self.gamemode_failure(source, effect_command::failure(&operation)),
            (Some(true), Operation::Give { key, duration, .. }) => effect_command::give_success(key, name, duration),
            (Some(true), Operation::ClearAll) => effect_command::clear_all_success(name),
            (Some(true), Operation::Clear { key, .. }) => effect_command::clear_success(key, name),
        };
        self.command_component_feedback(source, success, true, false, Some(1))
    }

    pub(super) fn execute_attribute_command(&self, line: &str, source: Option<i32>, permission: u8) -> Result<()> {
        let action = match attribute_command::parse(line, permission) {
            Ok(action) => action,
            Err(AttributeError::Syntax(error)) => return self.gamemode_failure(source, effect_command::syntax_failure(&error)),
            Err(AttributeError::UnsupportedTarget) => {
                return self.gamemode_failure(source, Component::literal("The attribute target must be one online player name"))
            }
        };
        let mut players = self.players.write().map_err(|_| anyhow!("players poisoned"))?;
        let target = players.registry.get_by_name(&action.target).filter(|player| !player.removed)
            .map(|player| (player.entity_id, player.profile.name.clone()));
        let Some((id, name)) = target else {
            drop(players);
            return self.effect_target_missing(source, true);
        };
        let effects = players.player_effects.get_mut(&id).context("command attribute owner missing")?;
        let answer = attribute_operation(&mut effects.attributes, &action, &name);
        // The next click already uses the new reach.
        let range = effects.attributes.value(PlayerAttribute::BlockInteractionRange);
        players.registry.set_block_interaction_range(id, range);
        drop(players);
        println!("{}", json!({"event":"attribute_command","source":source,"target":id,"result":answer.as_ref().ok().map(|answer| answer.2)}));
        match answer {
            Ok((component, broadcast, result)) => self.command_component_feedback(source, component, broadcast, false, Some(result)),
            Err(failure) => self.gamemode_failure(source, failure),
        }
    }
}

/// `AttributeCommand` against the attributes of the player `name`.
fn attribute_operation(attributes: &mut mc121_rust::player_attributes::PlayerAttributes, action: &attribute_command::Action,
    name: &str) -> std::result::Result<Feedback, Component> {
    use attribute_command::{self as command, scaled_result, Operation};
    let key = action.key;
    let attribute = PlayerAttribute::from_id(action.attribute).ok_or_else(|| command::no_attribute(key, name))?;
    Ok(match &action.operation {
        Operation::Get { scale } => {
            let value = attributes.value(attribute);
            (command::value_success(key, name, value), false, scaled_result(value, *scale))
        }
        Operation::BaseGet { scale } => {
            let value = attributes.base(attribute);
            (command::base_value_success(key, name, value), false, scaled_result(value, *scale))
        }
        Operation::BaseSet { value } => {
            attributes.set_base(attribute, *value);
            (command::base_set_success(key, name, *value), false, 1)
        }
        Operation::ModifierAdd { id, amount, operation } => {
            if attributes.modifier(attribute, id).is_some() {
                return Err(command::modifier_already_present(id, key, name));
            }
            attributes.put(attribute, id, *amount, *operation, true);
            (command::modifier_add_success(id, key, name), false, 1)
        }
        Operation::ModifierRemove { id } => {
            if !attributes.remove(attribute, id) {
                return Err(command::no_modifier(id, key, name));
            }
            (command::modifier_remove_success(id, key, name), false, 1)
        }
        Operation::ModifierGet { id, scale } => {
            let (amount, _) = attributes.modifier(attribute, id).ok_or_else(|| command::no_modifier(id, key, name))?;
            (command::modifier_value_success(id, key, name, amount), false, scaled_result(amount, *scale))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc121_rust::player_attributes::PlayerAttributes;

    fn run(attributes: &mut PlayerAttributes, line: &str) -> Option<i32> {
        let action = attribute_command::parse(line, 2).ok().expect("a valid command");
        attribute_operation(attributes, &action, "Steve").ok().map(|answer| answer.2)
    }

    #[test]
    fn attribute_command_changes_base_values_and_permanent_modifiers() {
        let of = &mut PlayerAttributes::default();
        assert_eq!(run(of, "attribute Steve generic.max_health get"), Some(20));
        assert_eq!(run(of, "attribute Steve generic.max_health base set 30"), Some(1));
        assert_eq!(run(of, "attribute Steve generic.max_health modifier add test:a 4 add_value"), Some(1));
        assert_eq!(run(of, "attribute Steve generic.max_health modifier add test:a 4 add_value"), None);
        assert_eq!(run(of, "attribute Steve generic.max_health get 10"), Some(340));
        assert_eq!(run(of, "attribute Steve generic.max_health base get"), Some(30));
        assert_eq!(run(of, "attribute Steve generic.max_health modifier value get test:a 2"), Some(8));
        assert_eq!(of.save()[0].modifiers.len(), 1);
        assert_eq!(run(of, "attribute Steve generic.max_health modifier remove test:a"), Some(1));
        assert_eq!(run(of, "attribute Steve generic.max_health modifier remove test:a"), None);
        // A player has no follow range.
        assert_eq!(run(of, "attribute Steve generic.follow_range get"), None);
    }
}
