// SPDX-License-Identifier: GPL-2.0-only
//! `EnchantCommand` for one online player: grammar, the change of the held
//! stack and its feedback. The host owns the player and the inventory.
use super::{
    arguments::{ArgumentValue, IntegerArgumentType},
    dispatcher::{ArgumentBuilder, CommandContext, CommandDispatcher},
    effect_command::{is_selector_or_uuid, translatable, EntityArgument, ResourceArgument},
    exception::CommandSyntaxException,
    suggestion::{SuggestionError, Suggestions},
};
use crate::{
    components::text::{Arg, Component, Primitive, Style, TextColor},
    inventory::ItemStack,
    item_names,
    loot::{enchant, facts::{facts, Kind}},
    workstations::anvil_enchantments::can_enchant,
};
use anyhow::{anyhow, Context, Result};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub target: String,
    /// The registry ID.
    pub enchantment: usize,
    pub level: i32,
}
#[derive(Clone)]
struct Source {
    permission: u8,
    action: Rc<RefCell<Option<Action>>>,
}
fn source(permission: u8) -> Source {
    Source { permission, action: Rc::new(RefCell::new(None)) }
}
fn record(context: &CommandContext<Source>) -> Result<i32, CommandSyntaxException> {
    let Some(ArgumentValue::String(target)) = context.argument("targets") else { unreachable!("a required argument") };
    let Some(ArgumentValue::Integer(enchantment)) = context.argument("enchantment") else { unreachable!("a required argument") };
    let level = match context.argument("level") {
        Some(ArgumentValue::Integer(level)) => *level,
        _ => 1,
    };
    *context.source().action.borrow_mut() = Some(Action { target: target.clone(), enchantment: *enchantment as usize, level });
    Ok(1)
}
fn dispatcher(names: &[String]) -> CommandDispatcher<Source> {
    let enchantments = facts().registries.enchantment.iter().map(String::as_str).collect();
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register(
        ArgumentBuilder::literal("enchant").requires(Rc::new(|source: &Source| source.permission >= 2)).then(
            ArgumentBuilder::argument("targets", Rc::new(EntityArgument { single: false, names: names.to_vec() })).then(
                ArgumentBuilder::argument("enchantment", Rc::new(ResourceArgument { registry: "minecraft:enchantment", keys: enchantments }))
                    .executes(Rc::new(record))
                    .then(ArgumentBuilder::argument("level", Rc::new(IntegerArgumentType::new(0, i32::MAX))).executes(Rc::new(record))),
            ),
        ),
    );
    dispatcher
}

#[derive(Debug)]
pub enum EnchantError {
    Syntax(CommandSyntaxException),
    /// A selector or a UUID, which has no target resolver yet.
    UnsupportedTarget,
}
pub fn parse(input: &str, permission: u8) -> Result<Action, EnchantError> {
    let source = source(permission);
    dispatcher(&[]).execute_str(input, &source).map_err(EnchantError::Syntax)?;
    let action = source.action.borrow_mut().take().expect("executed enchant");
    if is_selector_or_uuid(&action.target) {
        return Err(EnchantError::UnsupportedTarget);
    }
    Ok(action)
}
pub fn suggestions(input: &str, permission: u8, names: &[String]) -> Result<Suggestions, SuggestionError> {
    let dispatcher = dispatcher(names);
    dispatcher.completion_suggestions_at_end(&dispatcher.parse(input, &source(permission)))
}

fn failure(key: &str, args: Vec<Primitive>) -> Component {
    translatable(&format!("commands.enchant.failed.{key}"), args.into_iter().map(Arg::Primitive).collect())
}

/// `EnchantCommand.enchant` on the main hand of the player `name`. The inner
/// error is the failure to show; the stack is unchanged then.
pub fn enchant_held(held: &mut ItemStack, enchantment: usize, level: i32, name: &str) -> Result<Result<(), Component>> {
    let fact = facts().enchantment_by_index(enchantment).context("unknown enchantment")?;
    if level > fact.max_level {
        return Ok(Err(failure("level", vec![Primitive::Int(level), Primitive::Int(fact.max_level)])));
    }
    if held.is_empty() {
        return Ok(Err(failure("itemless", vec![Primitive::Str(name.into())])));
    }
    let own = |error| anyhow!("the held stack: {error}");
    let present = enchant::item_enchantments(held, enchant::is_enchanted_book(held)).map_err(own)?;
    // An enchantment is not compatible with itself, so this never raises a level.
    let compatible = present.iter().all(|(name, _)| {
        facts().enchantment_id(name).is_some_and(|other| enchant::are_compatible(other, enchantment))
    });
    if !can_enchant(enchantment, held)? || !compatible {
        return Ok(Err(failure("incompatible", vec![Primitive::Str(item_names::item_name(held)?)])));
    }
    enchant::enchant(held, &fact.id, level).map_err(own)?;
    Ok(Ok(()))
}

