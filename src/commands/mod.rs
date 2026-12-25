//! Command system, stages 1-4: the reader, syntax exceptions, primitive argument types and
//! the `CommandDispatcher` (tree, parse, execute, usage strings, completion suggestions) of
//! Mojang's Brigadier 1.2.9 with the dedicated server's built-in exception messages.
//!
//! This is `commands_data.1` partial work (WP-E3, issue #24). Nothing here is wired to
//! Main except bounded `/time`, `/weather`, `/seed`, `/difficulty` and `/list` paths: remaining argument types, selectors and the command catalog are later stages, and
//! the existing bounded administration commands keep their own parser.
//!
//! Brigadier is MIT-licensed (`licenses/brigadier-MIT.txt`). See
//! `docs/reference/commands-brigadier.md` for the source identity and evidence.

pub mod arguments;
pub mod stop_command;
pub mod banlist_command;
pub mod coordinates;
pub mod difficulty_command;
pub mod worldborder_command;
pub mod dispatcher;
pub mod exception;
pub mod java_text;
pub mod idle_command;
pub mod enchant_command;
pub mod list_command;
pub mod operation;
pub mod pardon_ip_command;
pub mod ranges;
pub mod seed_command;
pub mod setworldspawn_command;
pub mod trigger_command;
pub mod save_all_command;
pub mod simple_arguments;
pub mod string_reader;
pub mod suggestion;
pub mod time_command;
pub mod weather_command;
pub mod tree_packet;

pub use arguments::{
    ArgumentType, ArgumentValue, ErasedArgumentType, BoolArgumentType, DoubleArgumentType, FloatArgumentType, IntegerArgumentType,
    LongArgumentType, StringArgumentType, StringType,
};
pub use coordinates::{
    BlockPosArgumentType, ColumnPosArgumentType, CoordinateSource, Coordinates, LocalCoordinates, Vec2ArgumentType,
    Vec3ArgumentType, WorldCoordinate, WorldCoordinates,
};
pub use dispatcher::{ArgumentBuilder, CommandContext, CommandDispatcher, ParseResults};
pub use exception::{CommandArg, CommandMessage, CommandSyntaxException};
pub use string_reader::StringReader;
pub use operation::{OperationArgumentType, ScoreOperation};
pub use ranges::{FloatRangeArgumentType, IntRangeArgumentType, MinMaxDoubles, MinMaxInts};
pub use simple_arguments::{
    AngleArgumentType, EntityAnchor, EntityAnchorArgumentType, JavaUuid, SingleAngle, Swizzle, SwizzleArgumentType,
    TimeArgumentType, UuidArgumentType,
};
pub use suggestion::{Suggestion, SuggestionError, SuggestionProvider, Suggestions, SuggestionsBuilder};
pub use tree_packet::{encode_commands_packet, usable_tree, CommandTreePacketError};

#[cfg(test)]
mod dispatcher_tests;
#[cfg(test)]
mod mc_arguments_tests;
#[cfg(test)]
mod suggestion_tests;
#[cfg(test)]
mod tree_packet_tests;
#[cfg(test)]
mod tests;

pub mod say_command;

pub mod msg_command;

pub mod recipe_command;

pub mod attribute_command;
pub mod effect_command;
pub mod experience_command;
pub mod gamemode_command;
pub mod gamerule_command;
pub mod kill_command;

pub mod tellraw_command;

pub mod title_command;
