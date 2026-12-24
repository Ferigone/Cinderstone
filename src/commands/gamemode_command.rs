// SPDX-License-Identifier: GPL-2.0-only
//! `GameModeCommand` grammar and feedback; the host owns the mode change.
use super::{
    arguments::{ArgumentNetworkInfo, ArgumentType, ArgumentValue},
    dispatcher::{ArgumentBuilder, CommandContext, CommandDispatcher},
    exception::{CommandArg, CommandMessage, CommandSyntaxException},
    msg_command::OnlinePlayerArgument,
    string_reader::StringReader,
    suggestion::{SuggestionError, Suggestions, SuggestionsBuilder},
};
use crate::components::text::{Arg, Component, Contents};
use std::{cell::RefCell, rc::Rc};

/// `GameType.getName` in ID order.
pub const GAME_MODES: [&str; 4] = ["survival", "creative", "adventure", "spectator"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    /// `GameType.getId`.
    pub gamemode: i32,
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

struct GameModeArgument;
impl ArgumentType for GameModeArgument {
    type Value = String;
    fn network_info(&self) -> Option<ArgumentNetworkInfo> {
        Some(ArgumentNetworkInfo { registry_id: 41, template: vec![] })
    }
    fn parse(&self, reader: &mut StringReader) -> Result<String, CommandSyntaxException> {
        let name = reader.read_unquoted_string();
        if GAME_MODES.contains(&name.as_str()) {
            return Ok(name);
        }
        Err(CommandSyntaxException::with_context(
            CommandMessage::new("argument.gamemode.invalid", vec![CommandArg::String(name)]),
            reader.units(),
            reader.cursor(),
        ))
    }
    fn list_suggestions<S>(
        &self,
        _: &CommandContext<S>,
        builder: &mut SuggestionsBuilder,
    ) -> Result<Suggestions, CommandSyntaxException> {
        let remaining = builder.remaining_lower_case();
        for name in GAME_MODES.iter().filter(|name| name.starts_with(&remaining)) {
            builder.suggest(name);
        }
        Ok(builder.build())
    }
}

fn record(context: &CommandContext<Source>) -> Result<i32, CommandSyntaxException> {
    let Some(ArgumentValue::String(mode)) = context.argument("gamemode") else {
        unreachable!("registered game mode")
    };
    let gamemode = GAME_MODES.iter().position(|name| name == mode).expect("parsed game mode") as i32;
    let target = match context.argument("target") {
        Some(ArgumentValue::String(name)) => Some(name.clone()),
        _ => None,
    };
    *context.source().action.borrow_mut() = Some(Action { gamemode, target });
    Ok(1)
}
fn dispatcher(names: &[String]) -> CommandDispatcher<Source> {
    let mut dispatcher = CommandDispatcher::new();
    dispatcher.register(
        ArgumentBuilder::literal("gamemode")
            .requires(Rc::new(|source: &Source| source.permission >= 2))
            .then(
                ArgumentBuilder::argument("gamemode", Rc::new(GameModeArgument))
                    .executes(Rc::new(record))
                    .then(
                        ArgumentBuilder::argument(
                            "target",
                            Rc::new(OnlinePlayerArgument { names: names.to_vec() }),
                        )
                        .executes(Rc::new(record)),
                    ),
            ),
    );
    dispatcher
}

/// Targets that need an entity resolver.
pub(super) fn is_selector_or_uuid(name: &str) -> bool {
    name.starts_with('@')
        || (name.len() == 36 && [8, 13, 18, 23].iter().all(|&i| name.as_bytes()[i] == b'-'))
}

#[derive(Debug)]
pub enum GameModeError {
    Syntax(CommandSyntaxException),
    /// A selector or a UUID, which has no target resolver yet.
    UnsupportedTarget,
}
pub fn parse(input: &str, permission: u8) -> Result<Action, GameModeError> {
    let source = source(permission);
    dispatcher(&[]).execute_str(input, &source).map_err(GameModeError::Syntax)?;
    let action = source.action.borrow_mut().take().expect("executed gamemode");
    if action.target.as_deref().is_some_and(is_selector_or_uuid) {
        return Err(GameModeError::UnsupportedTarget);
    }
    Ok(action)
}
pub fn suggestions(input: &str, permission: u8, names: &[String]) -> Result<Suggestions, SuggestionError> {
    let dispatcher = dispatcher(names);
    dispatcher.completion_suggestions_at_end(&dispatcher.parse(input, &source(permission)))
}

fn translatable(key: &str, args: Vec<Component>) -> Component {
    Component {
        contents: Contents::Translatable {
            key: key.into(),
            fallback: None,
            args: args.into_iter().map(Arg::Component).collect(),
        },
        siblings: vec![],
        style: Default::default(),
    }
}
fn mode_name(gamemode: i32) -> Component {
    translatable(&format!("gameMode.{}", GAME_MODES[gamemode as usize]), vec![])
}
pub fn success_self(gamemode: i32) -> Component {
    translatable("commands.gamemode.success.self", vec![mode_name(gamemode)])
}
pub fn success_other(target: Component, gamemode: i32) -> Component {
    translatable("commands.gamemode.success.other", vec![target, mode_name(gamemode)])
}
/// The message the changed player gets when somebody else changed the mode.
pub fn changed(gamemode: i32) -> Component {
    translatable("gameMode.changed", vec![mode_name(gamemode)])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grammar_targets_permission_and_errors() {
        assert_eq!(parse("gamemode survival", 2).unwrap(), Action { gamemode: 0, target: None });
        assert_eq!(
            parse("gamemode spectator Ann", 2).unwrap(),
            Action { gamemode: 3, target: Some("Ann".into()) }
        );
        let syntax = |input, permission| match parse(input, permission) {
            Err(GameModeError::Syntax(error)) => (error.raw_message().key, error.message()),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            syntax("gamemode Creative", 2),
            ("argument.gamemode.invalid", "Unknown game mode: Creative at position 17: ...e Creative<--[HERE]".into())
        );
        assert_eq!(syntax("gamemode creative", 1).0, "command.unknown.command");
        assert_eq!(syntax("gamemode", 2).0, "command.unknown.command");
        for target in ["@a", "00000000-0000-0000-0000-000000000000"] {
            assert!(matches!(parse(&format!("gamemode creative {target}"), 2), Err(GameModeError::UnsupportedTarget)));
        }
    }
    #[test]
    fn suggestions_name_modes_and_players() {
        let texts = |input| {
            suggestions(input, 2, &["Ann".into(), "Bob".into()])
                .unwrap()
                .list()
                .iter()
                .map(|s| s.text().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(texts("gamemode "), ["adventure", "creative", "spectator", "survival"]);
        assert_eq!(texts("gamemode s"), ["spectator", "survival"]);
        assert_eq!(texts("gamemode creative b"), ["Bob"]);
    }
}
