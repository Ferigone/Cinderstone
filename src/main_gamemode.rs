// SPDX-License-Identifier: GPL-2.0-only
//! The player's game mode: `server.properties`, admission and `/gamemode`.
use super::*;
use mc121_rust::{
    commands::gamemode_command::{self, GameModeError, GAME_MODES},
    components::text::{Component, Contents, Style, TextColor},
};

/// `gamemode`, `force-gamemode`, `allow-flight` and `pvp`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GameModeSettings {
    pub default_mode: i32,
    pub force: bool,
    pub allow_flight: bool,
    pub pvp: bool,
}
impl Default for GameModeSettings {
    fn default() -> Self {
        Self { default_mode: 0, force: false, allow_flight: false, pvp: true }
    }
}
impl GameModeSettings {
    pub(super) fn load(value: impl Fn(&str) -> Result<Option<String>>) -> Result<Self> {
        let flag = |key: &str| -> Result<bool> {
            Ok(value(key)?.is_some_and(|text| text.eq_ignore_ascii_case("true")))
        };
        let default_mode = match value("gamemode")? {
            // Settings.dispatchNumberOrString: ByIdMap and GameType.byName
            // both answer survival for a value they do not know.
            Some(text) => match text.parse::<i32>() {
                Ok(id) if (0..=3).contains(&id) => id,
                Ok(_) => 0,
                Err(_) => GAME_MODES.iter().position(|name| *name == text).unwrap_or(0) as i32,
            },
            None => Self::default().default_mode,
        };
        ensure!(default_mode != 3, "gamemode=spectator is not supported: spectators have no movement owner yet");
        let pvp = value("pvp")?.map_or(true, |text| text.eq_ignore_ascii_case("true"));
        Ok(Self { default_mode, force: flag("force-gamemode")?, allow_flight: flag("allow-flight")?, pvp })
    }
    /// `ServerPlayer.calculateGameModeForNewPlayer`.
    pub(super) fn admission_mode(&self, saved: Option<i32>) -> i32 {
        saved.filter(|_| !self.force).unwrap_or(self.default_mode)
    }
}

/// `ClientboundPlayerAbilitiesPacket`.
pub(super) fn abilities_packet(abilities: &mc121_rust::player_data::AbilitiesData) -> Packet {
    let flags = u8::from(abilities.invulnerable)
        | (u8::from(abilities.flying) << 1)
        | (u8::from(abilities.may_fly) << 2)
        | (u8::from(abilities.instant_build) << 3);
    Packet {
        id: 0x38,
        payload: encoded(|w| {
            w.u8(flags).f32(abilities.flying_speed).f32(abilities.walking_speed);
        }),
    }
}

impl LivePlayers {
    /// `ServerPlayer.setGameMode`. Returns whether the mode changed.
    pub(super) fn set_player_game_mode(
        &mut self,
        id: i32,
        gamemode: i32,
        events: &broadcast::Sender<PlayerEvent>,
    ) -> Result<bool> {
        ensure!((0..=2).contains(&gamemode), "game mode without a native player profile");
        let player = self.registry.get(id).context("game-mode player missing")?;
        if player.gamemode == gamemode {
            return Ok(false);
        }
        let uuid = player.profile.uuid;
        let abilities = &mut self
            .player_lifecycle
            .get_mut(&uuid)
            .context("game-mode lifecycle missing")?
            .abilities;
        abilities.apply_game_mode(gamemode);
        let abilities = abilities.clone();
        if !abilities.flying {
            self.flying.remove(&id);
            if self.player_motion_runtime.contains(id) {
                self.player_motion_runtime.set_flying(id, false)?;
            }
        }
        if let Some(entry) = self.player_motion_runtime.players.get_mut(&id).filter(|_| gamemode == 1) {
            entry.motion.impulse = Default::default();
        }
        let event = self.registry.set_gamemode(id, gamemode)?.context("game mode changed without its event")?;
        let send = |packets: Vec<Packet>| {
            let _ = events.send(PlayerEvent::WorldAudience {
                recipients: Arc::new(vec![id]),
                packets: Arc::new(packets),
            });
        };
        send(vec![abilities_packet(&abilities)]);
        self.publish(event, events);
        let change = Packet { id: 0x22, payload: encoded(|w| { w.u8(3).f32(gamemode as f32); }) };
        send(vec![change, abilities_packet(&abilities)]);
        Ok(true)
    }
}

