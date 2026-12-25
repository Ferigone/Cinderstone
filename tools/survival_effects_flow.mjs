// SPDX-License-Identifier: GPL-2.0-only
// Status effects and attributes of real clients in play: digging, fighting, a
// fall, a totem, a sneaking invisible player, and a restart with running effects.
import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import path from 'node:path';
import {md, pause, scratchServer} from './survival_client.mjs';

const [binary, output] = process.argv.slice(2);
assert.ok(output, 'BINARY REPORT');
const {folder, start, stop, join, log, process: server} = await scratchServer({
  binary, port: 25755, operator: 'Keeper', properties: 'gamemode=creative\nspawn-protection=0\ndifficulty=normal\n'});
const report = {ok: false, checks: {}};
const checks = report.checks;
const effect = name => md.effectsArray.find(e => e.name === name).id;

try {
  await start();
  let keeper = await join('Keeper'), rival = await join('Rival');
  // A first join is one block above the ground, and this client has no gravity.
  const land = async p => { while (p.at.y > 64) { p.move(p.at.x, Math.max(64, p.at.y - .25), p.at.z, p.at.y <= 64.25); await pause(50); } };
  await land(keeper); await land(rival);
  // Both start in a random column within the spawn radius: Rival walks over.
  for (let left; (left = Math.hypot(keeper.at.x - rival.at.x, keeper.at.z - rival.at.z)) > 0; await pause(60)) {
    const share = Math.min(1, 4 / left);
    if (share === 1) rival.move(keeper.at.x, 64, keeper.at.z, true);
    else rival.move(rival.at.x + (keeper.at.x - rival.at.x) * share, 64, rival.at.z + (keeper.at.z - rival.at.z) * share, true);
  }
  const command = async (text, p, test) => { const mark = p.events.length; keeper.command(text); await p.wait(() => p.events.slice(mark).some(test), text); };
  const give = (p, name, seconds, amplifier) => command(`effect give ${p === keeper ? 'Keeper' : 'Rival'} ${name} ${seconds} ${amplifier}`, p,
    e => e[0] === 'effect' && e[1] === p.id && e[3] === amplifier);
  const clear = (p, name) => command(`effect clear ${p === keeper ? 'Keeper' : 'Rival'} ${name}`, p, e => e[0] === 'no_effect' && e[1] === p.id);
  const mode = (p, name, id) => command(`gamemode ${name}` + (p === keeper ? '' : ' Rival'), p, e => e[0] === 'game' && e[2] === id);

  // Stone with a wooden pickaxe: 23 ticks, 17 with Haste II, 75 with Mining Fatigue.
  const x = Math.floor(keeper.at.x) + 2, z = Math.floor(keeper.at.z), stones = [-1, 0, 1].map(dz => ({x, y: 64, z: z + dz}));
  for (const at of stones) await keeper.place('stone', {...at, y: 63});
  keeper.give(36, 'wooden_pickaxe'); await pause(150);
  keeper.command('gamerule naturalRegeneration false');
  await mode(keeper, 'survival', 0); await mode(rival, 'survival', 0);
  const plain = await keeper.mine('stone', stones[0], 0, 23);
  await give(keeper, 'haste', 60, 1);
  const haste = await keeper.mine('stone with haste', stones[1], 0, 17);
  await clear(keeper, 'haste'); await give(keeper, 'mining_fatigue', 60, 0);
  const fatigue = await keeper.mine('stone with fatigue', stones[2], 0, 75);
  await clear(keeper, 'mining_fatigue');
  assert.ok(haste.ms < plain.ms && plain.ms < fatigue.ms);
  checks.digging_ms = {plain: plain.ms, haste: haste.ms, fatigue: fatigue.ms};

  // A bare hand deals 1, 7 with Strength II, and Resistance II takes 40 % of it.
  await keeper.select(5);
  const hit = async expected => {
    await pause(700); const before = rival.health;
    keeper.client.write('use_entity', {target: rival.id, mouse: 1, sneaking: false});
    await rival.wait(() => rival.health < before, 'a hit of ' + expected);
    assert.ok(Math.abs(before - rival.health - expected) < 1e-4, `${before} -> ${rival.health}, expected ${expected}`);
    return before - rival.health;
  };
  rival.health = 20;
  checks.hits = [await hit(1)];
  await give(keeper, 'strength', 60, 1); checks.hits.push(await hit(7));
  await give(rival, 'resistance', 60, 1); checks.hits.push(await hit(4.2));
  await clear(rival, 'resistance'); await clear(keeper, 'strength');

  // The step that lands does not count: a fall of 12 blocks costs 8, and nothing with Slow Falling.
  const fall = async p => {
    await mode(p, 'creative', 1);
    for (let h = 1; h <= 12; h++) { p.move(p.at.x, 64 + h, p.at.z, false); await pause(15); }
    await mode(p, 'survival', 0); const before = p.health;
    for (let h = 11; h > 0; h -= 1) { p.move(p.at.x, 64 + h, p.at.z, false); await pause(60); }
    p.move(p.at.x, 64, p.at.z, true); await pause(400); return before - p.health;
  };
  keeper.health = 20;
  await give(keeper, 'slow_falling', 60, 0);
  checks.slow_fall = await fall(keeper); assert.equal(checks.slow_fall, 0);
  await clear(keeper, 'slow_falling');
  checks.fall = await fall(keeper); assert.ok(Math.abs(checks.fall - 8) < 1e-4, `fall cost ${checks.fall}`);

  // A totem saves from a deadly potion and gives its three effects.
  await mode(rival, 'creative', 1); rival.give(36, 'totem_of_undying'); await rival.select(0); await mode(rival, 'survival', 0);
  let mark = rival.events.length;
  keeper.command('effect give Rival instant_damage 1 3');
  await rival.wait(() => rival.events.slice(mark).some(e => e[0] === 'status' && e[1] === rival.id && e[2] === 35), 'totem');
  await rival.wait(() => rival.events.slice(mark).filter(e => e[0] === 'effect').length >= 3, 'totem effects');
  const totem = rival.events.slice(mark).filter(e => e[0] === 'effect' && e[2] !== effect('InstantDamage')).map(e => [md.effectsArray.find(f => f.id === e[2]).name, e[3], e[4]]).sort();
  assert.deepEqual(totem, [['Absorption', 1, 100], ['FireResistance', 0, 800], ['Regeneration', 1, 900]]);
  checks.totem = totem;

  // Sneaking keeps the invisible flag, for the bystander too.
  await give(keeper, 'invisibility', 60, 0);
  keeper.client.write('entity_action', {entityId: keeper.id, actionId: 0, jumpBoost: 0});
  await rival.wait(() => rival.flags.get(keeper.id) === (0x20 | 0x02), 'sneaking and invisible');
  keeper.client.write('entity_action', {entityId: keeper.id, actionId: 1, jumpBoost: 0});
  await rival.wait(() => rival.flags.get(keeper.id) === 0x20, 'still invisible');
  await clear(keeper, 'invisibility'); await rival.wait(() => rival.flags.get(keeper.id) === 0, 'visible');
  checks.sneaking_and_invisible = true;

  // Effects, a changed base value and health above 20 outlive a restart.
  await give(keeper, 'health_boost', 600, 1); await give(keeper, 'speed', 'infinite', 2);
  keeper.command('attribute Keeper generic.luck base set 3');
  keeper.command('effect give Keeper instant_health 1 3'); await keeper.wait(() => keeper.health === 28, 'full health');
  keeper.client.end(); rival.client.end(); await pause(300);
  await stop(); await start();
  keeper = await join('Keeper'); await pause(400);
  const now = Object.fromEntries(keeper.events.filter(e => e[0] === 'effect').map(e => [md.effectsArray.find(f => f.id === e[2]).name, [e[3], e[4]]]));
  assert.deepEqual(now.Speed, [2, -1]); assert.equal(now.HealthBoost[0], 1);
  assert.ok(now.HealthBoost[1] > 11000 && now.HealthBoost[1] < 12000, `duration ${now.HealthBoost[1]}`);
  await keeper.wait(() => keeper.health === 28, 'health after the restart');
  const values = Object.fromEntries(keeper.events.filter(e => e[0] === 'attributes' && e[1] === keeper.id).flatMap(e => e[2]).map(v => [v.key, v.value]));
  assert.equal(values['generic.luck'], 3);
  checks.restart = {effects: now, luck: values['generic.luck'], health: keeper.health};
  keeper.client.end(); await stop();
  report.ok = true;
} catch (error) {
  report.error = String(error.stack ?? error); process.exitCode = 1;
} finally {
  if (server()?.exitCode === null) await stop().catch(() => server().kill('SIGKILL'));
  report.unavailable = [...new Set(log().split('\n').filter(l => /_unavailable|_failed|incomplete/.test(l)))].slice(0, 20);
  await writeFile(output, JSON.stringify(report, null, 1));
}
console.log(JSON.stringify({ok: report.ok, error: report.error?.slice(0, 900), checks, folder}));
process.exit(process.exitCode ?? 0);
