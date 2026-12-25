// SPDX-License-Identifier: GPL-2.0-only
// Damage, death and respawn of real clients: a lethal fall, the drops, a second
// death with keepInventory, a sword fight, lava, a restart while dead, a fall into
// shallow water, Fire Protection, cramming, and rules that outlive a restart.
import assert from 'node:assert/strict';
import {writeFile} from 'node:fs/promises';
import path from 'node:path';
import {pause, scratchServer} from './survival_client.mjs';

const [binary, output] = process.argv.slice(2);
assert.ok(output, 'BINARY REPORT');
const {folder, start, stop, join, log, process: server} = await scratchServer({
  binary, port: 25747, operator: 'Keeper', properties: 'gamemode=creative\nspawn-protection=0\ndifficulty=normal\n'});
const report = {ok: false, checks: {}};
const checks = report.checks;
const text = value => JSON.stringify(value);

try {
  await start();
  let keeper = await join('Keeper'), rival = await join('Rival');
  // A first join is one block above the ground, and this client has no gravity.
  const land = async p => { while (p.at.y > 64) { p.move(p.at.x, Math.max(64, p.at.y - .25), p.at.z, p.at.y <= 64.25); await pause(50); } };
  await land(keeper); await land(rival);
  const names = p => p.order.map(e => e[0]);
  const since = (p, mark) => p.order.slice(mark);
  const mode = async (p, name, id) => {
    const mark = p.events.length; keeper.command(`gamemode ${name}` + (p === keeper ? '' : ' Rival'));
    await p.wait(() => p.events.slice(mark).some(e => e[0] === 'game' && e[2] === id), name);
  };
  // `move` has no speed limit of its own; the steps stay below the server's.
  const walk = async (p, x, z) => {
    const from = {...p.at}, steps = Math.max(1, Math.ceil(Math.hypot(x - from.x, z - from.z) / .4));
    for (let n = 1; n <= steps; n++) { p.move(from.x + (x - from.x) * n / steps, from.y, from.z + (z - from.z) * n / steps, true); await pause(50); }
  };
  const fall = async (p, height) => {
    const ground = p.at.y;
    for (let h = 1; h <= height; h++) { p.move(p.at.x, ground + h, p.at.z, false); await pause(15); }
    await mode(p, 'survival', 0);
    for (let h = height - 1; h > 0; h -= 1.5) { p.move(p.at.x, ground + h, p.at.z, false); await pause(25); }
    p.move(p.at.x, ground, p.at.z, true);
  };
  const respawn = async p => {
    const mark = p.order.length; p.client.write('client_command', {actionId: 0});
    await p.wait(() => since(p, mark).some(e => e[0] === 'position'), 'respawn');
    await p.wait(() => p.health > 0, 'health after the respawn');
    return since(p, mark);
  };
  const near = (a, b) => Math.hypot(a.x - b.x, a.z - b.z);

  // First joins and respawns are random; one column keeps the stages apart.
  keeper.command('gamerule spawnRadius 0'); await walk(keeper, 8.5, 8.5);
  await walk(rival, 20.5, 8.5);  // out of reach of the drops

  // A lethal fall. The screen comes first, then the message and the drops.
  keeper.give(36, 'diamond_sword'); keeper.give(37, 'cobblestone', 32); keeper.give(6, 'iron_chestplate'); await pause(200);
  keeper.command('experience add Keeper 100 points'); await keeper.wait(() => keeper.xp === 100, 'experience');
  const died = {...keeper.at};
  let mark = keeper.order.length, other = rival.order.length;
  await fall(keeper, 30);
  await keeper.wait(() => since(keeper, mark).some(e => e[0] === 'death_screen'), 'death screen');
  await keeper.wait(() => keeper.health === 0, 'no health left');
  assert.match(text(since(keeper, mark).find(e => e[0] === 'death_screen')), /death\.(attack\.fall|fell\.accident\.generic)/);
  await rival.wait(() => since(rival, other).some(e => e[0] === 'chat' && text(e).includes('death.')), 'death message');
  assert.ok(rival.events.some(e => e[0] === 'status' && e[1] === keeper.id && e[2] === 3), 'the death event');
  const items = p => [...p.entities.values()].filter(e => e.type === 'item' && e.item).map(e => e.item.name).sort();
  await rival.wait(() => items(rival).length === 3, 'three drops');
  assert.deepEqual(items(rival), ['cobblestone', 'diamond_sword', 'iron_chestplate']);
  // 100 points are level 7 and a part. A death leaves 7 points for a level.
  await rival.wait(() => [...rival.entities.values()].filter(e => e.type === 'experience_orb').reduce((n, e) => n + e.count, 0) > 0, 'orbs');
  await rival.wait(() => !rival.entities.has(keeper.id), 'the body vanishes');
  checks.lethal_fall = {order: names({order: since(keeper, mark)}).filter(n => !['position', 'velocity'].includes(n)), drops: items(rival)};

  // Dead players do nothing.
  keeper.dig(0, {x: Math.floor(died.x) + 1, y: Math.floor(died.y) - 1, z: Math.floor(died.z)}); await pause(300);
  assert.equal(keeper.block({x: Math.floor(died.x) + 1, y: Math.floor(died.y) - 1, z: Math.floor(died.z)}), undefined);
  checks.dead_player_is_ignored = true;

  let order = await respawn(keeper);
  const packet = order.find(e => e[0] === 'respawn')[1];
  assert.ok(packet.worldState?.death ?? packet.death, 'last death location: ' + text(packet));
  assert.equal(order.findIndex(e => e[0] === 'respawn') < order.findIndex(e => e[0] === 'position'), true);
  // The drops may be close enough to be picked up at once, so check what was sent first.
  assert.equal(order.find(e => e[0] === 'experience')[1], 0); assert.equal(order.find(e => e[0] === 'inventory')[1], 0);
  await keeper.wait(() => keeper.health === 20, 'full health');
  await pause(300);
  await rival.wait(() => rival.entities.has(keeper.id), 'the others see the new body');
  const seen = rival.entities.get(keeper.id);
  assert.ok(near(seen, keeper.pos) < .5, `the new body is seen at ${text(seen)}, not ${text(keeper.pos)}`);
  // Drops of a death fly up to several blocks in every direction.
  const carried = () => Object.values(keeper.inv).filter(Boolean).length;
  await keeper.wait(() => items(keeper).length + carried() >= 3, 'the drops are visible again');
  for (const e of [...keeper.entities.values()].filter(e => e.type === 'item')) { await walk(keeper, e.x, e.z); await pause(150); }
  await keeper.wait(() => ['diamond_sword', 'cobblestone', 'iron_chestplate'].every(name => Object.values(keeper.inv).some(i => i?.name === name)), 'own drops picked up');
  // The orbs fly to whoever is closest, from less than eight blocks away.
  await walk(keeper, 8.5, 8.5);
  await keeper.wait(() => keeper.xp + rival.xp === 49, 'all orbs picked up');
  checks.respawn = {position: keeper.pos, experience: [keeper.xp, rival.xp]};

  // keepInventory, and /kill.
  const before = keeper.xp; keeper.command('experience add Keeper 60 points'); await keeper.wait(() => keeper.xp === before + 60, 'more experience');
  keeper.command('gamerule keepInventory true'); await pause(300);
  const kept = text(Object.values(keeper.inv).filter(Boolean).map(i => [i.name, i.count]).sort()), points = keeper.xp;
  mark = keeper.order.length; keeper.command('kill');
  await keeper.wait(() => since(keeper, mark).some(e => e[0] === 'death_screen' && text(e).includes('death.attack.genericKill')), 'killed by command');
  assert.equal(items(rival).length, 0);
  await respawn(keeper); await pause(500);
  assert.equal(text(Object.values(keeper.inv).filter(Boolean).map(i => [i.name, i.count]).sort()), kept); assert.equal(keeper.xp, points);
  checks.keep_inventory = {kept: JSON.parse(kept), experience: points};

  // A sword fight at close range: strong hit, protected time, death with the weapon.
  await mode(rival, 'survival', 0); await mode(keeper, 'creative', 1);
  keeper.give(36, 'diamond_sword'); await keeper.select(0);
  await walk(rival, keeper.at.x + 1.5, keeper.at.z); await walk(keeper, keeper.at.x, keeper.at.z);
  await pause(3500);
  mark = rival.order.length;
  const hit = () => keeper.client.write('use_entity', {target: rival.id, mouse: 1, sneaking: false});
  hit(); await rival.wait(() => rival.health < 20, 'first hit');
  const first = rival.health; hit(); await pause(250); assert.ok(rival.health >= first, 'protected after a hit');
  await rival.wait(() => since(rival, mark).some(e => e[0] === 'velocity' && e[1] === rival.id), 'knockback');
  assert.ok(near(rival.at, keeper.at) < 3, 'distance ' + near(rival.at, keeper.at));
  for (let n = 0; n < 12 && rival.health > 0; n++) { await pause(750); hit(); await pause(100); }
  await rival.wait(() => rival.health === 0, 'defeat');
  assert.match(text(since(rival, mark).find(e => e[0] === 'death_screen')), /death\.attack\.player/);
  checks.melee = {after_first_hit: first};

  // Damage of a creative player is refused.
  assert.equal(keeper.health, 20);

  // The server restarts while one player is dead.
  const owned = p => text(Object.values(p.inv).filter(Boolean).map(i => [i.name, i.count, i.damage]).sort());
  await pause(300); const saved = owned(keeper); await stop(); await start();
  keeper = await join('Keeper'); rival = await join('Rival');
  assert.equal(owned(keeper), saved);
  assert.equal(keeper.xp, points);
  await rival.wait(() => rival.health === 0, 'still dead');
  await respawn(rival); await land(keeper); await land(rival); assert.equal(rival.health, 20);
  checks.restart = {rival: rival.pos, death: text(rival.login).includes('"death"')};

  // Lava kills and sets on fire.
  await mode(rival, 'creative', 1); await walk(rival, 30.5, 8.5);
  rival.give(36, 'lava_bucket'); await rival.select(0); rival.use(90); await rival.acknowledged();
  mark = rival.order.length; await mode(rival, 'survival', 0); rival.move(rival.at.x, rival.at.y, rival.at.z, true);
  await rival.wait(() => since(rival, mark).some(e => e[0] === 'death_screen'), 'death in lava', 20000);
  assert.match(text(since(rival, mark).find(e => e[0] === 'death_screen')), /death\.attack\.(lava|inFire|onFire)/);
  assert.ok(since(rival, mark).filter(e => e[0] === 'damage').length > 2);
  checks.lava = true;

  // The rule survived the restart, so the bucket did too.
  const said = async (p, command, pattern) => { const from = p.order.length; p.command(command); await p.wait(() => since(p, from).some(e => e[0] === 'chat' && pattern.test(text(e))), command); };
  await said(keeper, 'gamerule keepInventory', /keepInventory.*true/);
  await respawn(rival); await land(rival); await pause(3500);

  // Limited crafting is not enforced, but a table still opens.
  const day = value => String(Array.isArray(value) ? BigInt.asIntN(64, (BigInt(value[0]) << 32n) | BigInt(value[1] >>> 0)) : value);
  keeper.command('gamerule doLimitedCrafting true'); keeper.command('gamerule doDaylightCycle false');
  await keeper.wait(() => day(keeper.day).startsWith('-'), 'the sun stands still');
  const table = {x: Math.floor(keeper.at.x) + 1, y: 63, z: Math.floor(keeper.at.z)};
  await keeper.place('crafting_table', table); keeper.give(44, null); await pause(150);
  await keeper.useOn({...table, y: 64}, 1); await keeper.wait(() => keeper.windows.length > 0, 'crafting table');
  keeper.client.write('close_window', {windowId: keeper.windows.at(-1).id}); keeper.command('gamerule doLimitedCrafting false');
  checks.rules = {day: day(keeper.day)};

  // Flowing water less than a block deep breaks a fall.
  await mode(rival, 'creative', 1); await walk(rival, 8.5, 42.5);  // away from the lava
  const pool = {x: Math.floor(rival.at.x), y: 63, z: Math.floor(rival.at.z)};
  rival.give(36, 'water_bucket'); await rival.select(0);
  await walk(rival, pool.x + .5, pool.z + .5); rival.use(90); await rival.acknowledged(); await pause(6000);
  await walk(rival, pool.x + .5, pool.z + 3.5);
  for (let h = 1; h <= 25; h++) { rival.move(rival.at.x, 64 + h, rival.at.z, false); await pause(15); }
  await mode(rival, 'survival', 0); mark = rival.order.length;
  for (let h = 24; h > 0; h -= 1.5) { rival.move(rival.at.x, 64 + h, rival.at.z, false); await pause(25); }
  rival.move(rival.at.x, 64.4, rival.at.z, false); await pause(50); rival.move(rival.at.x, 64, rival.at.z, true); await pause(400);
  checks.shallow_water = {block: rival.block({x: pool.x, y: 64, z: pool.z + 3}) ?? null, landed: rival.at, corrected: since(rival, mark).filter(e => e[0] === 'position').length, damage: since(rival, mark).filter(e => e[0] === 'damage').length};
  assert.ok(checks.shallow_water.block, 'water at the landing'); assert.equal(checks.shallow_water.corrected, 0); assert.equal(checks.shallow_water.damage, 0);

  // Cramming: one other body is enough with a limit of one.
  await mode(keeper, 'survival', 0); keeper.command('gamerule maxEntityCramming 1'); await pause(200);
  await walk(rival, rival.at.x + 12, rival.at.z); await walk(keeper, keeper.at.x, rival.at.z); await walk(keeper, rival.at.x, rival.at.z);  // past the table
  mark = rival.order.length; await rival.wait(() => since(rival, mark).some(e => e[0] === 'damage' && e[1] === rival.id) && rival.health <= 14, 'cramming');
  keeper.command('gamerule maxEntityCramming 24'); await walk(keeper, keeper.at.x, keeper.at.z - 4);
  checks.cramming = rival.health;

  // Fire Protection IV on one piece burns for 40% of the 15 seconds.
  const burn = async armor => {
    await mode(rival, 'creative', 1); rival.give(7, armor ? 'iron_leggings' : null, 1, armor ? {fire_protection: 4} : {}); rival.give(36, 'lava_bucket');
    await rival.select(0); const x = rival.at.x, z = rival.at.z; rival.use(90); await rival.acknowledged(); await pause(100);
    rival.give(36, null); mark = rival.order.length; await mode(rival, 'survival', 0);
    await rival.wait(() => since(rival, mark).some(e => e[0] === 'damage'), 'lava');
    for (let n = 1; n <= 12; n++) { rival.move(x, 64, z + n * .4, true); await pause(50); }
    for (let n = 13; n <= 40; n++) { rival.move(x, 64, z + n * .4, true); await pause(50); }
    const left = rival.order.length; await pause(9000);
    return since(rival, left).filter(e => e[0] === 'damage').length;
  };
  await walk(rival, rival.at.x + 12, rival.at.z);
  checks.fire_protection_hits = await burn(true);
  assert.ok(checks.fire_protection_hits >= 1 && checks.fire_protection_hits <= 5, 'hits after leaving the lava: ' + checks.fire_protection_hits);
  assert.equal(keeper.ended, null); assert.equal(rival.ended, null);
  await stop(); report.ok = true;
} catch (error) {
  report.error = String(error.stack ?? error);
  if (server()?.exitCode === null) await stop().catch(() => {});
}
report.log = log().split('\n').filter(line => /incomplete|unavailable|failed|error|player_died|player_respawned/.test(line)).slice(-40);
report.folder = folder;
await writeFile(path.resolve(output), JSON.stringify(report, null, 1));
console.log(JSON.stringify({ok: report.ok, checks, error: report.error}));
process.exit(report.ok ? 0 : 1);
