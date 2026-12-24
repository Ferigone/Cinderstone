// SPDX-License-Identifier: GPL-2.0-only
// A survival player mines real blocks: break times, crack stages, drops, experience,
// tool wear, hunger, statistics, containers, spawn protection and a restart.
import mc from 'minecraft-protocol';
import minecraftData from 'minecraft-data';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {createHash} from 'node:crypto';
import {mkdtemp, readFile, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import path from 'node:path';

const [binaryArg, output] = process.argv.slice(2);
assert.ok(output, 'BINARY REPORT');
const binary = path.resolve(binaryArg), port = 25741, md = minecraftData('1.21');
const folder = await mkdtemp(path.join(tmpdir(), 'mining-')), world = path.join(folder, 'world.json');
const pause = ms => new Promise(r => setTimeout(r, ms));
function uuid(name) {
  const b = createHash('md5').update('OfflinePlayer:' + name).digest();
  b[6] = (b[6] & 15) | 48; b[8] = (b[8] & 63) | 128;
  return b.toString('hex').replace(/^(.{8})(.{4})(.{4})(.{4})/, '$1-$2-$3-$4-');
}
await writeFile(path.join(folder, 'ops.json'), JSON.stringify([{uuid: uuid('Miner'), name: 'Miner', level: 2, bypassesPlayerLimit: false}]));
await writeFile(path.join(folder, 'server.properties'), 'gamemode=creative\nspawn-protection=16\n');
const report = {ok: false, checks: {}, digs: []};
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
  const p = {client, inv: {}, blocks: new Map(), entities: new Map(), cracks: [], events: [], stats: {}, enchantments: [], acked: 0, seq: 0, xp: 0, ended: null};
  const key = l => `${l.x},${l.y},${l.z}`;
  client.on('packet', (d, m) => {
    if (m.name === 'registry_data' && d.id === 'minecraft:enchantment') p.enchantments = d.entries.map(e => e.key.replace('minecraft:', ''));
    else if (m.name === 'login') p.id = d.entityId;
    else if (m.name === 'set_slot' && d.windowId === 0) p.inv[d.slot] = item(d.item);
    else if (m.name === 'window_items' && d.windowId === 0) d.items.forEach((x, i) => p.inv[i] = item(x));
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
    else if (m.name === 'entity_destroy') d.entityIds.forEach(id => p.entities.delete(id));
    else if (m.name === 'collect') p.events.push(['collect', d.collectedEntityId, d.collectorEntityId]);
    else if (m.name === 'block_break_animation') p.cracks.push([key(d.location), d.destroyStage]);
    else if (m.name === 'entity_status') p.events.push(['status', d.entityId, d.entityStatus]);
    else if (m.name === 'world_event') p.events.push(['world', d.effectId, key(d.location), d.data]);
    else if (m.name === 'update_time') p.age = Number(d.age?.[1] ?? d.age);
    else if (m.name === 'experience') p.xp = d.totalExperience;
    else if (m.name === 'entity_update_attributes') p.events.push(['attributes', d.entityId, d.properties]);
    else if (m.name === 'acknowledge_player_digging') p.acked = Math.max(p.acked, d.sequenceId);
    else if (m.name === 'game_state_change') p.events.push(['game', d.reason, d.gameMode]);
    else if (m.name === 'statistics') d.entries.forEach(e => p.stats[`${e.categoryId}:${e.statisticId}`] = e.value);
    else if (m.name === 'position') { p.pos = d; client.write('teleport_confirm', {teleportId: d.teleportId}); p.look(d.x, d.y, d.z); }
  });
  p.look = (x, y, z, pitch = 90) => { p.at = {x, y, z}; client.write('position_look', {x, y, z, yaw: 0, pitch, onGround: true}); };
  client.on('packet', (d, m) => { if (m.name === 'kick_disconnect') p.ended = JSON.stringify(d); }); client.on('end', r => p.ended ??= String(r)); client.on('error', e => p.ended ??= String(e));
  client.on('chunk_batch_finished', () => { p.loaded = true; client.write('chunk_batch_received', {chunksPerTick: 16}); });
  p.wait = (test, label, timeout) => until(() => { if (p.ended) throw Error(`${username} disconnected during ${label}: ${p.ended} ${log.slice(-1500)}`); return test(); }, label, timeout);
  await p.wait(() => p.pos && p.loaded, 'join ' + username);
  p.block = at => p.blocks.get(key(at));
  p.acknowledged = () => p.wait(() => p.acked >= p.seq, 'acknowledgement ' + p.seq);
  p.give = (slot, name, count = 1, enchantments = {}) => {
    const components = Object.entries(enchantments).length ? [{type: 'enchantments', data: {enchantments: Object.entries(enchantments).map(([n, level]) => ({id: p.enchantments.indexOf(n), level})), showTooltip: true}}] : [];
    client.write('set_creative_slot', {slot, item: name ? {itemCount: count, itemId: md.itemsByName[name].id, addedComponentCount: components.length, removedComponentCount: 0, components, removeComponents: []} : {itemCount: 0}});
  };
  p.select = async slot => { client.write('held_item_slot', {slotId: slot}); await pause(120); };
  p.place = async (name, on, direction = 1) => {
    p.give(44, name, 64); await p.select(8);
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
    report.digs.push(dig);
    if (ticks) assert.ok(ms > ticks * 50 - 150 && ms < ticks * 50 + 900, `${label} took ${ms} ms, expected about ${ticks * 50}`);
    return dig;
  };
  return p;
}
const count = (drops, name) => drops.filter(d => d?.name === name).reduce((n, d) => n + d.count, 0);
const saved = async () => JSON.parse(await readFile(world, 'utf8'));
try {
  await start();
  const miner = await join('Miner'); const watcher = await join('Watcher');
  // The spawn point is one block above the grass.
  const b = {x: Math.floor(miner.pos.x), y: 64, z: Math.floor(miner.pos.z)};
  for (const p of [miner, watcher]) for (let y = p.pos.y; y >= b.y; y -= .25) { p.look(p.pos.x, y, p.pos.z); await pause(50); }
  const at = (x, z, y = 0) => ({x: b.x + x, y: b.y + y, z: b.z + z}), floor = (x, z) => at(x, z, -1);
  const layout = {stone: [3, 0], coal_ore: [3, 2], oak_leaves: [3, -2], gravel: [-3, 0], cobblestone: [-3, 2], diamond_ore: [-3, -2], ice: [0, 3], glass: [2, 3], chest: [0, -3], furnace: [2, -3], oak_door: [-2, 3]};
  // Loading block and loot facts delays the first ticks; wait for a steady clock.
  for (let steady = 0; steady < 3;) { const age = miner.age; await pause(1000); steady = miner.age - age >= 18 ? steady + 1 : 0; }
  for (const [name, [x, z]] of Object.entries(layout)) { await miner.place(name, floor(x, z)); assert.ok(miner.block(at(x, z)) > 0, 'placed ' + name); }
  await miner.place('torch', at(...layout.cobblestone));
  assert.ok(miner.block(at(-3, 2, 1)) > 0, 'placed torch');
  // Creative: the detached torch drops although the block itself does not.
  let dig = await miner.mine('creative cobblestone under a torch', at(...layout.cobblestone), 8, 0);
  assert.equal(dig.state, 0); assert.equal(count(dig.drops, 'torch'), 1); assert.equal(count(dig.drops, 'cobblestone'), 0);
  // Fill the chest with a placed stack.
  ['wooden_pickaxe', 'iron_pickaxe', 'diamond_pickaxe', 'shears', 'iron_shovel', 'golden_pickaxe'].forEach((n, i) => miner.give(36 + i, n, 1, n === 'iron_pickaxe' ? {fortune: 3} : n === 'diamond_pickaxe' ? {efficiency: 5} : n === 'golden_pickaxe' ? {silk_touch: 1} : {}));
  for (let i = 9; i < 36; i++) miner.give(i, null);
  miner.give(42, null); miner.give(43, null); miner.give(44, null);
  await pause(500);
  miner.command('gamemode survival'); await miner.wait(() => miner.events.some(e => e[0] === 'game' && e[2] === 0), 'survival');
  miner.command('gamemode survival Watcher'); await watcher.wait(() => watcher.events.some(e => e[0] === 'game' && e[2] === 0), 'survival watcher');

  // Stone: 1.5 hardness. A hand needs 150 ticks and gets nothing; wooden pickaxe 23.
  dig = await miner.mine('stone, wooden pickaxe', at(...layout.stone), 0, 23);
  assert.equal(dig.state, 0); assert.deepEqual(dig.drops, [{name: 'cobblestone', count: 1, damage: 0}]); assert.equal(dig.tool.damage, 1);
  const cracks = watcher.cracks.filter(([k]) => k === `${b.x + 3},${b.y},${b.z}`).map(([, s]) => s);
  assert.ok(cracks.length >= 5 && cracks.every((s, i) => i === 0 || s >= cracks[i - 1] || s === -1), 'crack stages ' + cracks); assert.equal(miner.cracks.length, 0);
  report.checks.crack_stages_seen_by_others = cracks;
  dig = await miner.mine('coal ore, iron pickaxe with Fortune III', at(...layout.coal_ore), 1, 15);
  assert.ok(count(dig.drops, 'coal') >= 1 && count(dig.drops, 'coal') <= 4); assert.equal(dig.tool.damage, 1);
  dig = await miner.mine('diamond ore, silk touch golden pickaxe is not enough', at(...layout.diamond_ore), 5, 0);
  assert.deepEqual(dig.drops, []); assert.deepEqual(dig.orbs, []); assert.equal(dig.tool.damage, 1);
  dig = await miner.mine('leaves, shears', at(...layout.oak_leaves), 3, 1);
  assert.deepEqual(dig.drops, [{name: 'oak_leaves', count: 1, damage: 0}]); assert.equal(dig.tool.damage, 1);
  dig = await miner.mine('gravel, iron shovel', at(...layout.gravel), 4, 3);
  assert.equal(count(dig.drops, 'gravel') + count(dig.drops, 'flint'), 1);
  dig = await miner.mine('glass, empty hand', at(...layout.glass), 8, 9); assert.deepEqual(dig.drops, []);
  dig = await miner.mine('oak door, upper half', at(...layout.oak_door, 1), 8, 90);
  assert.equal(count(dig.drops, 'oak_door'), 1); assert.equal(miner.block(at(...layout.oak_door)), 0);
  dig = await miner.mine('chest, empty hand', at(...layout.chest), 8, 75); assert.equal(count(dig.drops, 'chest'), 1);
  dig = await miner.mine('furnace, wooden pickaxe', at(...layout.furnace), 0, 53); assert.equal(count(dig.drops, 'furnace'), 1); assert.equal(dig.tool.damage, 2);

  // Spawn protection: the watcher is no operator and stands inside the radius.
  const guarded = floor(1, 1); watcher.blocks.clear(); watcher.dig(0, guarded); await watcher.acknowledged();
  await watcher.wait(() => watcher.block(guarded) > 0, 'protected block sent back'); assert.equal(watcher.block(guarded), 9);
  report.checks.spawn_protection = true;

  // Pick up everything within reach by walking over it.
  const before = [...miner.entities].filter(([, e]) => e.type === 'item').map(([id, e]) => ({id, ...e}));
  const target = before.find(e => e.item?.name === 'cobblestone');
  for (let step = 1; step <= 6; step++) { miner.look(miner.pos.x + step * .4, b.y, miner.pos.z); await pause(60); }
  await miner.wait(() => miner.events.some(e => e[0] === 'collect' && e[1] === target.id), 'cobblestone pickup');
  await miner.wait(() => Object.values(miner.inv).some(i => i?.name === 'cobblestone'), 'cobblestone slot');
  miner.client.write('client_command', {actionId: 1}); await pause(600);
  const stat = (kind, name) => miner.stats[`${{mined: 0, used: 2, broken: 3}[kind]}:${(kind === 'mined' ? md.blocksByName : md.itemsByName)[name].id}`] ?? 0;
  assert.equal(stat('mined', 'stone'), 1); assert.equal(stat('used', 'wooden_pickaxe'), 2); assert.equal(stat('mined', 'diamond_ore'), 0);
  report.checks.statistics = miner.stats;

  // Water would slow the digging above, so the ice comes last.
  miner.look(miner.pos.x, b.y, miner.pos.z); await pause(100);
  dig = await miner.mine('ice melts into water', at(...layout.ice), 8, 15); assert.ok(dig.state > 0 && dig.drops.length === 0);
  report.checks.ice_state = dig.state;

  const tally = p => { const t = {}; const add = i => { if (i) t[i.name] = (t[i.name] ?? 0) + i.count; }; Object.entries(p.inv).forEach(([s, i]) => +s >= 5 && add(i)); [...p.entities.values()].forEach(e => e.type === 'item' && add(e.item)); return t; };
  await pause(500); const held = tally(miner), xp = miner.xp;
  assert.equal(log.split('\n').filter(l => l.includes('block_break_refused') || l.includes('block_dig_refused') || l.includes('"panicked"')).join('\n'), '');
  miner.client.end(); watcher.client.end(); await pause(500); await stop();
  const food = JSON.stringify(await saved()).match(/"exhaustion":([0-9.e-]+)/i);
  report.checks.saved_exhaustion = food && Number(food[1]);
  await start(); const again = await join('Miner'); await pause(2500);
  assert.deepEqual(tally(again), held, 'items before and after the restart'); assert.equal(again.xp, xp);
  report.checks.items_across_restart = held; report.checks.experience = xp;
  again.client.end(); await pause(300); await stop(); report.ok = true;
} catch (error) { await pause(500); report.error = error.stack; process.exitCode = 1; server?.exitCode === null && server.kill('SIGTERM'); }
await writeFile(path.join(folder, 'server.log'), log);
report.log = log.split('\n').filter(l => /refused|unsupported|unavailable|blocked|pending|closed|error|fail/.test(l)).slice(0, 30);
await writeFile(output, JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify({ok: report.ok, report: output, folder, error: report.error}));
process.exit(process.exitCode ?? 0);
