// SPDX-License-Identifier: GPL-2.0-only
//! One retained shared spawn for command mutation, admission, packets and saving.
use super::*;
use mc121_rust::{commands::{coordinates::CoordinateSource, setworldspawn_command::{self,WorldSpawn}},components::text::Component};
impl Server {
    pub(super) fn world_spawn(&self)->Result<WorldSpawn>{Ok(*self.world_spawn.read().map_err(|_|anyhow!("world spawn poisoned"))?)}
    pub(super) fn console_position(&self)->Result<Vec3>{let s=self.world_spawn()?;Ok(Vec3::new(f64::from(s.x),f64::from(s.y),f64::from(s.z)))}
    pub(super) fn spawn_packet(spawn:WorldSpawn)->Packet {
        Packet{id:0x56,payload:encoded(|w|{w.i64(pack_position(spawn.x,spawn.y,spawn.z)).f32(spawn.angle);})}
    }
    /// `ServerLevel.setDefaultSpawnPos`. Startup and a changed `spawnChunkRadius` call it
    /// with the present spawn, to place the ticket only.
    pub(super) fn set_default_spawn(&self,players:&mut LivePlayers,spawn:WorldSpawn)->Result<()> {
        let old=std::mem::replace(&mut *self.world_spawn.write().map_err(|_|anyhow!("world spawn poisoned"))?,spawn);
        if old!=spawn {
            let recipients=players.registry.snapshot().iter().map(|p|p.entity_id).collect::<Vec<_>>();
            let _=self.entity_events.send(PlayerEvent::WorldAudience{recipients:Arc::new(recipients),packets:Arc::new(vec![Self::spawn_packet(spawn)])});
        }
        let chunk=|spawn:WorldSpawn|(spawn.x.div_euclid(16),spawn.z.div_euclid(16));
        let radius=players.world_context.rules.spawn_chunk_radius();
        players.chunk_runtime.move_spawn_ticket(chunk(old),chunk(spawn),radius)
    }
    pub(super) fn execute_worldspawn_command(&self,line:&str,actor:Option<i32>,permission:u8)->Result<()> {
        let at={
            let p=self.players.read().map_err(|_|anyhow!("players poisoned"))?;
            let (position,rotation)=match actor {
                Some(id)=>{let p=p.registry.get(id).context("spawn command source absent")?.position;
                    (Vec3::new(p.x,p.y,p.z),(p.pitch,p.yaw))},
                None=>(self.console_position()?,(0.,0.)),
            };
            CoordinateSource{position,anchored_position:position,rotation}
        };
        match setworldspawn_command::execute(line,permission,at){
            Ok(spawn)=>{
                self.set_default_spawn(&mut *self.players.write().map_err(|_|anyhow!("players poisoned"))?,spawn)?;
                self.command_component_feedback(actor,spawn.feedback(),true,false,Some(1))
            },
            Err(error)=>self.command_component_feedback(actor,Component::from_json(&json!({"text":error.message(),"color":"red"}))?,false,true,None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc121_rust::world_interactions::{plan_edit, RuntimeInteractionWorld};
    use crate::persistence_smoke::{join, received, scratch, test_server};

    /// The chunks whose blocks tick, once the queued chunk work is done.
    async fn ticking(server: &Server, centre: (i32, i32)) -> usize {
        for _ in 0..100 {
            server.poll_chunk_runtime().await.unwrap();
            if !server.players.read().unwrap().chunk_runtime.manager.has_scheduler_work() { break; }
        }
        let players = server.players.read().unwrap();
        assert!(!players.chunk_runtime.manager.has_scheduler_work());
        (centre.0 - 40..=centre.0 + 40).flat_map(|x| (centre.1 - 40..=centre.1 + 40).map(move |z| (x, z)))
            .filter(|chunk| players.chunk_runtime.manager.current_block_ticking_chunk_ready(*chunk).unwrap()).count()
    }

    #[tokio::test]
    async fn the_spawn_chunks_follow_the_rule_and_the_spawn() {
        let folder = scratch("spawn-chunks");
        let server = test_server(&folder).await;
        join(&server, 1, "Watcher");
        let mut events = server.entity_events.subscribe();
        let spawn_packets = |events: &mut _| received(events).iter().flat_map(|(_, packets)| packets).filter(|p| p.id == 0x56).count();
        assert_eq!(ticking(&server, (0, 0)).await, 0);
        let spawn = server.world_spawn().unwrap();
        server.set_default_spawn(&mut server.players.write().unwrap(), spawn).unwrap();
        let side = |radius: usize| (2 * radius + 1).pow(2);
        // The default rule of 2 is a ticket of distance 3.
        assert_eq!(ticking(&server, (0, 0)).await, side(2));
        server.execute_gamerule_command("gamerule spawnChunkRadius 4", None, 4).unwrap();
        assert_eq!(ticking(&server, (0, 0)).await, side(4));
        assert_eq!(spawn_packets(&mut events), 0);
        server.execute_worldspawn_command("setworldspawn 1600 64 1600", None, 4).unwrap();
        assert_eq!((ticking(&server, (0, 0)).await, ticking(&server, (100, 100)).await), (0, side(4)));
        assert_eq!(spawn_packets(&mut events), 1);
        // The same spawn again tells nobody and keeps one ticket.
        server.execute_worldspawn_command("setworldspawn 1600 64 1600", None, 4).unwrap();
        assert_eq!(spawn_packets(&mut events), 0);
        server.execute_gamerule_command("gamerule spawnChunkRadius 0", None, 4).unwrap();
        assert_eq!(ticking(&server, (100, 100)).await, 0);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn the_largest_spawn_area_loads_within_one_poll() {
        let folder = scratch("spawn-chunks-large");
        let server = test_server(&folder).await;
        server.execute_gamerule_command("gamerule spawnChunkRadius 32", None, 4).unwrap();
        server.poll_chunk_runtime().await.unwrap();
        assert!(!server.players.read().unwrap().chunk_runtime.manager.has_scheduler_work());
        assert_eq!(ticking(&server, (0, 0)).await, 65 * 65);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn water_and_sand_move_at_the_spawn_without_a_player() {
        let folder = scratch("spawn-chunks-ticks");
        let server = test_server(&folder).await;
        let spawn = server.world_spawn().unwrap();
        server.set_default_spawn(&mut server.players.write().unwrap(), spawn).unwrap();
        server.poll_chunk_runtime().await.unwrap();
        let [water, sand] = ["water", "sand"].map(|name| placement::block_named(&format!("minecraft:{name}")).unwrap());
        // Beside the outermost ticking chunk, whose surroundings are not loaded.
        let edge = (28, 64, 8);
        let (_, border) = server.dig_context().unwrap();
        {
            let mut world = server.world.write().await;
            let mut players = server.players.write().unwrap();
            for (at, state) in [(edge, water), ((3, 66, 3), sand)] {
                let plan = {
                    let mut query = RuntimeInteractionWorld::new(&mut world, world::MIN_Y, world::MAX_Y + 1, border, |_, _| Ok(true)).unwrap();
                    plan_edit(at, state, 3, &mut query).unwrap()
                };
                server.commit_world_interaction(&mut world, &mut players, -1, plan).unwrap();
            }
        }
        for _ in 0..20 {
            server.clock.write().unwrap().advance();
            server.poll_chunk_runtime().await.unwrap();
            server.tick_players().unwrap();
            server.drain_world_interaction_phase().await.unwrap();
            server.tick_block_world().await.unwrap();
            server.tick_fluid_world().await.unwrap();
            server.tick_random_block_world().await.unwrap();
            server.drain_world_interaction_phase().await.unwrap();
            server.tick_item_world().await.unwrap();
        }
        let mut world = server.world.write().await;
        for x in [edge.0 - 3, edge.0 + 3] { assert_ne!(world.block(x, 64, 8).unwrap(), 0); }
        assert_eq!((world.block(3, 66, 3).unwrap(), world.block(3, 64, 3).unwrap()), (0, sand));
        drop(world);
        server.save().await.unwrap();
        std::fs::remove_dir_all(folder).unwrap();
    }
}
