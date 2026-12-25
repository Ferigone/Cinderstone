// SPDX-License-Identifier: GPL-2.0-only
//! `/kill` and `/gamerule` in the live world.
use super::*;
use mc121_rust::{
    commands::{gamerule_command, kill_command::{self, KillError}},
    components::text::Component,
    world_rules::RuleValue,
};

impl Server {
    /// `Entity.kill` of one online player.
    pub(super) async fn execute_kill_command(&self, line: &str, source: Option<i32>, permission: u8) -> Result<()> {
        let target = match kill_command::parse(line, permission) {
            Ok(action) => action.target,
            Err(KillError::Syntax(error)) => return self.gamemode_failure(source, Component::literal(error.message())),
            Err(KillError::UnsupportedTarget) => {
                return self.gamemode_failure(source, Component::literal("The kill target must be one online player name"))
            }
        };
        let (now, border) = self.dig_context()?;
        let found = {
            let mut world = self.world.write().await;
            let mut players = self.players.write().map_err(|_| anyhow!("players poisoned"))?;
            let player = match &target {
                Some(name) => players.registry.get_by_name(name),
                None => source.and_then(|id| players.registry.get(id)),
            };
            // A body that has already vanished is no entity any more.
            let player = player.filter(|player| !player.removed).cloned();
            // Without a body there is nothing to hurt: the player is still
            // joining, or this world profile has no native bodies.
            if player.as_ref().is_some_and(|player| !players.native_body_ready.contains(&player.entity_id)) {
                drop(players);
                drop(world);
                return self.gamemode_failure(source, Component::literal("This player is still joining or cannot be killed in this world"));
            }
            match player {
                Some(player) => {
                    let name = Component::from_json(&main_scoreboard::decorated_name(&players.gameplay.scoreboard, &player.profile))?;
                    let source = main_player_damage::DamageSource::new("generic_kill")?;
                    players.hurt_registered_player(player.entity_id, source, f32::MAX, &self.entity_events);
                    self.process_deaths_locked(&mut world, &mut players, now, border);
                    Some(name)
                }
                None => None,
            }
        };
        match found {
            Some(name) => self.command_component_feedback(source, kill_command::success_single(name), true, false, Some(1)),
            None => {
                let key = if target.is_some() { "argument.entity.notfound.entity" } else { "permissions.requires.entity" };
                self.gamemode_failure(source, Component::from_json(&json!({"translate":key}))?)
            }
        }
    }

    pub(super) fn execute_gamerule_command(&self, line: &str, source: Option<i32>, permission: u8) -> Result<()> {
        let action = match gamerule_command::parse(line, permission) {
            Ok(action) => action,
            Err(error) => return self.gamemode_failure(source, Component::literal(error.message())),
        };
        let mut players = self.players.write().map_err(|_| anyhow!("players poisoned"))?;
        let Some(value) = action.value else {
            let value = players.world_context.rules.get(action.rule).with_context(|| format!("{} missing", action.rule))?;
            drop(players);
            return self.command_component_feedback(source, gamerule_command::query(action.rule, value), false, false, Some(value.command_result()));
        };
        players.world_context.rules.set(action.rule, value)?;
        // The callbacks that GameRules registers for a change.
        for player in players.registry.snapshot() {
            let id = player.entity_id;
            let packet = match (action.rule, value) {
                ("reducedDebugInfo", RuleValue::Boolean(on)) => main_player_damage::entity_event(id, if on { 22 } else { 23 }),
                ("doImmediateRespawn", RuleValue::Boolean(on)) => weather_packet(11, f32::from(u8::from(on))),
                ("doLimitedCrafting", RuleValue::Boolean(on)) => weather_packet(12, f32::from(u8::from(on))),
                _ => break,
            };
            let _ = self.entity_events.send(PlayerEvent::WorldAudience { recipients: Arc::new(vec![id]), packets: Arc::new(vec![packet]) });
        }
        if action.rule == "spawnChunkRadius" { self.set_default_spawn(&mut players, self.world_spawn()?)?; }
        drop(players);
        if let ("doDaylightCycle", RuleValue::Boolean(on)) = (action.rule, value) {
            self.clock.write().map_err(|_| anyhow!("world clock lock poisoned"))?.daylight_cycle = on;
        }
        println!("{}", json!({"event":"gamerule_command","source":source,"rule":action.rule,"result":value.command_result()}));
        self.command_component_feedback(source, gamerule_command::set(action.rule, value), true, false, Some(value.command_result()))
    }
}

#[cfg(test)]
mod tests {
    use crate::persistence_smoke::{received, scratch, test_server};

    #[tokio::test]
    async fn the_daylight_rule_stops_the_clock_without_a_time_packet() {
        let folder = scratch("daylight-rule");
        let server = test_server(&folder).await;
        let mut events = server.entity_events.subscribe();
        server.execute_gamerule_command("gamerule doDaylightCycle false", None, 4).unwrap();
        assert!(!server.clock.read().unwrap().daylight_cycle);
        assert!(received(&mut events).iter().all(|(_, packets)| packets.iter().all(|packet| packet.id != 0x64)));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
