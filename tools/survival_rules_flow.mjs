// SPDX-License-Identifier: GPL-2.0-only
// Experience, drops and survival rules on the original 1.21 server and on the
// native one: the same actions of the same client, and what it saw of them.
import {pause} from './survival_client.mjs';
import {compare, component, md, GROUND, TOP, UP} from './survival_compare.mjs';

await compare('rules', [25763, 25764], async ({keeper, rival, stage, until, seen}) => {
  await stage('join', async () => {
    // Both servers choose any safe column within the spawn radius.
    const {x, y, z, yaw, pitch} = keeper.first, spawn = keeper.spawn;
    return {hardcore: keeper.login.isHardcore, limited: keeper.login.doLimitedCrafting, inRadius: Math.abs(Math.floor(x) - spawn.x) <= 10 && Math.abs(Math.floor(z) - spawn.z) <= 10, y, yaw, pitch};
  });
  await stage('difficulty', async () => {
    const send = async (packet, d) => { keeper.client.write(packet, d); await pause(200); };
    await send('set_difficulty', {newDifficulty: 'hard'}); await send('lock_difficulty', {locked: true}); await send('set_difficulty', {newDifficulty: 'easy'});
    await send('lock_difficulty', {locked: false}); await send('set_difficulty', {newDifficulty: 'normal'});
    return {keeper: keeper.difficulty, rival: rival.difficulty};
  });
  await stage('operators hear of commands', async () => {
    await keeper.say('scoreboard objectives add kills dummy'); await keeper.say('team add red'); await keeper.say('gamerule logAdminCommands true');
    // The port still writes the inner text of /scoreboard and /team in English.
    const heard = () => rival.chat.map(line => [line.translate, line.color, line.italic, line.with[0].text]);
    const first = heard(); rival.chat = [];
    await keeper.say('gamerule sendCommandFeedback false'); await keeper.say('scoreboard objectives add more dummy'); await keeper.say('gamerule sendCommandFeedback true');
    return {first, silent: heard()};
  });
  await stage('limited crafting', async () => {
    const result = [], grid = async (name) => { await keeper.give(1, name); await pause(150); result.push([name ?? 'nothing', keeper.slots['0:0']]); };
    await grid('oak_log'); await grid(); await keeper.say('gamerule doLimitedCrafting true');
    await grid('birch_log'); await grid(); await keeper.say('recipe give Keeper minecraft:birch_planks'); await grid('birch_log'); await grid();
    await keeper.say('gamerule doLimitedCrafting false');
    return result;
  });
  await stage('build limit of adventure', async () => {
    const at = keeper.near(3, -1, 0), above = {...at, y: GROUND};
    await keeper.give(36, 'stone', 4, [component('can_place_on', {predicates: [{blockSet: {blockIds: [md.blocksByName.dirt.id]}}], showTooltip: true})]);
    await keeper.give(37, 'stone', 4, [component('can_place_on', {predicates: [{blockSet: {blockIds: [md.blocksByName.grass_block.id]}}], showTooltip: true})]);
    await keeper.say('gamemode adventure'); const result = [];
    for (const slot of [0, 1]) { await keeper.select(slot); await keeper.click(at); result.push([keeper.block(above), keeper.slots[`0:${36 + slot}`]]); }
    await keeper.say('gamemode creative'); await keeper.dig(above);
    return result;
  });
  await stage('anvil', async () => {
    const at = keeper.near(3, -1, 0), anvil = {...at, y: GROUND};
    await keeper.give(36, 'anvil'); await keeper.select(0); await keeper.click(at); await keeper.give(36, 'diamond_pickaxe');
    await keeper.say('gamemode survival'); await keeper.say('experience set Keeper 5 levels');
    await keeper.open(anvil); await keeper.window(30, 0, 1); keeper.client.write('name_item', {name: 'Old Friend'}); await pause(250);
    const cost = keeper.cost, offered = keeper.slots[`${keeper.windows.at(-1)}:2`];
    await keeper.window(2, 0, 1); await pause(200); const xp = keeper.xp; await keeper.leave();
    await keeper.say('experience set Keeper 0 levels'); await keeper.open(anvil); await keeper.window(30, 0, 1); await keeper.window(38, 0, 1); keeper.client.write('name_item', {name: 'Poor'}); await pause(250);
    await keeper.window(2, 0, 1); const poor = keeper.xp; await keeper.leave(); await keeper.say('gamemode creative'); await keeper.dig(anvil);
    return {cost, offered, xp, poor};
  });
  await stage('furnace result thrown', async () => {
    const at = keeper.near(3, -1, 0), furnace = {...at, y: GROUND};
    await keeper.give(36, 'furnace'); await keeper.select(0); await keeper.click(at); await keeper.give(36, 'raw_gold', 2); await keeper.give(37, 'coal', 1);
    await keeper.say('gamemode survival'); await keeper.say('experience set Keeper 0 points');
    const id = await keeper.open(furnace); await keeper.window(30, 0, 1); await keeper.window(31, 0, 1);
    await until(() => keeper.slots[`${id}:2`] === 'gold_ingot 2', 'smelting', 30000);
    const before = keeper.xp?.[1] ?? 0; await keeper.window(2, 1, 4, 400); const thrown = seen(); await pause(2500);
    const gained = (keeper.xp?.[1] ?? 0) - before; await keeper.leave(); await keeper.say('gamemode creative'); await keeper.dig(furnace);
    return {thrown, gained};
  });
  await stage('open chest broken', async () => {
    const at = keeper.near(3, -1, 0), chest = {...at, y: GROUND};
    await keeper.give(36, 'chest'); await keeper.select(0); await keeper.click(at); await keeper.give(36, 'diamond', 3);
    const id = await keeper.open(chest); await keeper.window(54, 0, 1); await rival.open(chest); await keeper.leave(); keeper.items.clear(); rival.closed = 0;
    await keeper.dig(chest); await pause(500);
    return {block: keeper.block(chest), items: seen().items, rivalClosed: rival.closed, id: id > 0};
  });
  await stage('death in lava with containers', async () => {
    const pit = keeper.near(2, -1, 0), base = {...keeper.at};
    await keeper.dig(pit); for (let slot = 9; slot < 45; slot++) if (keeper.slots[`0:${slot}`] !== 'empty') await keeper.give(slot);
    await keeper.give(36, 'lava_bucket'); await keeper.select(0);
    const dx = pit.x + .5 - base.x, dz = pit.z + .5 - base.z, dy = -1 - 1.62;
    const yaw = Math.atan2(-dx, dz) * 180 / Math.PI, pitch = -Math.atan2(dy, Math.hypot(dx, dz)) * 180 / Math.PI;
    keeper.client.write('look', {yaw, pitch, onGround: true}); await pause(100);
    keeper.client.write('use_item', {hand: 0, sequence: ++keeper.seq, rotation: {x: yaw, y: pitch}}); await pause(400);
    const boxed = (name, count) => component('container', {contents: [{itemCount: count, itemId: md.itemsByName[name].id, addedComponentCount: 0, removedComponentCount: 0, components: [], removeComponents: []}]});
    await keeper.give(36, 'chest'); await keeper.give(37, 'furnace'); await keeper.give(38, 'shulker_box', 1, [boxed('netherite_ingot', 5)]);
    await keeper.say('gamemode survival'); await keeper.say('experience set Keeper 0 points'); keeper.items.clear();
    for (const share of [.5, 1]) { keeper.at = {x: base.x + dx * share, y: share === 1 ? GROUND - 1 : GROUND, z: base.z + dz * share}; await pause(150); }
    await until(() => keeper.dead, 'death in lava', 30000); await pause(3500);
    // The box and its content are the only things that tell the servers apart.
    const kinds = [...new Set(seen().items)].filter(item => !item.startsWith('diamond')), chat = keeper.chat.at(-1); await keeper.revive(); await keeper.say('gamemode creative');
    return {kinds, chat};
  });
  await stage('death above the build limit', async () => {
    keeper.flying = true; keeper.client.write('abilities', {flags: 2}); await keeper.give(36, 'diamond', 7); await keeper.give(37, 'stone', 5);
    await keeper.travel(TOP - 3 - GROUND); const high = y => ({x: Math.floor(keeper.at.x) + 1, y, z: Math.floor(keeper.at.z)}), tooHigh = [];
    await keeper.select(1);
    for (const y of [TOP - 1, TOP - 1, TOP]) { keeper.bar = []; await keeper.click(high(y)); tooHigh.push([keeper.block(high(y)), keeper.block(high(y + 1)), keeper.bar]); }
    await keeper.dig(high(TOP - 1)); await keeper.travel(8); await keeper.say('gamemode survival', 60); await keeper.say('experience set Keeper 3 levels', 60);
    keeper.items.clear(); keeper.orbs.clear(); await keeper.say('kill', 700); const dropped = seen(); await keeper.revive();
    return {tooHigh, dropped, xp: keeper.xp};
  });
  for (const keep of [true, false]) await stage(`death with keepInventory ${keep}`, async () => {
    await keeper.say('gamemode creative'); for (const slot of [36, 37, 38]) await keeper.give(slot); await keeper.give(36, 'emerald', 6); await keeper.say('gamemode survival');
    await keeper.say('experience set Keeper 4 levels'); await keeper.say(`gamerule keepInventory ${keep}`); keeper.items.clear(); keeper.orbs.clear();
    await keeper.say('kill', 600); const dropped = seen(); keeper.xp = keeper.slots['0:36'] = null; await keeper.revive();
    return {dropped, held: keep ? keeper.slots['0:36'] : 'not compared', level: keep ? keeper.xp?.[0] : 'not compared'};
  });
  for (const rule of [true, false]) await stage(`mining with doTileDrops ${rule}`, async () => {
    const at = keeper.near(3, -1, 1), ore = {...at, y: GROUND};
    await keeper.say('gamemode creative'); await keeper.give(36, 'nether_quartz_ore'); await keeper.select(0); await keeper.click(at); await keeper.give(36, 'diamond_pickaxe');
    await keeper.say(`gamerule doTileDrops ${rule}`); await keeper.say('gamemode survival'); keeper.items.clear(); keeper.orbs.clear();
    keeper.client.write('block_dig', {status: 0, location: ore, face: UP, sequence: ++keeper.seq}); await pause(900); await keeper.dig(ore, 2, 400);
    const {items, orbs} = seen();
    return {block: keeper.block(ore), items, experience: orbs >= (rule ? 2 : 0) && orbs <= (rule ? 5 : 0)};
  });
});
