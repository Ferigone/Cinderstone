// SPDX-License-Identifier: GPL-2.0-only
// Unresolved loot containers, items used up outside creative mode, washed away and
// signalled blocks, adventure mode, spawn protection for item use and the
// `gamemode` property, with a restart in the middle.
import assert from 'node:assert/strict';
import {readFile, writeFile} from 'node:fs/promises';
import {existsSync} from 'node:fs';
import path from 'node:path';
import {pause, scratchServer} from './survival_client.mjs';

const [binary, output] = process.argv.slice(2);
assert.ok(output, 'BINARY REPORT');
const {folder, world, configure, start, stop, join, log, process: server} = await scratchServer({
  binary, port: 25743, operator: 'Keeper', properties: 'gamemode=creative\nspawn-protection=16\n'});
const report = {ok: false, checks: {}};
const checks = report.checks;
const nbt = values => ({type: 'compound', value: Object.fromEntries(Object.entries(values).map(([k, v]) => [k, typeof v === 'bigint'
  ? {type: 'long', value: [Number(BigInt.asIntN(32, v >> 32n)), Number(BigInt.asIntN(32, v))]} : {type: 'string', value: v}]))});
const loot = (table, seed) => ({type: 'container_loot', data: nbt(seed ? {loot_table: table, seed} : {loot_table: table})});
const DUNGEON = 'minecraft:chests/simple_dungeon';
const count = (drops, name) => drops.filter(d => d?.name === name).reduce((n, d) => n + d.count, 0);
const entries = async () => JSON.parse(await readFile(world, 'utf8')).native_block_entities.entries;

