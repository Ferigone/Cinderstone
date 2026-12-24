// SPDX-License-Identifier: GPL-2.0-only
// Ordinary play that once ended the server or lost something: lava next to wood,
// cauldrons in rain, a candle between two sources, a flow that leaves the loaded
// area, a lever under water, and dropping an item in a hole.
import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import path from 'node:path';
import {md, pause, scratchServer} from './survival_client.mjs';

const [binary, output] = process.argv.slice(2);
assert.ok(output, 'BINARY REPORT');
const {folder, start, stop, join, log, process: server} = await scratchServer({
  binary, port: 25746, operator: 'Mason', properties: 'gamemode=creative\nspawn-protection=0\n'});
const report = {ok: false, checks: {}};
const checks = report.checks;

try {
  await start();
  const mason = await join('Mason');
  const home = {x: Math.floor(mason.pos.x), z: Math.floor(mason.pos.z)};
  const at = (x, z, y = 0) => ({x: home.x + x, y: 64 + y, z: home.z + z});
  const walk = async (x, z, y = 64) => {
    if (y < mason.at.y) { await walk(x, z, mason.at.y); for (let h = mason.at.y - .25; h >= y; h -= .25) { mason.look(mason.at.x, h, mason.at.z); await pause(50); } return; }
    const to = {x: home.x + x + .5, z: home.z + z + .5}, from = {...mason.at}, steps = Math.max(1, Math.ceil(Math.hypot(to.x - from.x, to.z - from.z, y - from.y) / .5));
    for (let n = 1; n <= steps; n++) { mason.look(from.x + (to.x - from.x) * n / steps, from.y + (y - from.y) * n / steps, from.z + (to.z - from.z) * n / steps); await pause(50); }
  };
  const named = p => md.blocksByStateId[mason.block(p) ?? 0]?.name;
  const property = (p, name) => { const block = md.blocksByStateId[mason.block(p)]; let n = mason.block(p) - block.minStateId, value; for (const s of [...block.states].reverse()) { const v = n % s.num_values; n = Math.floor(n / s.num_values); if (s.name === name) value = s.type === 'bool' ? v === 0 : s.values?.[v] ?? v; } return value; };
  const put = async (name, p) => { await mason.place(name, {...p, y: p.y - 1}); await mason.wait(() => named(p) === name, 'placed ' + name, 15000); };
  const pour = async (name, x, z, y = 64) => { await walk(x, z, y); mason.give(43, name + '_bucket'); await mason.select(7); mason.use(90); await mason.acknowledged(); await mason.wait(() => mason.block(at(x, z, y - 64)) === md.blocksByName[name].minStateId, 'poured ' + name, 8000); };
  const drops = name => [...mason.entities.values()].filter(e => e.item?.name === name).reduce((n, e) => n + e.item.count, 0);
  await walk(0, 0); await pause(3000);

  // An item dropped in a hole stays outside the inventory.
  mason.dig(0, at(-2, 0, -1)); await mason.acknowledged(); await walk(-2, 0); await walk(-2, 0, 63);
  mason.give(36, 'cobblestone', 2); await pause(150); await mason.select(0);
  mason.client.write('block_dig', {status: 4, location: at(0, 0), face: 0, sequence: 0});
  await mason.wait(() => drops('cobblestone') === 1, 'the dropped item'); checks.drop_below_surface = true;
  await walk(-2, 0); await walk(0, 0);
  // The server corrects a step into a block, and the client answers late.
  await put('stone', at(1, 0)); await pause(15000); mason.lag = 300; const corrected = mason.pos;
  mason.look(mason.at.x + 1, 64, mason.at.z); await mason.wait(() => mason.pos !== corrected, 'the correction'); await pause(1000);
  mason.lag = 0; checks.late_answer_to_correction = true;
  mason.dig(0, at(1, 0)); await mason.acknowledged();
  // A lever that water takes away switches off what it powered through its block.
  await put('stone', at(3, -3)); await put('redstone_lamp', at(4, -3)); for (const [x, z] of [[2, -3], [1, -3], [2, -4], [2, -2]]) await put('stone', at(x, z));
  await put('lever', at(3, -3, 1)); await mason.useOn(at(3, -3, 1), 1); await mason.wait(() => property(at(4, -3), 'lit') === true, 'the lamp is lit');
  await pour('water', 2, -3, 65); await mason.wait(() => named(at(3, -3, 1)) === 'water', 'water takes the lever', 15000);
  await mason.wait(() => property(at(4, -3), 'lit') === false, 'the lamp goes out', 8000); checks.washed_lever_switches_off = true;
  mason.give(44, 'bucket'); await mason.select(8); mason.use(90); await mason.acknowledged(); await pause(3000);
  // Two sources fill a candle between them.
  await walk(-5, 7); await put('candle', at(-5, 5)); await pour('water', -6, 5); await walk(-6, 7); await walk(-4, 7); await pour('water', -4, 5); await walk(-4, 7);
  await mason.wait(() => property(at(-5, 5), 'waterlogged') === true, 'the candle is under water', 15000); checks.candle_between_sources = true;
  await walk(0, 0);
  // Lava keeps flowing after its player went out of range and came back.
  await pour('lava', 0, 14); await walk(0, 54); await pause(9000); await walk(0, 16);
  await mason.wait(() => [[3, 14], [-3, 14], [0, 11], [0, 17]].every(([x, z]) => named(at(x, z)) === 'lava'), 'the lava arrives', 30000);
  checks.flow_across_the_edge = true;
  // Lava sets wood on fire, which burns away.
  await walk(20, 4); const wood = [];
  for (const [x, z] of [[17, 1], [19, 1], [21, 1], [23, 1], [17, 7], [19, 7], [21, 7], [23, 7], [16, 3], [16, 5], [24, 3], [24, 5]]) for (const y of [0, 1, 2]) { await put('oak_planks', at(x, z, y)); wood.push(at(x, z, y)); }
  await pour('lava', 18, 4); await pour('lava', 22, 4); await walk(20, 9);
  await mason.wait(() => [...mason.blocks.values()].some(s => md.blocksByStateId[s]?.name === 'fire'), 'lava lights a fire', 90000); checks.lava_lights_fire = true;
  await mason.wait(() => wood.some(p => named(p) !== 'oak_planks'), 'wood burns away', 60000); checks.wood_burns = true;
  // Rain on cauldrons.
  await walk(0, -12); const cauldrons = [];
  for (let x = -3; x <= 3; x++) for (const z of [-15, -14, -13, -11, -10]) { await put('cauldron', at(x, z)); cauldrons.push(at(x, z)); }
  mason.command('gamerule randomTickSpeed 100'); mason.command('weather rain 6000');
  await mason.wait(() => /random_tick_unavailable[^\n]*cauldron/.test(log()), 'rain reaches a cauldron', 60000);
  checks.cauldrons_in_rain = true; mason.command('gamerule randomTickSpeed 3');
  // The server still accepts edits.
  await put('stone', at(0, -8)); assert.equal(mason.ended, null);
  mason.client.end(); await pause(500); await stop();
  report.ok = true;
} catch (error) { await pause(500); report.error = error.stack; process.exitCode = 1; server()?.exitCode === null && server().kill('SIGTERM'); }
await writeFile(path.join(folder, 'server.log'), log());
report.log = log().split('\n').filter(l => /refused|unsupported|unavailable|blocked|pending|error|fail/i.test(l)).slice(0, 30);
await writeFile(output, JSON.stringify(report, null, 2) + '\n');
console.log(JSON.stringify({ok: report.ok, report: output, folder, error: report.error}));
process.exit(process.exitCode ?? 0);
