//! The digging state of `ServerPlayerGameMode`.

use super::BlockPos;
use anyhow::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DigAction {
    Start,
    Stop,
    Abort,
}

/// What the state machine asks of the level, the player and the connection.
pub trait DigHost {
    /// `canInteractWithBlock(pos, 1.0)`.
    fn can_reach(&mut self, at: BlockPos) -> Result<bool>;
    /// First Y above the build height.
    fn max_build_height(&self) -> i32;
    /// `Level.mayInteract`: spawn protection and the world border.
    fn may_interact(&mut self, at: BlockPos) -> Result<bool>;
    fn is_creative(&self) -> bool;
    /// `Player.blockActionRestricted` for the player's game mode.
    fn action_restricted(&mut self, at: BlockPos) -> Result<bool>;
    fn block_state(&mut self, at: BlockPos) -> Result<u32>;
    /// `EnchantmentHelper.onHitBlock` and `BlockState.attack`.
    fn attack(&mut self, at: BlockPos, state: u32) -> Result<()>;
    fn destroy_progress(&mut self, at: BlockPos, state: u32) -> Result<f32>;
    /// `destroyBlock`; false when nothing was broken.
    fn destroy_block(&mut self, at: BlockPos) -> Result<bool>;
    /// Send the current state of a block to the digging player only.
    fn send_block(&mut self, at: BlockPos) -> Result<()>;
    /// `Level.destroyBlockProgress`: the crack stage other players see, -1 to remove it.
    fn show_progress(&mut self, at: BlockPos, stage: i32) -> Result<()>;
}

/// Digging state of one player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DigSession {
    ticks: i32,
    start_tick: i32,
    destroying: bool,
    at: BlockPos,
    /// The player released the block too early; the server clock finishes it.
    delayed: bool,
    delayed_at: BlockPos,
    delayed_start: i32,
    shown_stage: i32,
}

impl Default for DigSession {
    fn default() -> Self {
        Self {
            ticks: 0,
            start_tick: 0,
            destroying: false,
            at: (0, 0, 0),
            delayed: false,
            delayed_at: (0, 0, 0),
            delayed_start: 0,
            shown_stage: -1,
        }
    }
}

fn is_air(state: u32) -> Result<bool> {
    Ok(super::facts::block_facts(state)?.air)
}

impl DigSession {
    /// Position the player is digging at, until it is released, aborted or gone.
    pub fn digging_at(&self) -> Option<BlockPos> {
        self.destroying.then_some(self.at)
    }

    /// `ServerPlayerGameMode.tick`, once per level tick of the player.
    pub fn tick(&mut self, host: &mut impl DigHost) -> Result<()> {
        self.ticks = self.ticks.wrapping_add(1);
        if self.delayed {
            let at = self.delayed_at;
            let state = host.block_state(at)?;
            if is_air(state)? {
                self.delayed = false;
            } else if self.advance(host, state, at, self.delayed_start)? >= 1.0 {
                self.delayed = false;
                host.destroy_block(at)?;
            }
        } else if self.destroying {
            let state = host.block_state(self.at)?;
            if is_air(state)? {
                host.show_progress(self.at, -1)?;
                self.shown_stage = -1;
                self.destroying = false;
            } else {
                self.advance(host, state, self.at, self.start_tick)?;
            }
        }
        Ok(())
    }

    /// `incrementDestroyProgress`.
    fn advance(&mut self, host: &mut impl DigHost, state: u32, at: BlockPos, since: i32) -> Result<f32> {
        let progress = host.destroy_progress(at, state)? * self.elapsed(since);
        let stage = (progress * 10.0) as i32;
        if stage != self.shown_stage {
            host.show_progress(at, stage)?;
            self.shown_stage = stage;
        }
        Ok(progress)
    }

    fn elapsed(&self, since: i32) -> f32 {
        self.ticks.wrapping_sub(since).wrapping_add(1) as f32
    }

    /// `handleBlockBreakAction`. The caller acknowledges the sequence afterwards.
    pub fn handle(&mut self, host: &mut impl DigHost, at: BlockPos, action: DigAction) -> Result<()> {
        if !host.can_reach(at)? {
            return Ok(());
        }
        if at.1 >= host.max_build_height() {
            return host.send_block(at);
        }
        match action {
            DigAction::Start => self.start(host, at),
            DigAction::Stop => self.stop(host, at),
            DigAction::Abort => {
                self.destroying = false;
                if self.at != at {
                    host.show_progress(self.at, -1)?;
                }
                host.show_progress(at, -1)
            }
        }
    }

    fn start(&mut self, host: &mut impl DigHost, at: BlockPos) -> Result<()> {
        if !host.may_interact(at)? {
            return host.send_block(at);
        }
        if host.is_creative() {
            return destroy_or_correct(host, at);
        }
        if host.action_restricted(at)? {
            return host.send_block(at);
        }
        self.start_tick = self.ticks;
        let state = host.block_state(at)?;
        let mut progress = 1.0;
        if !is_air(state)? {
            host.attack(at, state)?;
            progress = host.destroy_progress(at, state)?;
            if progress >= 1.0 {
                return destroy_or_correct(host, at);
            }
        }
        if self.destroying {
            host.send_block(self.at)?;
        }
        self.destroying = true;
        self.at = at;
        let stage = (progress * 10.0) as i32;
        host.show_progress(at, stage)?;
        self.shown_stage = stage;
        Ok(())
    }

    fn stop(&mut self, host: &mut impl DigHost, at: BlockPos) -> Result<()> {
        if at != self.at {
            return Ok(());
        }
        let state = host.block_state(at)?;
        if is_air(state)? {
            return Ok(());
        }
        if host.destroy_progress(at, state)? * self.elapsed(self.start_tick) >= 0.7 {
            self.destroying = false;
            host.show_progress(at, -1)?;
            return destroy_or_correct(host, at);
        }
        if !self.delayed {
            self.destroying = false;
            self.delayed = true;
            self.delayed_at = at;
            self.delayed_start = self.start_tick;
        }
        Ok(())
    }
}

/// `destroyAndAck`.
fn destroy_or_correct(host: &mut impl DigHost, at: BlockPos) -> Result<()> {
    if host.destroy_block(at)? {
        Ok(())
    } else {
        host.send_block(at)
    }
}
