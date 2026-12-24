// SPDX-License-Identifier: GPL-2.0-only
//! `KillCommand` grammar and feedback; the host owns the death.
use super::{
    arguments::ArgumentValue,
    dispatcher::{ArgumentBuilder, CommandContext, CommandDispatcher},
    exception::CommandSyntaxException,
    gamemode_command::is_selector_or_uuid,
    msg_command::OnlinePlayerArgument,
    suggestion::{SuggestionError, Suggestions},
};
use crate::components::text::{Arg, Component, Contents};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    /// `None` is the executing player.
    pub target: Option<String>,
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
    let target = match context.argument("targets") {
        Some(ArgumentValue::String(name)) => Some(name.clone()),
        _ => None,
    };
    *context.source().action.borrow_mut() = Some(Action { target });
    Ok(1)
}
fn dispatcher(names: &[String]) -> CommandDispatcher<Source> {
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register(
        ArgumentBuilder::literal("kill")
            .requires(Rc::new(|source: &Source| source.permission >= 2))
            .executes(Rc::new(record))
            .then(
                ArgumentBuilder::argument("targets", Rc::new(OnlinePlayerArgument { names: names.to_vec() }))
                    .executes(Rc::new(record)),
            ),
    );
    dispatcher
}

#[derive(Debug)]
pub enum KillError {
    Syntax(CommandSyntaxException),
    /// A selector or a UUID, which has no target resolver yet.
    UnsupportedTarget,
}
pub fn parse(input: &str, permission: u8) -> Result<Action, KillError> {
    let source = source(permission);
    dispatcher(&[]).execute_str(input, &source).map_err(KillError::Syntax)?;
    let action = source.action.borrow_mut().take().expect("executed kill");
    if action.target.as_deref().is_some_and(is_selector_or_uuid) {
        return Err(KillError::UnsupportedTarget);
    }
    Ok(action)
}
pub fn suggestions(input: &str, permission: u8, names: &[String]) -> Result<Suggestions, SuggestionError> {
    let dispatcher = dispatcher(names);
    dispatcher.completion_suggestions_at_end(&dispatcher.parse(input, &source(permission)))
}

/// The feedback for one victim, given its display name. The command result is 1.
pub fn success_single(victim: Component) -> Component {
    Component {
        contents: Contents::Translatable {
            key: "commands.kill.success.single".into(),
            fallback: None,
            args: vec![Arg::Component(victim)],
        },
        siblings: vec![],
        style: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grammar_targets_permission_and_errors() {
        assert_eq!(parse("kill", 2).unwrap(), Action { target: None });
        assert_eq!(parse("kill Ann", 4).unwrap(), Action { target: Some("Ann".into()) });
        let key = |input, permission| match parse(input, permission) {
            Err(KillError::Syntax(error)) => error.raw_message().key,
            other => panic!("{other:?}"),
        };
        assert_eq!(key("kill", 1), "command.unknown.command");
        assert_eq!(key("kill Ann Bob", 2), "command.unknown.argument");
        for target in ["@e", "@s", "00000000-0000-0000-0000-000000000000"] {
            assert!(matches!(parse(&format!("kill {target}"), 2), Err(KillError::UnsupportedTarget)));
        }
    }
    #[test]
    fn suggestions_name_players() {
        let texts = |input, permission| {
            suggestions(input, permission, &["Ann".into(), "Bob".into()])
                .unwrap()
                .list()
                .iter()
                .map(|s| s.text().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(texts("kill ", 2), ["Ann", "Bob"]);
        assert_eq!(texts("kill b", 2), ["Bob"]);
        assert!(texts("kill ", 1).is_empty());
    }
    #[test]
    fn feedback_carries_the_display_name() {
        assert_eq!(
            success_single(Component::literal("Ann")).to_json(),
            serde_json::json!({"translate":"commands.kill.success.single","with":["Ann"]})
        );
    }
}
