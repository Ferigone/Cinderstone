// SPDX-License-Identifier: GPL-2.0-only
// A survival player mines real blocks: break times, crack stages, drops, experience,
// tool wear, hunger, statistics, containers, spawn protection and a restart.
import assert from 'node:assert/strict';
import {readFile, writeFile} from 'node:fs/promises';
import path from 'node:path';
import {md, pause, scratchServer, uuid} from './survival_client.mjs';

const [binary, output] = process.argv.slice(2);
assert.ok(output, 'BINARY REPORT');
const {folder, start, stop, join, log, process: server} = await scratchServer({
  binary, port: 25741, operator: 'Miner', properties: 'gamemode=creative\nspawn-protection=16\n'});
const report = {ok: false, checks: {}, digs: []};
const count = (drops, name) => drops.filter(d => d?.name === name).reduce((n, d) => n + d.count, 0);
let miner;
try {
  await start();
  miner = await join('Miner'); const watcher = await join('Watcher');
  // The spawn point is one block above the grass.
  const b = {x: Math.floor(miner.pos.x), y: 64, z: Math.floor(miner.pos.z)};
  for (const p of [miner, watcher]) for (let y = p.pos.y; y >= b.y; y -= .25) { p.look(p.pos.x, y, p.pos.z); await pause(50); }
  const at = (x, z, y = 0) => ({x: b.x + x, y: b.y + y, z: b.z + z}), floor = (x, z) => at(x, z, -1);
  const layout = {stone: [3, 0], lapis_ore: [3, 2], oak_leaves: [3, -2], gravel: [-3, 0], cobblestone: [-3, 2], diamond_ore: [-3, -2], ice: [0, 3], glass: [2, 3], chest: [0, -3], furnace: [2, -3], oak_door: [-2, 3]};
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
  dig = await miner.mine('lapis ore, iron pickaxe with Fortune III', at(...layout.lapis_ore), 1, 15);
  assert.ok(count(dig.drops, 'lapis_lazuli') >= 4 && count(dig.drops, 'lapis_lazuli') <= 36); assert.equal(dig.tool.damage, 1);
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
  // Its random hop may have left it beside that path.
  for (let step = 1; step <= 6; step++) { const from = miner.pos.x + 2.4; miner.look(from + (target.x - from) * step / 6, b.y, miner.pos.z + (target.z - miner.pos.z) * step / 6); await pause(60); }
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
  // This ore always gives 2 to 5 points.
  assert.ok(xp >= 2 && xp <= 5, 'experience of the ore: ' + xp);
  assert.equal(log().split('\n').filter(l => l.includes('block_break_refused') || l.includes('block_dig_refused') || l.includes('"panicked"')).join('\n'), '');
  miner.client.end(); watcher.client.end(); await pause(500); await stop();
  // Nine blocks were harvested; the diamond ore was not.
  const player = JSON.parse(await readFile(path.join(folder, 'world.players', uuid('Miner') + '.native.json'), 'utf8'));
  const {exhaustion} = JSON.parse(JSON.stringify(player).match(/"food":(\{[^}]*\})/)[1]);
  assert.ok(Math.abs(exhaustion - 9 * .005) < 1e-6, 'exhaustion ' + exhaustion); report.checks.saved_exhaustion = exhaustion;
  await start(); const again = await join('Miner'); await pause(2500);
  assert.deepEqual(tally(again), held, 'items before and after the restart'); assert.equal(again.xp, xp);
  report.checks.items_across_restart = held; report.checks.experience = xp;
  again.client.end(); await pause(300); await stop(); report.ok = true;
} catch (error) { await pause(500); report.error = error.stack; process.exitCode = 1; server()?.exitCode === null && server().kill('SIGTERM'); }
report.digs = miner?.digs;
await writeFile(path.join(folder, 'server.log'), log());
report.log = log().split('\n').filter(l => /refused|unsupported|unavailable|blocked|pending|closed|error|fail/.test(l)).slice(0, 30);
await writeFile(output, JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify({ok: report.ok, report: output, folder, error: report.error}));
process.exit(process.exitCode ?? 0);
