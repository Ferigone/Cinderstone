// SPDX-License-Identifier: GPL-2.0-only
// Experience, drops and survival rules on the original 1.21 server and on the
// native one: the same actions of the same client, and what it saw of them.
//
// The original server is not part of this repository. Running it requires
// accepting the Minecraft EULA (https://aka.ms/MinecraftEULA) with --accept-eula.
import mc from 'minecraft-protocol';
import minecraftData from 'minecraft-data';
import {spawn} from 'node:child_process';
import {mkdtemp, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {pause, uuid} from './survival_client.mjs';

const [binary, jar, output, accepted] = process.argv.slice(2);
if (accepted !== '--accept-eula') throw Error('usage: survival_rules_flow.mjs BINARY SERVER_JAR OUTPUT --accept-eula');
const md = minecraftData('1.21');
const GROUND = 64, TOP = 320, UP = 1;
const itemName = i => i?.itemCount ? `${md.items[i.itemId].name} ${i.itemCount}` : 'empty';
// Text without tag types, with its fields in a fixed order.
const plain = tag => Array.isArray(tag) ? tag.map(plain) : tag && typeof tag === 'object'
  ? 'type' in tag && 'value' in tag && typeof tag.type === 'string' ? plain(tag.type === 'list' ? tag.value.value : tag.value)
    : Object.fromEntries(Object.keys(tag).sort().map(key => [key, plain(tag[key])])) : tag;
const component = (type, data) => ({type, data});

async function record(label, port, launch) {
  const folder = await mkdtemp(path.join(tmpdir(), `survival-rules-${label}-`));
  await writeFile(path.join(folder, 'ops.json'), JSON.stringify(['Keeper', 'Rival'].map(name => ({uuid: uuid(name), name, level: 4, bypassesPlayerLimit: false}))));
  await writeFile(path.join(folder, 'eula.txt'), 'eula=true\n');
  await writeFile(path.join(folder, 'server.properties'), Object.entries({
    'server-ip': '127.0.0.1', 'server-port': port, 'online-mode': false, 'enforce-secure-profile': false, 'spawn-protection': 0, 'gamemode': 'creative',
    'view-distance': 2, 'simulation-distance': 2, 'level-type': 'minecraft:flat', 'level-seed': 0, 'generate-structures': false, 'spawn-animals': false,
    'spawn-monsters': false, 'spawn-npcs': false, 'difficulty': 'normal', 'max-tick-time': 60000, 'enable-query': false, 'enable-rcon': false,
    'generator-settings': JSON.stringify({biome: 'minecraft:plains', layers: [{block: 'minecraft:bedrock', height: 1}, {block: 'minecraft:stone', height: 124},
      {block: 'minecraft:dirt', height: 2}, {block: 'minecraft:grass_block', height: 1}]})}).map(([k, v]) => `${k}=${v}\n`).join(''));
  const {command, args, ready, cwd} = launch(folder, port);
  const server = spawn(command, args, {cwd, stdio: ['pipe', 'pipe', 'pipe']});
  let log = ''; server.stdout.on('data', b => log += b); server.stderr.on('data', b => log += b);
  const until = async (test, what, timeout = 20000) => {
    for (const end = Date.now() + timeout; !test(); await pause(10)) {
      if (server.exitCode !== null) throw Error(`${label} exited at ${what}: ${log.slice(-1500)}`);
      if (Date.now() > end) throw Error(`${label} timeout: ${what}: ${log.slice(-1500)}`);
    }
  };
  const report = {};
  try {
    await until(() => log.includes(ready), 'startup', 120000);
    const join = async name => {
      const p = {name, items: new Map(), orbs: new Map(), slots: {}, chat: [], bar: [], difficulty: [], windows: [], closed: 0, seq: 0, blocks: new Map(), drops: []};
      const client = p.client = mc.createClient({host: '127.0.0.1', port, username: name, auth: 'offline', version: '1.21', hideErrors: true});
      client.on('packet', (d, m) => {
        if (m.name === 'login') { p.id = d.entityId; p.login = d; }
        else if (m.name === 'spawn_position') p.spawn = d.location;
        else if (m.name === 'position') {
          client.write('teleport_confirm', {teleportId: d.teleportId}); p.first ??= d;
          p.at = {x: d.x, y: d.y, z: d.z}; client.write('position', {...p.at, onGround: d.y === GROUND}); p.placed = true;
        }
        else if (m.name === 'chunk_batch_finished') client.write('chunk_batch_received', {chunksPerTick: 16});
        else if (m.name === 'kick_disconnect') p.kicked = d;
        else if (m.name === 'difficulty') p.difficulty.push([d.difficulty, d.difficultyLocked]);
        else if (m.name === 'system_chat') (d.isActionBar ? p.bar : p.chat).push(plain(d.content));
        else if (m.name === 'spawn_entity') p.items.set(d.entityId, {type: md.entities[d.type]?.name});
        else if (m.name === 'spawn_entity_experience_orb') p.orbs.set(d.entityId, d.count);
        else if (m.name === 'entity_metadata' && p.items.has(d.entityId)) { const s = d.metadata.find(v => v.type === 'item_stack'); if (s) p.items.get(d.entityId).item = itemName(s.value); }
        else if (m.name === 'experience') p.xp = [d.level, d.totalExperience];
        else if (m.name === 'update_health') { p.health = d.health; p.food = d.food; }
        else if (m.name === 'open_window') p.windows.push(d.windowId);
        else if (m.name === 'close_window') p.closed++;
        else if (m.name === 'window_items') { p.state = d.stateId; d.items.forEach((x, n) => p.slots[`${d.windowId}:${n}`] = itemName(x)); }
        else if (m.name === 'set_slot') { p.state = d.stateId; p.slots[`${d.windowId}:${d.slot}`] = itemName(d.item); }
        else if (m.name === 'craft_progress_bar') p.cost = d.value;
        else if (m.name === 'block_change') p.blocks.set(`${d.location.x},${d.location.y},${d.location.z}`, md.blocksByStateId[d.type].name);
        else if (m.name === 'multi_block_change') for (const r of d.records) {
          const v = Number(r), c = d.chunkCoordinates;
          p.blocks.set(`${c.x * 16 + ((v >> 8) & 15)},${c.y * 16 + (v & 15)},${c.z * 16 + ((v >> 4) & 15)}`, md.blocksByStateId[v >>> 12].name);
        }
        else if (m.name === 'death_combat_event') p.dead = true;
      });
      client.on('error', e => p.error = String(e)); client.on('end', r => { p.ended = String(r); clearInterval(p.timer); });
      p.timer = setInterval(() => { if (p.placed && !p.ended && !p.dead) client.write('position', {...p.at, onGround: !p.flying}); }, 200);
      await until(() => p.placed, 'join ' + name);
      // The client has no gravity.
      p.at.y = Math.min(p.at.y, GROUND);
      p.say = async (command, ms = 250) => { client.write('chat_command', {command}); await pause(ms); };
      p.give = async (slot, name, count = 1, components = []) => {
        client.write('set_creative_slot', {slot, item: name ? {itemCount: count, itemId: md.itemsByName[name].id, addedComponentCount: components.length, removedComponentCount: 0, components, removeComponents: []} : {itemCount: 0}});
        await pause(120);
      };
      p.select = async slot => { client.write('held_item_slot', {slotId: slot}); await pause(120); };
      p.click = async (at, direction = UP, ms = 200) => { client.write('block_place', {hand: 0, location: at, direction, cursorX: .5, cursorY: .5, cursorZ: .5, insideBlock: false, sequence: ++p.seq}); await pause(ms); };
      p.block = at => p.blocks.get(`${at.x},${at.y},${at.z}`);
      p.near = (dx, dy, dz) => ({x: Math.floor(p.at.x) + dx, y: GROUND + dy, z: Math.floor(p.at.z) + dz});
      p.window = async (slot, button, mode, ms = 200) => {
        client.write('window_click', {windowId: p.windows.at(-1), stateId: p.state, slot, mouseButton: button, mode, changedSlots: [], cursorItem: {itemCount: 0}}); await pause(ms);
      };
      p.open = async at => { const n = p.windows.length; await p.click(at); await until(() => p.windows.length > n, 'open window'); await pause(150); return p.windows.at(-1); };
      p.leave = async () => { client.write('close_window', {windowId: p.windows.at(-1)}); await pause(150); };
      p.dig = async (at, status = 0, ms = 200) => { client.write('block_dig', {status, location: at, face: UP, sequence: ++p.seq}); await pause(ms); };
      p.revive = async () => { p.dead = p.placed = false; client.write('client_command', {actionId: 0}); await until(() => p.placed, 'respawn'); p.at.y = GROUND; p.flying = false; await pause(400); };
      p.travel = async (dy, step = 8) => { const end = p.at.y + dy; while (p.at.y !== end) { p.at.y += Math.sign(end - p.at.y) * Math.min(step, Math.abs(end - p.at.y)); client.write('position', {...p.at, onGround: false}); await pause(55); } };
      return p;
    };
    const keeper = await join('Keeper'), rival = await join('Rival');
    // Both start in a random column: the second player walks to the first one.
    const goal = {x: keeper.at.x + 3, z: keeper.at.z + 3};
    for (let left; (left = Math.hypot(goal.x - rival.at.x, goal.z - rival.at.z)) > 0; await pause(60)) {
      const share = Math.min(1, 4 / left); rival.at.x += (goal.x - rival.at.x) * share; rival.at.z += (goal.z - rival.at.z) * share;
      if (share === 1) Object.assign(rival.at, goal);
      rival.client.write('position', {...rival.at, onGround: true});
    }
    await pause(1200);
    const seen = () => ({items: [...keeper.items.values()].filter(e => e.type === 'item').map(e => e.item).sort(), orbs: [...keeper.orbs.values()].reduce((a, b) => a + b, 0)});
    const stage = async (name, act) => {
      for (const p of [keeper, rival]) { p.items.clear(); p.orbs.clear(); p.chat = []; p.bar = []; p.difficulty = []; p.closed = 0; }
      let result; try { result = await act(); } catch (e) { throw Error(`${label} ${name}: ${e.message}`); }
      for (const p of [keeper, rival]) if (p.ended ?? p.error) throw Error(`${label} ${name}: ${JSON.stringify([p.name, p.ended, p.error, p.kicked])} ${log.slice(-1500)}`);
      report[name] = result;
    };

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
    return report;
  } catch (error) { error.report = report; throw error; } finally {
    if (process.env.FLOW_LOGS) await writeFile(path.join(process.env.FLOW_LOGS, `rules-${label}.log`), log).catch(error => console.error(String(error)));
    server.kill('SIGTERM'); await until(() => false, 'stop', 15000).catch(() => {}); if (server.exitCode === null) server.kill('SIGKILL');
  }
}

const java = folder => ({command: 'java', args: ['-Xms128M', '-Xmx1024M', '-jar', path.resolve(jar), 'nogui'], ready: 'Done (', cwd: folder});
const native = (folder, port) => ({command: path.resolve(binary), ready: '"event":"listening"', cwd: process.cwd(), args: ['--allow-offline', '--bind', '127.0.0.1', '--port', String(port),
  '--world', path.join(folder, 'world.json'), '--server-directory', folder, '--view-distance', '2']});
const only = process.env.FLOW_ONLY;
const runs = await Promise.allSettled([only !== 'native' && record('original', 25763, java), only !== 'original' && record('native', 25764, native)]);
const [original, port] = runs.map(run => run.value || run.reason?.report || {});
const equal = Object.fromEntries(Object.keys(original).map(stage => [stage, JSON.stringify(original[stage]) === JSON.stringify(port[stage])]));
await writeFile(path.resolve(output), JSON.stringify({equal, original, native: port}, null, 1) + '\n');
for (const run of runs) if (run.status === 'rejected') console.error(run.reason.message);
console.log(JSON.stringify(equal));
process.exit(runs.every(run => run.status === 'fulfilled') && Object.values(equal).every(Boolean) ? 0 : 1);
