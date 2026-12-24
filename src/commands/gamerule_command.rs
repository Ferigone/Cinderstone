// SPDX-License-Identifier: GPL-2.0-only
//! `GameRuleCommand` grammar and feedback; the host owns the rules and their change callbacks.
//! The command result is `RuleValue::command_result`.
use super::{
    arguments::{ArgumentValue, BoolArgumentType, IntegerArgumentType},
    dispatcher::{ArgumentBuilder, CommandContext, CommandDispatcher},
    exception::CommandSyntaxException,
    suggestion::{SuggestionError, Suggestions},
};
use crate::{
    components::text::{Arg, Component, Contents, Primitive},
    world_rules::{RuleValue, WorldRules},
};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Action {
    pub rule: &'static str,
    /// `None` asks for the current value.
    pub value: Option<RuleValue>,
}
#[derive(Clone)]
struct Source {
    permission: u8,
    action: Rc<RefCell<Option<Action>>>,
}
fn source(permission: u8) -> Source {
    Source { permission, action: Rc::new(RefCell::new(None)) }
}

/// The bounds of a rule's `IntegerArgumentType`.
pub fn integer_range(rule: &str) -> (i32, i32) {
    match rule {
        "spawnChunkRadius" => (0, 32),
        _ => (i32::MIN, i32::MAX),
    }
}

fn dispatcher() -> CommandDispatcher<Source> {
    let mut root = ArgumentBuilder::literal("gamerule")
        .requires(Rc::new(|source: &Source| source.permission >= 2));
    for (rule, default) in WorldRules::default().iter() {
        let record = Rc::new(move |context: &CommandContext<Source>| {
            let value = match context.argument("value") {
                Some(ArgumentValue::Bool(value)) => Some(RuleValue::Boolean(*value)),
                Some(ArgumentValue::Integer(value)) => Some(RuleValue::Integer(*value)),
                _ => None,
            };
            *context.source().action.borrow_mut() = Some(Action { rule, value });
            Ok(1)
        });
        let value = match default {
            RuleValue::Boolean(_) => ArgumentBuilder::argument("value", Rc::new(BoolArgumentType)),
            RuleValue::Integer(_) => {
                let (minimum, maximum) = integer_range(rule);
                ArgumentBuilder::argument("value", Rc::new(IntegerArgumentType::new(minimum, maximum)))
            }
        };
        root = root.then(ArgumentBuilder::literal(rule).executes(record.clone()).then(value.executes(record)));
    }
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register(root);
    dispatcher
}

pub fn parse(input: &str, permission: u8) -> Result<Action, CommandSyntaxException> {
    let source = source(permission);
    dispatcher().execute_str(input, &source)?;
    let action = source.action.borrow_mut().take().expect("executed gamerule");
    Ok(action)
}
pub fn suggestions(input: &str, permission: u8) -> Result<Suggestions, SuggestionError> {
    let dispatcher = dispatcher();
    dispatcher.completion_suggestions_at_end(&dispatcher.parse(input, &source(permission)))
}

fn feedback(key: &str, rule: &str, value: RuleValue) -> Component {
    let args = [rule.to_owned(), value.serialize()];
    Component {
        contents: Contents::Translatable {
            key: key.into(),
            fallback: None,
            args: args.into_iter().map(|arg| Arg::Primitive(Primitive::Str(arg))).collect(),
        },
        siblings: vec![],
        style: Default::default(),
    }
}
/// Sent to the source only.
pub fn query(rule: &str, value: RuleValue) -> Component {
    feedback("commands.gamerule.query", rule, value)
}
/// Sent to the source and the other administrators.
pub fn set(rule: &str, value: RuleValue) -> Component {
    feedback("commands.gamerule.set", rule, value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(input: &str, permission: u8) -> (&'static str, String) {
        let error = parse(input, permission).unwrap_err();
        (error.raw_message().key, error.message())
    }

    #[test]
    fn every_rule_can_be_queried_and_set() {
        let mut rules = WorldRules::default();
        assert_eq!(rules.iter().count(), 51);
        for (rule, default) in WorldRules::default().iter() {
            assert_eq!(parse(&format!("gamerule {rule}"), 2).unwrap(), Action { rule, value: None });
            let value = match default {
                RuleValue::Boolean(value) => RuleValue::Boolean(!value),
                RuleValue::Integer(value) => RuleValue::Integer(value + 1),
            };
            let action = parse(&format!("gamerule {rule} {}", value.serialize()), 2).unwrap();
            assert_eq!(action, Action { rule, value: Some(value) });
            rules.set(action.rule, value).unwrap();
            assert_eq!(rules.get(rule), Some(value));
        }
    }
    #[test]
    fn values_ranges_permission_and_errors() {
        let value = |input| parse(input, 2).unwrap().value;
        assert_eq!(value("gamerule randomTickSpeed -5"), Some(RuleValue::Integer(-5)));
        assert_eq!(value("gamerule spawnRadius 2147483647"), Some(RuleValue::Integer(i32::MAX)));
        assert_eq!(value("gamerule spawnChunkRadius 0"), Some(RuleValue::Integer(0)));
        assert_eq!(value("gamerule spawnChunkRadius 32"), Some(RuleValue::Integer(32)));
        assert_eq!(error("gamerule spawnChunkRadius -1", 2).0, "argument.integer.low");
        assert_eq!(
            error("gamerule spawnChunkRadius 33", 2),
            ("argument.integer.big", "Integer must not be more than 32, found 33 at position 26: ...unkRadius <--[HERE]".into())
        );
        assert_eq!(error("gamerule spawnRadius 2147483648", 2).0, "parsing.int.invalid");
        assert_eq!(error("gamerule keepInventory 1", 2).0, "parsing.bool.invalid");
        assert_eq!(error("gamerule keepInventory TRUE", 2).0, "parsing.bool.invalid");
        assert_eq!(error("gamerule keepinventory", 2).0, "command.unknown.argument");
        assert_eq!(error("gamerule", 2).0, "command.unknown.command");
        assert_eq!(error("gamerule keepInventory", 1).0, "command.unknown.command");
    }
    #[test]
    fn suggestions_name_rules_and_booleans() {
        let texts = |input| {
            suggestions(input, 2).unwrap().list().iter().map(|s| s.text().to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(texts("gamerule ").len(), 51);
        assert_eq!(texts("gamerule spawn"), ["spawnChunkRadius", "spawnRadius"]);
        assert_eq!(texts("gamerule keepi"), ["keepInventory"]);
        assert_eq!(texts("gamerule keepInventory "), ["false", "true"]);
        assert_eq!(texts("gamerule keepInventory t"), ["true"]);
        assert!(texts("gamerule spawnRadius ").is_empty());
        assert!(suggestions("gamerule ", 1).unwrap().is_empty());
    }
    #[test]
    fn feedback_and_results() {
        let json = |component: Component| component.to_json();
        assert_eq!(
            json(query("keepInventory", RuleValue::Boolean(false))),
            serde_json::json!({"translate":"commands.gamerule.query","with":["keepInventory","false"]})
        );
        assert_eq!(
            json(set("spawnRadius", RuleValue::Integer(12))),
            serde_json::json!({"translate":"commands.gamerule.set","with":["spawnRadius","12"]})
        );
        assert_eq!(
            [RuleValue::Boolean(true), RuleValue::Boolean(false), RuleValue::Integer(-7)].map(RuleValue::command_result),
            [1, 0, -7]
        );
    }
}
