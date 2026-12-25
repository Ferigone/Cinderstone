// SPDX-License-Identifier: GPL-2.0-only
// A scratch server on a loopback port and a protocol client that keeps the state
// the survival flows check. Every world lives in its own new temporary folder.
import mc from 'minecraft-protocol';
import minecraftData from 'minecraft-data';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createHash} from 'node:crypto';
import {mkdtemp, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import path from 'node:path';

export const md = minecraftData('1.21');
export const pause = ms => new Promise(r => setTimeout(r, ms));
export function uuid(name) {
  const b = createHash('md5').update('OfflinePlayer:' + name).digest();
  b[6] = (b[6] & 15) | 48; b[8] = (b[8] & 63) | 128;
  return b.toString('hex').replace(/^(.{8})(.{4})(.{4})(.{4})/, '$1-$2-$3-$4-');
}

export async function scratchServer({binary, port, operator, properties}) {
  binary = path.resolve(binary);
  const folder = await mkdtemp(path.join(tmpdir(), 'survival-')), world = path.join(folder, 'world.json');
  await writeFile(path.join(folder, 'ops.json'), JSON.stringify([{uuid: uuid(operator), name: operator, level: 2, bypassesPlayerLimit: false}]));
  const configure = text => writeFile(path.join(folder, 'server.properties'), text);
  await configure(properties);
  let server, log = '';
  const until = async (test, label, timeout = 30000) => {
    const end = Date.now() + timeout;
    for (let value; !(value = test());) {
      if (server.exitCode !== null) throw Error(`server exited: ${label} ${log.slice(-1500)}`);
      if (Date.now() > end) throw Error('timeout: ' + label);
      await pause(10);
    }
  };
  async function start() {
    log = '';
    server = spawn(binary, ['--allow-offline', '--bind', '127.0.0.1', '--port', String(port), '--world', world,
      '--server-directory', folder, '--view-distance', '2'], {stdio: ['pipe', 'pipe', 'pipe']});
    server.stdout.on('data', b => log += b); server.stderr.on('data', b => log += b);
    await until(() => log.includes('"event":"listening"'), 'startup', 60000);
  }
  async function stop() {
    const s = server; s.kill('SIGTERM');
    const end = Date.now() + 30000;
    while (s.exitCode === null && Date.now() < end) await pause(20);
    assert.equal(s.exitCode, 0, log.slice(-1500));
  }
  const item = i => i?.itemCount ? {name: md.items[i.itemId].name, count: i.itemCount, damage: i.components?.find(c => c.type === 'damage')?.data ?? 0} : null;
  async function join(username) {
    const client = mc.createClient({host: '127.0.0.1', port, username, auth: 'offline', version: '1.21', hideErrors: true});
    const p = {client, inv: {}, blocks: new Map(), entities: new Map(), flags: new Map(), digs: [], cracks: [], events: [], order: [], windows: [], stats: {}, enchantments: [], acked: 0, seq: 0, xp: 0, ended: null};
    const key = l => `${l.x},${l.y},${l.z}`;
    client.on('packet', (d, m) => {
      if (m.name === 'registry_data' && d.id === 'minecraft:enchantment') p.enchantments = d.entries.map(e => e.key.replace('minecraft:', ''));
      else if (m.name === 'login') { p.id = d.entityId; p.login = d; p.gamemode = d.worldState?.gamemode ?? d.gameMode; if (typeof p.gamemode === 'string') p.gamemode = ['survival', 'creative', 'adventure', 'spectator'].indexOf(p.gamemode); }
      else if (m.name === 'open_window') p.windows.push({id: d.windowId});
      else if (m.name === 'window_items' && d.windowId !== 0) { const w = p.windows.find(w => w.id === d.windowId); if (w) w.items = d.items.map(item); }
      else if (m.name === 'set_slot' && d.windowId === 0) p.inv[d.slot] = item(d.item);
      else if (m.name === 'window_items' && d.windowId === 0) { d.items.forEach((x, i) => p.inv[i] = item(x)); p.order.push(['inventory', d.items.filter(x => x?.itemCount).length]); }
      else if (m.name === 'block_change') p.blocks.set(key(d.location), d.type);
      else if (m.name === 'multi_block_change') for (const r of d.records) {
        const v = Number(r), at = {x: d.chunkCoordinates.x * 16 + ((v >> 8) & 15), y: d.chunkCoordinates.y * 16 + (v & 15), z: d.chunkCoordinates.z * 16 + ((v >> 4) & 15)};
        p.blocks.set(key(at), v >>> 12);
      }
      else if (m.name === 'spawn_entity') p.entities.set(d.entityId, {type: md.entities[d.type]?.name ?? d.type, x: d.x, y: d.y, z: d.z});
      else if (m.name === 'spawn_entity_experience_orb') p.entities.set(d.entityId, {type: 'experience_orb', x: d.x, y: d.y, z: d.z, count: d.count});
      else if (m.name === 'entity_metadata' && p.entities.has(d.entityId)) {
        const stack = d.metadata.find(v => v.type === 'item_stack'); if (stack) p.entities.get(d.entityId).item = item(stack.value);
      }
      else if ((m.name === 'rel_entity_move' || m.name === 'entity_move_look') && p.entities.has(d.entityId)) { const e = p.entities.get(d.entityId); e.x += d.dX / 4096; e.y += d.dY / 4096; e.z += d.dZ / 4096; }
      else if (m.name === 'entity_teleport' && p.entities.has(d.entityId)) Object.assign(p.entities.get(d.entityId), {x: d.x, y: d.y, z: d.z});
      else if (m.name === 'entity_destroy') d.entityIds.forEach(id => p.entities.delete(id));
      else if (m.name === 'collect') p.events.push(['collect', d.collectedEntityId, d.collectorEntityId]);
      else if (m.name === 'block_break_animation') p.cracks.push([key(d.location), d.destroyStage]);
      else if (m.name === 'entity_status') p.events.push(['status', d.entityId, d.entityStatus]);
      else if (m.name === 'world_event') p.events.push(['world', d.effectId, key(d.location), d.data]);
      else if (m.name === 'update_time') { p.age = Number(d.age?.[1] ?? d.age); p.day = d.time; }
      else if (m.name === 'experience') { p.xp = d.totalExperience; p.order.push(['experience', p.xp]); }
      else if (m.name === 'update_health') { p.health = d.health; p.food = d.food; p.order.push(['health', d.health]); }
      else if (m.name === 'death_combat_event') p.order.push(['death_screen', d.playerId, d.message]);
      else if (m.name === 'system_chat') p.order.push(['chat', d.content]);
      else if (m.name === 'damage_event') p.order.push(['damage', d.entityId, d.sourceTypeId]);
      else if (m.name === 'entity_velocity') p.order.push(['velocity', d.entityId, d.velocityX ?? d.velocity?.x, d.velocityY ?? d.velocity?.y, d.velocityZ ?? d.velocity?.z]);
      else if (m.name === 'respawn') { p.entities.clear(); p.order.push(['respawn', d]); }
      else if (m.name === 'entity_update_attributes') p.events.push(['attributes', d.entityId, d.properties]);
      else if (m.name === 'entity_effect') p.events.push(['effect', d.entityId, d.effectId, d.amplifier, d.duration]);
      else if (m.name === 'remove_entity_effect') p.events.push(['no_effect', d.entityId, d.effectId]);
      else if (m.name === 'acknowledge_player_digging') p.acked = Math.max(p.acked, d.sequenceId);
      else if (m.name === 'game_state_change') p.events.push(['game', d.reason, d.gameMode]);
      else if (m.name === 'statistics') d.entries.forEach(e => p.stats[`${e.categoryId}:${e.statisticId}`] = e.value);
      else if (m.name === 'position') { p.order.push(['position', d.x, d.y, d.z]); p.pos = d; const answer = () => { client.write('teleport_confirm', {teleportId: d.teleportId}); p.look(d.x, d.y, d.z); }; p.lag ? setTimeout(answer, p.lag) : answer(); }
    });
    p.look = (x, y, z, pitch = 90) => { p.at = {x, y, z}; client.write('position_look', {x, y, z, yaw: 0, pitch, onGround: true}); };
    p.move = (x, y, z, onGround, yaw = 0) => { p.at = {x, y, z}; client.write('position_look', {x, y, z, yaw, pitch: 0, onGround}); };
    client.on('entity_metadata', d => { const flags = d.metadata.find(v => v.key === 0); if (flags) p.flags.set(d.entityId, flags.value); });
    client.on('packet', (d, m) => { if (m.name === 'kick_disconnect') p.ended = JSON.stringify(d); }); client.on('end', r => p.ended ??= String(r)); client.on('error', e => p.ended ??= String(e));
    client.on('chunk_batch_finished', () => { p.loaded = true; client.write('chunk_batch_received', {chunksPerTick: 16}); });
    p.wait = (test, label, timeout) => until(() => { if (p.ended) throw Error(`${username} disconnected during ${label}: ${p.ended} ${log.slice(-1500)}`); return test(); }, label, timeout);
    await p.wait(() => p.pos && p.loaded, 'join ' + username);
    p.block = at => p.blocks.get(key(at));
    p.acknowledged = () => p.wait(() => p.acked >= p.seq, 'acknowledgement ' + p.seq);
    p.give = (slot, name, count = 1, enchantments = {}, extra = []) => {
      const components = Object.entries(enchantments).length ? [{type: 'enchantments', data: {enchantments: Object.entries(enchantments).map(([n, level]) => ({id: p.enchantments.indexOf(n), level})), showTooltip: true}}] : [];
      components.push(...extra);
      client.write('set_creative_slot', {slot, item: name ? {itemCount: count, itemId: md.itemsByName[name].id, addedComponentCount: components.length, removedComponentCount: 0, components, removeComponents: []} : {itemCount: 0}});
    };
    p.select = async slot => { client.write('held_item_slot', {slotId: slot}); await pause(120); };
    p.place = async (name, on, direction = 1, components = []) => {
      p.give(44, name, md.itemsByName[name].stackSize, {}, components); await p.select(8);
      await p.useOn(on, direction);
    };
    p.use = pitch => client.write('use_item', {hand: 0, sequence: ++p.seq, rotation: {x: 0, y: pitch}});
    p.useOn = async (on, direction) => {
      client.write('block_place', {hand: 0, location: on, direction, cursorX: .5, cursorY: .5, cursorZ: .5, insideBlock: false, sequence: ++p.seq});
      await p.acknowledged();
    };
    p.dig = (status, location) => client.write('block_dig', {status, location, face: 1, sequence: ++p.seq});
    p.command = command => client.write('chat_command', {command});
    // Start and stop at once: the server's own clock then finishes the block.
    p.mine = async (label, at, slot, ticks) => {
      await p.select(slot); const from = new Set(p.entities.keys()), mark = p.events.length, begun = Date.now(); p.blocks.delete(key(at));
      p.dig(0, at); p.dig(2, at);
      await p.wait(() => p.block(at) !== undefined, 'break ' + label);
      const ms = Date.now() - begun; await pause(400);
      const drops = [...p.entities].filter(([id, e]) => !from.has(id) && e.type === 'item').map(([, e]) => e.item);
      const orbs = [...p.entities].filter(([id, e]) => !from.has(id) && e.type === 'experience_orb').map(([, e]) => e.count);
      const dig = {label, state: p.block(at), ms, expected_ms: ticks * 50, drops, orbs, tool: p.inv[36 + slot], events: p.events.slice(mark).filter(e => e[0] === 'status' || e[0] === 'world')};
      p.digs.push(dig);
      if (ticks) assert.ok(ms > ticks * 50 - 150 && ms < ticks * 50 + 900, `${label} took ${ms} ms, expected about ${ticks * 50}`);
      return dig;
    };
    return p;
  }
  return {folder, world, configure, start, stop, join, until, log: () => log, process: () => server};
}
