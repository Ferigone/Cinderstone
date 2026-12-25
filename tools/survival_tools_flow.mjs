// SPDX-License-Identifier: GPL-2.0-only
// Durability, enchantments and tools on the original 1.21 server and on the
// native one. Chances are avoided by levels at which the outcome is certain.
import {pause} from './survival_client.mjs';
import {compare, component, md, plain, GROUND, UP} from './survival_compare.mjs';

const ARMOUR = {helmet: 5, chest: 6, legs: 7, boots: 8};

await compare('tools', [25767, 25768], async ({keeper, rival, stage, until, seen}) => {
  // Enchantments are a synchronized registry: its order comes from the server.
  const ids = p => name => p.enchantments.indexOf('minecraft:' + name);
  const enchanted = (levels, stored = false) => component(stored ? 'stored_enchantments' : 'enchantments',
    {enchantments: Object.entries(levels).map(([name, level]) => ({id: ids(keeper)(name), level})), showTooltip: true});
  const damage = value => component('damage', value);
  // Full stacks by slot, next to the short names the harness keeps.
  for (const p of [keeper, rival]) {
    p.stacks = {}; p.hits = []; p.attributes = {}; p.vertical = []; p.events = [];
    const stack = i => {
      if (!i?.itemCount) return 'empty';
      const facts = [];
      for (const {type, data} of i.components ?? []) {
        if (type === 'damage' || type === 'repair_cost') facts.push(`${type} ${data}`);
        else if (type === 'custom_name') facts.push('name ' + JSON.stringify(plain(data)));
        else if (type.endsWith('enchantments')) facts.push(data.enchantments.map(e => `${p.enchantments[e.id].slice(10)} ${e.level}`).sort().join(', '));
      }
      return [`${md.items[i.itemId].name} ${i.itemCount}`, ...facts.sort()].join('; ');
    };
    p.client.on('packet', (d, m) => {
      if (m.name === 'window_items') { d.items.forEach((x, n) => p.stacks[`${d.windowId}:${n}`] = stack(x)); p.cursor = stack(d.carriedItem); }
      else if (m.name === 'set_slot') { if (d.windowId === -1) p.cursor = stack(d.item); else p.stacks[`${d.windowId}:${d.slot}`] = stack(d.item); }
      else if (m.name === 'damage_event') p.hits.push([d.entityId === keeper.id ? 'keeper' : 'rival', d.sourceTypeId]);
      else if (m.name === 'entity_update_attributes' && d.entityId === p.id) for (const a of d.properties) p.attributes[a.key] = a;
      else if (m.name === 'entity_velocity' && d.entityId === p.id) p.vertical.push(d.velocityY ?? d.velocity?.y);
      else if (m.name === 'world_event') p.events.push([d.effectId, d.data]);
    });
  }
  // Results taken in a menu are not reported for the inventory window, so clear all.
  const clear = async p => { for (let slot = 5; slot < 46; slot++) p.client.write('set_creative_slot', {slot, item: {itemCount: 0}}); await pause(250); };
  const place = async (name, at, dy = 0) => { await keeper.give(36, name); await keeper.select(0); await keeper.click({...at, y: at.y - 1}); await keeper.give(36); return at; };
  const heard = p => p.sounds.map(d => [d.sound?.soundId ?? d.sound?.data?.soundName ?? d.sound, d.soundCategory, d.volume, d.pitch]);
  const move = async (p, x, y, z, onGround, ms = 60) => { p.flying = !onGround; Object.assign(p.at, {x, y, z}); p.client.write('position', {x, y, z, onGround}); await pause(ms); };
  const face = async (p, q) => { await move(p, q.at.x + 1.5, GROUND, q.at.z, true, 200); };

  await stage('enchant command', async () => {
    const out = [];
    const run = async command => { keeper.chat = []; await keeper.say(command); out.push([command, keeper.chat, keeper.stacks['0:36'] ?? 'empty']); };
    await clear(keeper); await keeper.select(0); await run('enchant Keeper sharpness');
    await keeper.give(36, 'diamond_sword');
    for (const rest of ['sharpness 3', 'sharpness 3', 'smite 1', 'unbreaking 9', 'efficiency', 'unbreaking 0', 'unbreaking 2', 'mending']) await run('enchant Keeper ' + rest);
    await keeper.give(36, 'dirt'); await run('enchant Keeper sharpness');
    return out;
  });

  await stage('anvil with enchantments', async () => {
    const at = {...keeper.near(3, 0, 0)}, out = [];
    await clear(keeper);
    const combine = async (label, first, second, name) => {
      await keeper.say('gamemode creative'); await place('anvil', at);
      await keeper.give(37, ...first); await keeper.give(38, ...(second ?? [null])); await keeper.say('experience set Keeper 60 levels');
      await keeper.say('gamemode survival');
      const id = await keeper.open(at); keeper.cost = null;
      // The inventory of an anvil starts at slot 3; hotbar slot 1 is slot 31.
      await keeper.window(31, 0, 1); await keeper.window(32, 0, 1);
      if (name) { keeper.client.write('name_item', {name}); await pause(200); }
      const offered = keeper.stacks[`${id}:2`], cost = keeper.cost; await keeper.window(2, 0, 1); await pause(150);
      out.push([label, cost, offered, keeper.xp?.[0]]); await keeper.leave();
      await keeper.say('gamemode creative'); await keeper.dig(at); await clear(keeper);
    };
    const book = levels => ['enchanted_book', 1, [enchanted(levels, true)]];
    await combine('rename', ['diamond_sword', 1, [enchanted({sharpness: 3, unbreaking: 2})]], null, 'Edge');
    await combine('book', ['diamond_sword', 1, [enchanted({sharpness: 3})]], book({sharpness: 3}));
    await combine('conflict', ['diamond_sword', 1, [enchanted({sharpness: 3})]], book({smite: 2, looting: 2}));
    await combine('only conflict', ['diamond_sword', 1, [enchanted({sharpness: 3})]], book({smite: 5}));
    await combine('books', book({mending: 1}), book({mending: 1, unbreaking: 3}));
    await combine('swords', ['iron_sword', 1, [enchanted({unbreaking: 1}), damage(200)]], ['iron_sword', 1, [enchanted({unbreaking: 1}), damage(200)]]);
    await combine('stone tools', ['stone_axe', 1, [damage(100)]], ['cobblestone', 3]);
    await combine('wooden tools', ['wooden_hoe', 1, [damage(50)]], ['wooden_hoe', 1, [damage(50)]]);
    await combine('shield', ['shield', 1, [damage(300)]], ['birch_planks', 2]);
    await combine('ordinary items', ['dirt', 5], null, 'Soil');
    await combine('same name', ['oak_planks', 1], null, 'Oak Planks');
    await combine('too expensive', ['diamond_sword', 1, [enchanted({sharpness: 3}), component('repair_cost', 63)]], book({sharpness: 3}));
    return out;
  });

  await stage('drag over several slots', async () => {
    const at = {...keeper.near(3, 0, 0)}, out = {};
    for (const [name, base] of [['grindstone', 3], ['loom', 4], ['anvil', 3]]) {
      await place(name, at); await keeper.give(37, 'cobblestone', 12); const id = await keeper.open(at), hot = base + 27;
      // Outside the menu the client keeps the cursor to itself.
      await keeper.window(hot + 1, 0, 0); await keeper.window(-999, 0, 5); for (const n of [4, 2, 3]) await keeper.window(hot + n, 1, 5, 80); await keeper.window(-999, 2, 5, 300);
      out[name] = [1, 2, 3, 4].map(n => keeper.stacks[`${id}:${hot + n}`]); await keeper.leave(); await clear(keeper); await keeper.dig(at);
    }
    return out;
  });

  await stage('thorns', async () => {
    await clear(keeper); await clear(rival); await face(keeper, rival);
    await rival.give(ARMOUR.chest, 'diamond_chestplate', 1, [enchanted({thorns: 7})]); await rival.say('gamemode survival'); await keeper.say('gamemode survival');
    await pause(4500); keeper.hits = []; keeper.events = []; const before = keeper.health;
    keeper.client.write('use_entity', {target: rival.id, mouse: 1, sneaking: false}); await until(() => keeper.health < before, 'thorns'); await pause(300);
    const lost = before - keeper.health, hits = keeper.hits; await keeper.say('gamemode creative'); await rival.say('gamemode creative');
    return {hits: hits.slice(0, 2), lost: lost >= 1 && lost <= 5, worn: rival.stacks['0:6']};
  });

  for (const [name, weapon, height] of [['short fall', ['mace'], 2], ['mace smash', ['mace'], 5], ['mace with density', ['mace', 1, [enchanted({density: 5})]], 5]]) await stage(name, async () => {
    await clear(rival); await clear(keeper); await keeper.give(36, ...weapon); await keeper.select(0); await face(keeper, rival); const {x, z} = keeper.at;
    // Healing from an earlier stage would change the measured health.
    await keeper.say('gamerule naturalRegeneration false');
    await rival.say('effect give Rival minecraft:resistance 60 3'); await rival.say('gamemode survival'); await pause(1500);
    const base = GROUND;
    for (let h = 1; h <= height; h++) await move(keeper, x, base + h, z, false, 60);
    await keeper.say('gamemode survival', 120);
    for (let h = height - .5; h >= .5; h -= .5) await move(keeper, x, base + h, z, false, 50);
    keeper.vertical = []; keeper.sounds = []; keeper.events = []; const full = rival.health, own = keeper.health;
    // A tick between the last step and the hit puts the body on the ground, which
    // decides about a critical hit. Both packets go out together.
    keeper.client.write('position', {x, y: base + .5, z, onGround: false});
    keeper.client.write('use_entity', {target: rival.id, mouse: 1, sneaking: false}); await pause(150);
    await move(keeper, x, base, z, true, 400);
    const result = {lost: Math.fround(full - rival.health), own: own - keeper.health, vertical: keeper.vertical, sounds: heard(keeper).map(s => s[0]), events: keeper.events.filter(e => e[0] === 2013), worn: keeper.stacks['0:36']};
    await keeper.say('gamemode creative'); await rival.say('gamemode creative'); await rival.say('effect clear Rival'); await keeper.say('gamerule naturalRegeneration true'); await pause(300);
    return result;
  });

  await stage('soul speed', async () => {
    await clear(keeper); const at = keeper.near(3, -1, 2), out = [];
    await keeper.dig(at); await keeper.give(36, 'soul_soil'); await keeper.select(0); await keeper.click({...at, y: at.y - 1}); await keeper.give(36);
    // The base value follows sprinting only, so the modifiers tell the state.
    const speed = () => ['generic.movement_speed', 'generic.movement_efficiency'].map(key => (keeper.attributes[key]?.modifiers ?? []).map(m => [String(m.uuid ?? m.id), m.amount, m.operation]));
    await keeper.say('gamemode survival'); out.push(['before', speed()]);
    await move(keeper, at.x + .5, GROUND, at.z + .5, true, 400); out.push(['without boots', speed()]);
    await move(keeper, at.x + 1.5, GROUND, at.z + .5, true, 300); await keeper.say('gamemode creative');
    await keeper.give(ARMOUR.boots, 'diamond_boots', 1, [enchanted({soul_speed: 3})]); await keeper.say('gamemode survival'); out.push(['beside', speed()]);
    await move(keeper, at.x + .5, GROUND, at.z + .5, true, 400); out.push(['on it', speed()]);
    await move(keeper, at.x + 1.5, GROUND, at.z + .5, true, 400); out.push(['left', speed()]);
    await move(keeper, at.x + .5, GROUND, at.z + .5, true, 400); await keeper.say('gamemode creative'); await keeper.give(ARMOUR.boots); await pause(200); out.push(['boots off', speed()]);
    return out;
  });

  await stage('equip sounds', async () => {
    await clear(keeper); await pause(200); keeper.sounds = []; rival.sounds = []; const out = [];
    const wear = async (slot, name) => { rival.sounds = []; await keeper.give(slot, name); await pause(250); out.push([slot, name ?? 'nothing', heard(rival).map(s => s.slice(0, 4))]); };
    await wear(6, 'iron_chestplate'); await wear(6, 'iron_chestplate'); await wear(6, 'diamond_chestplate'); await wear(6); await wear(8, 'leather_boots'); await wear(45, 'shield'); await wear(5, 'carved_pumpkin'); await wear(36, 'iron_helmet');
    return out;
  });

  await stage('silk touch on infested stone', async () => {
    await clear(keeper); const at = await place('infested_stone', keeper.near(2, 0, 1));
    await keeper.give(36, 'diamond_pickaxe', 1, [enchanted({silk_touch: 1})]); await keeper.say('gamemode survival'); keeper.items.clear();
    await keeper.dig(at, 0, 600); await keeper.dig(at, 2, 400); const result = {block: keeper.block(at), items: seen().items, worn: keeper.stacks['0:36']};
    await keeper.say('gamemode creative'); return result;
  });

  await stage('mending', async () => {
    await clear(keeper); const at = await place('nether_quartz_ore', keeper.near(1, 0, 1));
    await keeper.give(36, 'diamond_pickaxe', 1, [enchanted({mending: 1}), damage(500)]); await keeper.say('gamemode survival'); await keeper.say('experience set Keeper 0 points'); keeper.orbs.clear();
    await keeper.dig(at, 0, 900); await keeper.dig(at, 2, 300); await pause(2500);
    const left = Number(/damage (\d+)/.exec(keeper.stacks['0:36'])?.[1]), result = {repaired: 501 - left === 2 * seen().orbs, xp: keeper.xp?.[1]};
    await keeper.say('gamemode creative'); return result;
  });

  await stage('frost walker', async () => {
    await clear(keeper); const {x, z} = keeper.near(0, 0, 0), pool = [];
    for (let dx = 2; dx <= 4; dx++) for (let dz = -1; dz <= 1; dz++) pool.push({x: x + dx, y: GROUND - 1, z: z + dz});
    for (const at of pool) await keeper.dig(at, 0, 60);
    const base = {...keeper.at};
    keeper.client.write('abilities', {flags: 2});
    for (const at of pool) {
      await keeper.give(36, 'water_bucket'); await keeper.select(0);
      await move(keeper, at.x + .5, GROUND, at.z + .5, false, 100);
      keeper.client.write('look', {yaw: 0, pitch: 90, onGround: false}); await pause(60);
      keeper.client.write('use_item', {hand: 0, sequence: ++keeper.seq, rotation: {x: 0, y: 90}}); await pause(80);
    }
    await move(keeper, x + .5, GROUND, z + .5, true);
    await pause(1500); const blocks = () => pool.map(at => keeper.block(at)); const water = blocks();
    await keeper.give(36); await keeper.give(ARMOUR.boots, 'diamond_boots', 1, [enchanted({frost_walker: 2})]); await keeper.say('gamemode survival');
    await move(keeper, x + 1.5, GROUND, z + .5, true, 400); const frozen = blocks();
    await move(keeper, x + 2.5, GROUND, z + .5, true, 300); await move(keeper, base.x - 1, GROUND, base.z, true, 300);
    // Ice melts after it aged four times, in darkness or not, once no ice is around.
    await keeper.say('gamemode creative'); await keeper.give(ARMOUR.boots); await until(() => blocks().every(b => b === 'water'), 'melting', 60000);
    return {water, frozen};
  });
});