/// `Enchantment.getFullname`.
pub fn full_name(enchantment: usize, level: i32) -> Result<Component> {
    let fact = facts().enchantment_by_index(enchantment).context("unknown enchantment")?;
    let curse = facts().tag(Kind::Enchantment, "minecraft:curse").is_some_and(|curses| curses.contains(&fact.id));
    let mut name = translatable(&format!("enchantment.{}", fact.id.replace(':', ".")), vec![]);
    name.style = Style { color: Some(TextColor::parse(if curse { "red" } else { "gray" })?), ..Style::default() };
    if level != 1 || fact.max_level != 1 {
        name.siblings = vec![Component::literal(" "), translatable(&format!("enchantment.level.{level}"), vec![])];
    }
    Ok(name)
}
/// Sent to the administrators as well. `target` is the display name.
pub fn success(enchantment: usize, level: i32, target: Component) -> Result<Component> {
    Ok(translatable("commands.enchant.success.single", vec![Arg::Component(full_name(enchantment, level)?), Arg::Component(target)]))
}

/// Vanilla permission-2 packet of a tree that holds only `/enchant`.
#[cfg(test)]
pub(crate) const VANILLA_TREE: &str = "0500010101010207656e6368616e74020103077461726765747306000601040b656e6368616e746d656e742d156d696e6563726166743a656e6368616e746d656e740600056c6576656c03010000000000";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{effect_command::syntax_failure, tree_packet::{encode_commands_packet, usable_tree}};
    use serde_json::{json, Value};

    fn stack(value: &Value) -> ItemStack {
        let text = value.as_str().unwrap();
        let bytes = (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap()).collect::<Vec<_>>();
        ItemStack::decode_exact(&bytes).unwrap()
    }

    #[test]
    fn held_stacks_and_failures_equal_the_original() {
        let vectors: Value = serde_json::from_str(include_str!("../../fixtures/anvil-result-vectors.json")).unwrap();
        let rows = vectors["enchant"].as_array().unwrap();
        assert!(rows.len() > 100);
        for row in rows {
            let before = stack(&row["stack"]);
            let mut held = before.clone();
            let enchantment = facts().enchantment_id(row["enchantment"].as_str().unwrap()).unwrap();
            let level = row["level"].as_i64().unwrap() as i32;
            match enchant_held(&mut held, enchantment, level, "Holder").unwrap() {
                Ok(()) => {
                    let expected = stack(&row["result"]);
                    assert!(held.count == expected.count && held.same_item_same_components(&expected).unwrap(), "{row}");
                    assert_eq!(full_name(enchantment, level).unwrap().to_json(), row["full_name"], "{row}");
                }
                Err(failure) => {
                    assert_eq!(failure.to_json(), row["error"], "{row}");
                    assert_eq!(held, before);
                }
            }
        }
    }

    #[test]
    fn grammar_defaults_to_level_one() {
        let action = |line: &str| parse(line, 2).unwrap();
        let sharpness = facts().enchantment_id("minecraft:sharpness").unwrap();
        assert_eq!(action("enchant Bob sharpness"), Action { target: "Bob".into(), enchantment: sharpness, level: 1 });
        assert_eq!(action("enchant Bob minecraft:sharpness 0").level, 0);
        for (line, cursor, component) in [
            ("enchant Bob", 11, json!({"translate":"command.unknown.command"})),
            ("enchant Bob nope", 16, json!({"translate":"argument.resource.not_found","with":["minecraft:nope","minecraft:enchantment"]})),
            ("enchant Bob mending -1", 20, json!({"translate":"argument.integer.low","with":[0,-1]})),
        ] {
            let Err(EnchantError::Syntax(error)) = parse(line, 2) else { panic!("{line}") };
            assert_eq!((error.cursor(), syntax_failure(&error).to_json()), (cursor, component), "{line}");
        }
        assert!(matches!(parse("enchant @s mending", 2), Err(EnchantError::UnsupportedTarget)));
        assert!(matches!(parse("enchant Bob mending", 1), Err(EnchantError::Syntax(_))));
    }

    #[test]
    fn command_tree_equals_the_original_packet() {
        let packet = |permission| {
            let dispatcher = dispatcher(&[]);
            let (tree, root) = usable_tree(dispatcher.tree(), dispatcher.root(), &source(permission));
            let bytes = encode_commands_packet(&tree, root).unwrap();
            bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
        };
        assert_eq!(packet(1), "01000000");
        assert_eq!(packet(2), VANILLA_TREE);
    }
}
