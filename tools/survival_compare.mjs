// SPDX-License-Identifier: GPL-2.0-only
// Plays the same stages with the same two clients on the original 1.21 server and
// on the native one, and compares what the stages return.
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

export const md = minecraftData('1.21');
export const GROUND = 64, TOP = 320, UP = 1;
export const itemName = i => i?.itemCount ? `${md.items[i.itemId].name} ${i.itemCount}` : 'empty';
// Text without tag types, with its fields in a fixed order.
export const plain = tag => Array.isArray(tag) ? tag.map(plain) : tag && typeof tag === 'object'
  ? 'type' in tag && 'value' in tag && typeof tag.type === 'string' ? plain(tag.type === 'list' ? tag.value.value : tag.value)
    : Object.fromEntries(Object.keys(tag).sort().map(key => [key, plain(tag[key])])) : tag;
export const component = (type, data) => ({type, data});

async function record(name, label, port, launch, stages) {
  const folder = await mkdtemp(path.join(tmpdir(), `survival-${name}-${label}-`));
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
      const p = {name, sounds: [], enchantments: [], items: new Map(), orbs: new Map(), slots: {}, chat: [], bar: [], difficulty: [], windows: [], closed: 0, seq: 0, blocks: new Map(), drops: []};
      const client = p.client = mc.createClient({host: '127.0.0.1', port, username: name, auth: 'offline', version: '1.21', hideErrors: true});
      client.on('packet', (d, m) => {
        if (m.name === 'login') { p.id = d.entityId; p.login = d; }
        else if (m.name === 'registry_data' && d.id === 'minecraft:enchantment') p.enchantments = d.entries.map(e => e.key);
        else if (m.name === 'sound_effect' || m.name === 'entity_sound_effect') p.sounds.push(d);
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
      if (process.env.FLOW_STAGES && !process.env.FLOW_STAGES.split(',').includes(name)) return;
      for (const p of [keeper, rival]) { p.items.clear(); p.orbs.clear(); p.chat = []; p.bar = []; p.difficulty = []; p.closed = 0; p.sounds = []; }
      let result; try { result = await act(); } catch (e) { throw Error(`${label} ${name}: ${e.message}`); }
      for (const p of [keeper, rival]) if (p.ended ?? p.error) throw Error(`${label} ${name}: ${JSON.stringify([p.name, p.ended, p.error, p.kicked])} ${log.slice(-1500)}`);
      report[name] = result;
    };

    await stages({label, keeper, rival, stage, until, seen, log: () => log});
    return report;
  } catch (error) { error.report = report; throw error; } finally {
    if (process.env.FLOW_LOGS) await writeFile(path.join(process.env.FLOW_LOGS, `${name}-${label}.log`), log).catch(error => console.error(String(error)));
    server.kill('SIGTERM'); await until(() => false, 'stop', 15000).catch(() => {}); if (server.exitCode === null) server.kill('SIGKILL');
  }
}

// `stages` receives the clients and `stage(name, act)`. Exits the process.
export async function compare(name, ports, stages) {
  const [binary, jar, output, accepted] = process.argv.slice(2);
  if (accepted !== '--accept-eula') throw Error(`usage: ${path.basename(process.argv[1])} BINARY SERVER_JAR OUTPUT --accept-eula`);
  const java = folder => ({command: 'java', args: ['-Xms128M', '-Xmx1024M', '-jar', path.resolve(jar), 'nogui'], ready: 'Done (', cwd: folder});
  const native = (folder, port) => ({command: path.resolve(binary), ready: '"event":"listening"', cwd: process.cwd(), args: ['--allow-offline', '--bind', '127.0.0.1', '--port', String(port),
    '--world', path.join(folder, 'world.json'), '--server-directory', folder, '--view-distance', '2']});
  const only = process.env.FLOW_ONLY;
  const runs = await Promise.allSettled([only !== 'native' && record(name, 'original', ports[0], java, stages), only !== 'original' && record(name, 'native', ports[1], native, stages)]);
  const [original, port] = runs.map(run => run.value || run.reason?.report || {});
  const equal = Object.fromEntries(Object.keys(original).map(stage => [stage, JSON.stringify(original[stage]) === JSON.stringify(port[stage])]));
  await writeFile(path.resolve(output), JSON.stringify({equal, original, native: port}, null, 1) + '\n');
  for (const run of runs) if (run.status === 'rejected') console.error(run.reason.message);
  console.log(JSON.stringify(equal));
  process.exit(runs.every(run => run.status === 'fulfilled') && Object.values(equal).every(Boolean) ? 0 : 1);
}
