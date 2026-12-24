// SPDX-License-Identifier: GPL-2.0-only
// Edits that once ended the level tick or the server: blocks without support, water
// and signals next to blocks whose callbacks are not ported, and bad item data.
import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import path from 'node:path';
import {md, pause, scratchServer} from './survival_client.mjs';

const [binary, output] = process.argv.slice(2);
assert.ok(output, 'BINARY REPORT');
const {folder, start, stop, join, log, process: server} = await scratchServer({
  binary, port: 25745, operator: 'Mason', properties: 'gamemode=creative\nspawn-protection=0\n'});
const report = {ok: false, checks: {}};
const checks = report.checks;
const count = (drops, name) => drops.filter(d => d?.name === name).reduce((n, d) => n + d.count, 0);

try {
  await start();
  let mason = await join('Mason');
  const b = {x: Math.floor(mason.pos.x), y: 64, z: Math.floor(mason.pos.z)};
  const at = (x, z, y = 0) => ({x: b.x + x, y: b.y + y, z: b.z + z}), floor = (x, z) => at(x, z, -1);
  const settle = async p => { for (let y = p.pos.y; y >= b.y; y -= .25) { p.look(p.pos.x, y, p.pos.z); await pause(50); } };
  const mode = async (name, id) => { const mark = mason.events.length; mason.command(`gamemode ${name}`); await mason.wait(() => mason.events.slice(mark).some(e => e[0] === 'game' && e[2] === id), name); };
  const put = async (name, on, y = 0) => { await mason.place(name, y ? {...on, y: on.y + y} : on); const p = {...on, y: on.y + y + 1}; await mason.wait(() => md.blocksByStateId[mason.block(p)]?.name === name, 'placed ' + name, 15000); return p; };
  const items = name => [...mason.entities.values()].filter(e => e.item?.name === name).length;
  await settle(mason); await pause(3000);

  // Water next to a note block, with a dropped item in the world.
  await put('note_block', floor(4, -3));
  mason.give(36, 'cobblestone', 2); await pause(150); await mason.select(0); mason.client.write('block_dig', {status: 4, location: at(0, 0), face: 0, sequence: ++mason.seq});
  mason.give(44, 'water_bucket'); await mason.select(8);
  mason.look(mason.pos.x + 1.5, b.y, mason.pos.z - 2.5); await pause(200); mason.use(90); await mason.acknowledged();
  await mason.wait(() => mason.block(at(4, -2)) >= 80, 'water passes the note block', 8000);
  checks.water_beside_note_block = true;
  mason.give(44, 'bucket'); await pause(150); mason.use(90); await mason.acknowledged(); mason.look(b.x + .5, b.y, b.z + .5); await pause(5000);
  // A lever that is mined while it is on tells its neighbours, here a note block.
  await put('note_block', floor(4, 2)); const lever = await put('lever', floor(3, 2));
  await mode('survival', 0); await mason.select(7); const off = mason.block(lever); await mason.useOn(lever, 1);
  await mason.wait(() => mason.block(lever) !== off, 'the lever moves');
  const signal = await mason.mine('lever beside a note block', lever, 7, 15); assert.equal(count(signal.drops, 'lever'), 1);
  checks.lever_beside_note_block = true;
  // Carpet and lantern leave with the block below them.
  await mode('creative', 1);
  for (const [name, x] of [['white_carpet', -1], ['lantern', 1]]) {
    await put('dirt', floor(x, 3)); await put(name, floor(x, 3), 1); await mode('survival', 0);
    const dug = await mason.mine('dirt under ' + name, at(x, 3), 8, 15);
    assert.equal(count(dug.drops, name), 1, name); assert.equal(mason.block(at(x, 3, 1)), 0); await mode('creative', 1);
  }
  checks.supported_blocks_drop = true;
  // One half of a double chest drops its own slots; the other half stays and keeps its own.
  const [left, right] = [at(-2, 3), at(-1, 3)];
  mason.look(b.x + .5, b.y, b.z + .5, 0); await pause(100);
  await put('chest', floor(-2, 3)); await put('chest', floor(-1, 3));
  const type = p => { let n = mason.block(p) - md.blocksByName.chest.minStateId; return ['single', 'left', 'right'][Math.floor(n / 2) % 3]; };
  await mason.wait(() => type(left) !== 'single' && type(right) !== 'single', 'the halves join');
  const open = async p => { const n = mason.windows.length; await mason.useOn(p, 1); await mason.wait(() => mason.windows.length > n && mason.windows.at(-1).items, 'chest menu'); return mason.windows.at(-1); };
  const close = async w => { mason.client.write('close_window', {windowId: w.id}); await pause(200); };
  mason.give(36, 'coal', 3); mason.give(37, 'diamond', 5); await mason.select(3); let menu = await open(left);
  assert.equal(menu.items.length, 90);
  // Number keys 1 and 2 swap the hotbar into slots 0 and 27 of the pair.
  for (const [slot, button] of [[0, 0], [27, 1]]) { mason.client.write('window_click', {windowId: menu.id, stateId: 0, slot, mouseButton: button, mode: 2, changedSlots: [], cursorItem: {itemCount: 0}}); await pause(150); }
  await close(menu); menu = await open(left); assert.deepEqual([menu.items[0]?.name, menu.items[27]?.name], ['coal', 'diamond']); await close(menu);
  await mode('survival', 0);
  const half = await mason.mine('half of a double chest', left, 7, 75), lost = count(half.drops, 'coal') ? 'coal' : 'diamond';
  assert.equal(count(half.drops, lost), lost === 'coal' ? 3 : 5); assert.equal(half.drops.length, 2); assert.equal(count(half.drops, 'chest'), 1);
  await mason.wait(() => type(right) === 'single', 'the other half is single'); menu = await open(right); assert.equal(menu.items.length, 63);
  assert.equal(menu.items[0]?.name, lost === 'coal' ? 'diamond' : 'coal'); await close(menu);
  const rest = await mason.mine('the other half', right, 7, 75); assert.equal(rest.drops.length, 2); checks.double_chest = true;
  await mode('creative', 1);

  // Another slot ends eating.
  await mode('survival', 0); await mode('creative', 1);
  mason.give(36, 'honey_bottle'); mason.give(37, 'honey_bottle'); await pause(200); await mode('survival', 0);
  await mason.select(0); mason.use(0); await pause(1000); await mason.select(1); await pause(1500);
  assert.equal(mason.inv[36]?.name, 'honey_bottle'); assert.equal(mason.inv[37]?.name, 'honey_bottle'); checks.other_slot_ends_use = true;

  await mode('creative', 1);
  // Grass dies below gravel, which then schedules its fall. Building goes on.
  const gravel = [[-3, -2], [-3, -1], [-3, 0], [-3, 1], [-3, 2], [-2, 0], [-2, 1], [2, 0], [2, -1]];
  for (const [x, z] of gravel) await put('gravel', floor(x, z));
  // The first ones may melt and flood the others while these are still placed.
  // Ice under a torch melts by the light of the torch, which then drops.
  const ice = [];
  for (const [x, z] of [-4, -3, -2, -1, 0, 1, 2, 3].map(z => [-4, z]).concat([[-2, -3], [-2, -1], [0, -3]])) { await mason.place('ice', floor(x, z)); await mason.place('torch', at(x, z)); ice.push(at(x, z)); }
  await mason.wait(() => ice.some(p => mason.block(p) >= 80 && mason.block(p) <= 95), 'ice melts', 60000);
  await mason.wait(() => items('torch') > 0, 'its torch drops'); checks.melted_ice_drops_torch = true;
  await mason.wait(() => gravel.some(([x, z]) => md.blocksByStateId[mason.block(floor(x, z))]?.name === 'dirt'), 'grass dies below gravel', 60000);
  await put('stone', floor(2, 1)); assert.ok(!log().includes('tick_edit_refused'), 'no tick edit is refused'); checks.grass_dies_below_gravel = true;
  // An enchantment that no registry holds disconnects its sender only.
  mason.give(36, 'diamond_pickaxe', 1, {efficiency: 5}); await mason.select(0); await pause(500);
  const intruder = await join('Intruder');
  intruder.give(36, 'diamond_pickaxe', 1, {}, [{type: 'enchantments', data: {enchantments: [{id: 999, level: 1}], showTooltip: true}}]);
  for (let n = 0; n < 50 && !intruder.ended; n++) await pause(100);
  assert.ok(intruder.ended, 'the sender is disconnected'); assert.equal(mason.ended, null); checks.unknown_enchantment = true;
  // The client learns about Efficiency again after a login.
  mason.client.end(); await pause(500); mason = await join('Mason');
  await mason.wait(() => mason.events.some(e => e[0] === 'attributes'), 'attributes after login'); checks.attributes_after_login = true;
  mason.client.end(); await pause(500); await stop();
  report.ok = true;
} catch (error) { await pause(500); report.error = error.stack; process.exitCode = 1; server()?.exitCode === null && server().kill('SIGTERM'); }
await writeFile(path.join(folder, 'server.log'), log());
report.log = log().split('\n').filter(l => /refused|unsupported|unavailable|blocked|pending|error|fail/i.test(l)).slice(0, 30);
await writeFile(output, JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify({ok: report.ok, report: output, folder, error: report.error}));
process.exit(process.exitCode ?? 0);