impl Server {
    pub(super) fn current_game_mode(&self, id: i32) -> Result<i32> {
        let players = self.players.read().map_err(|_| anyhow!("player registry lock poisoned"))?;
        Ok(players.registry.get(id).context("absent player game mode")?.gamemode)
    }
    pub(super) fn gamemode_failure(&self, source: Option<i32>, cause: Component) -> Result<()> {
        self.command_component_feedback(
            source,
            Component {
                contents: Contents::Text(String::new()),
                siblings: vec![cause],
                style: Style { color: Some(TextColor::parse("red")?), ..Style::default() },
            },
            false,
            true,
            None,
        )
    }
    pub(super) fn execute_gamemode_command(&self, line: &str, source: Option<i32>, permission: u8) -> Result<()> {
        let action = match gamemode_command::parse(line, permission) {
            Ok(action) => action,
            Err(GameModeError::Syntax(error)) => {
                return self.gamemode_failure(source, Component::literal(error.message()))
            }
            Err(GameModeError::UnsupportedTarget) => {
                return self.gamemode_failure(source, Component::literal("The game mode target must be one online player name"))
            }
        };
        let translated = |key: &str| Component::from_json(&json!({"translate":key}));
        if action.gamemode == 3 {
            return self.gamemode_failure(source, Component::literal("Spectator mode is not supported by this server yet"));
        }
        let mut players = self.players.write().map_err(|_| anyhow!("players poisoned"))?;
        let target = match &action.target {
            Some(name) => players.registry.get_by_name(name),
            None => source.and_then(|id| players.registry.get(id)),
        };
        let Some(target) = target.cloned() else {
            drop(players);
            let key = if action.target.is_some() { "argument.entity.notfound.player" } else { "permissions.requires.player" };
            return self.gamemode_failure(source, translated(key)?);
        };
        let id = target.entity_id;
        if !players.player_motion_runtime.contains(id) {
            drop(players);
            return self.gamemode_failure(source, Component::literal("The game mode cannot change in this world profile"));
        }
        let display = Component::from_json(&main_scoreboard::decorated_name(&players.gameplay.scoreboard, &target.profile))?;
        let changed = players.set_player_game_mode(id, action.gamemode, &self.entity_events)?;
        let notify = changed
            && source != Some(id)
            && players.chat.accepts_system_messages(id)
            && players.world_context.rules.boolean("sendCommandFeedback").context("missing feedback rule")?;
        if notify {
            let message = gamemode_command::changed(action.gamemode).to_network_nbt()?;
            let _ = self.entity_events.send(PlayerEvent::WorldAudience {
                recipients: Arc::new(vec![id]),
                packets: Arc::new(vec![Packet { id: 0x6c, payload: encoded(|w| { w.raw(&message).bool(false); }) }]),
            });
        }
        drop(players);
        println!("{}", json!({"event":"gamemode_command","source":source,"target":id,"gamemode":action.gamemode,"result":i32::from(changed)}));
        if !changed {
            return Ok(());
        }
        let feedback = if source == Some(id) {
            gamemode_command::success_self(action.gamemode)
        } else {
            gamemode_command::success_other(display, action.gamemode)
        };
        self.command_component_feedback(source, feedback, true, false, Some(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn properties_select_the_admission_mode() -> Result<()> {
        let load = |text: &str| {
            GameModeSettings::load(|key| main_administration::property_value_from_bytes(text.as_bytes(), key))
        };
        assert_eq!(load("")?, GameModeSettings::default());
        assert_eq!(load("")?.admission_mode(None), 0);
        assert!(load("")?.pvp && !load("pvp=false")?.pvp);
        for (text, mode) in [("gamemode=survival", 0), ("gamemode=2", 2), ("gamemode=7", 0), ("gamemode=Creative", 0), ("gamemode=creative", 1)] {
            assert_eq!(load(text)?.default_mode, mode, "{text}");
        }
        assert!(load("gamemode=spectator").is_err());
        let forced = load("gamemode=survival\nforce-gamemode=TRUE\nallow-flight=true")?;
        assert!(forced.allow_flight);
        assert_eq!((forced.admission_mode(None), forced.admission_mode(Some(1))), (0, 0));
        let free = load("gamemode=survival")?;
        assert_eq!((free.admission_mode(None), free.admission_mode(Some(1))), (0, 1));
        Ok(())
    }
}