try {
  await start();
  let keeper = await join('Keeper');
  const guest = await join('Guest');
  const b = {x: Math.floor(keeper.pos.x), y: 64, z: Math.floor(keeper.pos.z)};
  const at = (x, z, y = 0) => ({x: b.x + x, y: b.y + y, z: b.z + z}), floor = (x, z) => at(x, z, -1);
  const settle = async p => { for (let y = p.pos.y; y >= b.y; y -= .25) { p.look(p.pos.x, y, p.pos.z); await pause(50); } };
  const steady = async p => { for (let n = 0; n < 3;) { const age = p.age; await pause(1000); n = p.age - age >= 18 ? n + 1 : 0; } };
  await settle(keeper); await settle(guest); await steady(keeper);
  const mode = async (p, name, id) => {
    const mark = p.events.length;
    keeper.command(`gamemode ${name}` + (p === keeper ? '' : ' Guest'));
    await p.wait(() => p.events.slice(mark).some(e => e[0] === 'game' && e[2] === id), name);
  };

  // Containers whose loot is not rolled yet, one of them with a fixed seed.
  for (const [name, components, x, z] of [['chest', [loot(DUNGEON, 1541187482773999174n)], 3, 0], ['barrel', [loot(DUNGEON)], 0, 3], ['barrel', [loot(DUNGEON)], -3, 0]]) {
    await keeper.place(name, floor(x, z), 1, components); assert.ok(keeper.block(at(x, z)) > 0, 'placed ' + name);
  }
  // A lever opens an iron door.
  await keeper.place('iron_door', floor(3, 3)); const shut = keeper.block(at(3, 3)); assert.ok(shut > 0, 'iron door');
  await keeper.place('lever', floor(2, 3)); assert.ok(keeper.block(at(2, 3)) > 0, 'lever');
  keeper.give(44, null); await pause(150);
  await keeper.useOn(at(2, 3), 1); await keeper.wait(() => keeper.block(at(3, 3)) !== shut, 'the door opens');
  await keeper.useOn(at(2, 3), 1); await keeper.wait(() => keeper.block(at(3, 3)) === shut, 'the door closes');
  checks.lever_moves_iron_door = true;
  // Water takes a torch with it.
  await keeper.place('torch', floor(-3, 3)); const before = new Set(keeper.entities.keys());
  keeper.give(44, 'water_bucket'); await keeper.select(8);
  keeper.look(keeper.pos.x - 1.5, b.y, keeper.pos.z + 3); await pause(200);
  keeper.use(90); await keeper.acknowledged();
  await keeper.wait(() => [...keeper.entities].some(([id, e]) => !before.has(id) && e.item?.name === 'torch'), 'the washed away torch drops', 15000);
  checks.water_drops_torch = true;
  keeper.give(44, 'bucket'); await pause(150); keeper.use(90); await keeper.acknowledged();
  await pause(3000); keeper.look(keeper.pos.x, b.y, keeper.pos.z);

  // Survival: placing, drinking and buckets use the items up.
  ['stone', 'honey_bottle', 'bucket', 'water_bucket'].forEach((n, i) => keeper.give(36 + i, n, i ? 1 : 3));
  keeper.give(41, 'diamond_pickaxe', 1, {efficiency: 5}); keeper.give(44, null); await pause(300);
  await mode(keeper, 'survival', 0);
  const mark = keeper.events.length;
  await keeper.select(5); await keeper.wait(() => keeper.events.slice(mark).some(e => e[0] === 'attributes'), 'mining attributes');
  checks.efficiency_attribute = keeper.events.slice(mark).find(e => e[0] === 'attributes')[2];
  await keeper.select(0); await keeper.useOn(floor(0, -3), 1); await keeper.wait(() => keeper.inv[36]?.count === 2, 'placed stone used up');
  await keeper.wait(() => keeper.block(at(0, -3)) === 1, 'the placed stone');
  // Spreading water still delays ticks, and the dig is timed.
  for (let steady = 0; steady < 2;) { const age = keeper.age; await pause(1000); steady = keeper.age - age >= 18 ? steady + 1 : 0; }
  const dug = await keeper.mine('stone, Efficiency V diamond pickaxe', at(0, -3), 5, 2); assert.equal(count(dug.drops, 'cobblestone'), 1);
  await keeper.select(1); keeper.use(0); await keeper.wait(() => keeper.inv[37]?.name === 'glass_bottle', 'honey drunk', 8000);
  await keeper.select(3); keeper.use(60); await keeper.wait(() => keeper.inv[39]?.name === 'bucket', 'water bucket emptied');
  await keeper.select(2); keeper.use(60); await keeper.wait(() => keeper.inv[38]?.name === 'water_bucket', 'bucket filled');
  checks.items_used_up = true;

  // The guest is no operator: inside the protected radius nothing can be used.
  guest.give(36, 'stone', 5); await pause(200); await guest.select(0); guest.blocks.clear();
  await guest.useOn(floor(-1, -3), 1); await pause(300); assert.ok(!(guest.block(at(-1, -3)) > 0), 'protected placement');
  guest.give(36, 'water_bucket'); await pause(200); guest.blocks.clear(); guest.use(80); await guest.acknowledged(); await pause(500);
  assert.deepEqual([...guest.blocks.values()].filter(state => state >= 80 && state <= 95), []);
  checks.spawn_protection_for_use = true;
  // Adventure mode without can_break leaves blocks alone.
  await mode(keeper, 'adventure', 2);
  const target = floor(1, -1); keeper.blocks.clear(); keeper.dig(0, target); await keeper.acknowledged(); await pause(500);
  assert.equal(keeper.block(target), 9); checks.adventure_keeps_blocks = true;
  await mode(keeper, 'survival', 0);

  keeper.client.end(); guest.client.end(); await pause(500); await stop();
  assert.deepEqual((await entries()).map(e => e.loot_table ?? null), [DUNGEON, DUNGEON, DUNGEON]); checks.unresolved_after_restart = true;
  // A player who joins for the first time takes the configured mode.
  await configure('gamemode=survival\nspawn-protection=0\n');
  await start(); keeper = await join('Keeper'); const fresh = await join('Fresh');
  await settle(keeper); await steady(keeper);
  assert.equal(fresh.gamemode, 0); assert.equal(keeper.gamemode, 0); checks.gamemode_property = true;
  await keeper.select(8);
  const contents = async target => {
    keeper.windows.length = 0; await keeper.useOn(target, 1); await keeper.wait(() => keeper.windows.some(w => w.items), 'container opens');
    const window = keeper.windows.find(w => w.items); keeper.client.write('close_window', {windowId: window.id}); await pause(300);
    return window.items.slice(0, 27).filter(Boolean).map(i => [i.name, i.count]);
  };
  const total = pairs => { const t = {}; pairs.forEach(([n, c]) => t[n] = (t[n] ?? 0) + c); return t; };
  // A container is rolled once only.
  checks.seeded_chest = await contents(at(3, 0)); assert.ok(checks.seeded_chest.length > 0);
  assert.deepEqual(await contents(at(3, 0)), checks.seeded_chest);
  checks.sequence_barrel = await contents(at(0, 3)); assert.ok(checks.sequence_barrel.length > 0);
  // A barrel broken before anyone opened it still rolls and drops its loot.
  const barrel = await keeper.mine('unopened barrel, empty hand', at(-3, 0), 8, 75);
  assert.equal(count(barrel.drops, 'barrel'), 1); assert.ok(barrel.drops.length > 1, 'barrel loot'); checks.broken_barrel = barrel.drops;
  const chest = await keeper.mine('opened chest, empty hand', at(3, 0), 8, 75);
  assert.deepEqual(total(chest.drops.map(d => [d.name, d.count])), total([...checks.seeded_chest, ['chest', 1]]));
  checks.chest_drops_its_contents = true;
  assert.equal(log().split('\n').filter(l => /block_break_refused|block_dig_refused/.test(l)).join('\n'), '');
  keeper.client.end(); fresh.client.end(); await pause(500); await stop();
  assert.ok(existsSync(path.join(folder, 'data', 'random_sequences.dat')), 'random sequences saved');
  assert.deepEqual((await entries()).map(e => e.loot_table ?? null), [null]);
  report.ok = true;
} catch (error) { await pause(500); report.error = error.stack; process.exitCode = 1; server()?.exitCode === null && server().kill('SIGTERM'); }
await writeFile(path.join(folder, 'server.log'), log());
report.log = log().split('\n').filter(l => /refused|unsupported|unavailable|blocked|pending|error|fail/i.test(l)).slice(0, 30);
await writeFile(output, JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify({ok: report.ok, report: output, folder, error: report.error}));
process.exit(process.exitCode ?? 0);
