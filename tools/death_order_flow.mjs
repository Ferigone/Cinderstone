// SPDX-License-Identifier: GPL-2.0-only
// The same two deaths and respawns on the original 1.21 server and on the native
// one, seen by the player and by a bystander. Compares the order of the packets.
//
// The original server is not part of this repository. Running it requires
// accepting the Minecraft EULA (https://aka.ms/MinecraftEULA) with --accept-eula.
import mc from 'minecraft-protocol';
import minecraftData from 'minecraft-data';
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {mkdtemp, writeFile} from 'node:fs/promises';
import {tmpdir} from 'node:os';
import path from 'node:path';
import {pause, uuid} from './survival_client.mjs';

const [binary, jar, output, eula] = process.argv.slice(2);
assert.equal(eula, '--accept-eula', 'BINARY SERVER_JAR REPORT --accept-eula');
const md = minecraftData('1.21');

// Packets whose number or moment depends on chunks, clocks and thrown items.
const NOISE = new Set(['map_chunk', 'update_light', 'unload_chunk', 'chunk_batch_start', 'chunk_batch_finished', 'update_time', 'keep_alive',
  'rel_entity_move', 'entity_move_look', 'entity_look', 'entity_head_rotation', 'entity_teleport', 'block_change', 'multi_block_change',
  'acknowledge_player_digging', 'bundle_delimiter', 'ping', 'set_ticking_state', 'step_tick', 'collect', 'advancements', 'unlock_recipes', 'declare_commands',
  'server_data', 'playerlist_header', 'player_info', 'sound_effect']);
// The bystander may collect the orbs, and the player sees it again once its chunk
// has arrived. Neither moment is fixed.
const UNTIMED = {player: /^(spawn_entity|entity_metadata) Watcher/, bystander: /^(experience|entity_metadata Watcher)/};

function summary(name, d, ids) {
  const who = id => ids[id] ?? 'other';
  switch (name) {
    case 'entity_status': return `entity_status ${who(d.entityId)} ${d.entityStatus}`;
    case 'entity_metadata': {
      if (who(d.entityId) === 'other') return null;
      return `entity_metadata ${who(d.entityId)} ` + JSON.stringify(d.metadata.map(m => [m.key, m.value]).sort((a, b) => a[0] - b[0]));
    }
    case 'entity_destroy': { const known = d.entityIds.map(who).filter(w => w !== 'other'); return known.length ? `entity_destroy ${known}` : null; }
    case 'spawn_entity': return d.entityId in ids ? `spawn_entity ${who(d.entityId)}` : null;
    case 'spawn_entity_experience_orb': return null;
    case 'entity_velocity': case 'entity_equipment': case 'entity_update_attributes': return null;
    case 'damage_event': return `damage_event ${who(d.entityId)} type ${d.sourceTypeId}`;
    case 'death_combat_event': return `death_combat_event ${who(d.playerId)}`;
    case 'system_chat': return 'system_chat ' + (JSON.stringify(d.content).match(/(death\.[\w.]+|commands\.[\w.]+)/)?.[1] ?? '');
    case 'update_health': return `update_health ${d.health} ${d.food} ${d.foodSaturation}`;
    case 'experience': return `experience ${d.level} ${d.totalExperience}`;
    case 'game_state_change': return `game_state_change ${d.reason} ${d.gameMode}`;
    case 'respawn': return `respawn keep ${d.copyMetadata} death ${Boolean(d.worldState.death)} mode ${d.worldState.gamemode} previous ${d.worldState.previousGamemode}`;
    case 'window_items': return `window_items ${d.windowId} with ${d.items.filter(i => i?.itemCount).length}`;
    case 'set_slot': return null;
    case 'abilities': return `abilities ${d.flags}`;
    case 'difficulty': return `difficulty ${d.difficulty}`;
    default: return name;
  }
}

async function record(label, port, launch) {
  const folder = await mkdtemp(path.join(tmpdir(), `death-order-${label}-`));
  await writeFile(path.join(folder, 'ops.json'), JSON.stringify([{uuid: uuid('Keeper'), name: 'Keeper', level: 4, bypassesPlayerLimit: false}]));
  await writeFile(path.join(folder, 'eula.txt'), 'eula=true\n');
  await writeFile(path.join(folder, 'server.properties'), Object.entries({
    'server-ip': '127.0.0.1', 'server-port': port, 'online-mode': false, 'enforce-secure-profile': false, 'spawn-protection': 0, 'gamemode': 'creative',
    'view-distance': 2, 'simulation-distance': 2, 'level-type': 'minecraft:flat', 'level-seed': 0, 'generate-structures': false, 'spawn-animals': false,
    'spawn-monsters': false, 'spawn-npcs': false, 'difficulty': 'easy', 'max-tick-time': 60000, 'enable-query': false, 'enable-rcon': false,
    'generator-settings': JSON.stringify({biome: 'minecraft:plains', layers: [{block: 'minecraft:bedrock', height: 1}, {block: 'minecraft:stone', height: 124},
      {block: 'minecraft:dirt', height: 2}, {block: 'minecraft:grass_block', height: 1}]})}).map(([k, v]) => `${k}=${v}\n`).join(''));
  const {command, args, ready, cwd} = launch(folder, port);
  const server = spawn(command, args, {cwd, stdio: ['pipe', 'pipe', 'pipe']});
  let log = ''; server.stdout.on('data', b => log += b); server.stderr.on('data', b => log += b);
  const until = async (test, what, timeout = 20000) => {
    for (const end = Date.now() + timeout; !test(); await pause(10)) {
      if (server.exitCode !== null) throw Error(`${label} exited at ${what}: ${log.slice(-1500)}`);
      if (Date.now() > end) throw Error(`${label} timeout: ${what}`);
    }
  };
  try {
    await until(() => log.includes(ready), 'startup', 120000);
    const ids = {};
    const join = async name => {
      const p = {trace: [], inventory: 0}, client = p.client = mc.createClient({host: '127.0.0.1', port, username: name, auth: 'offline', version: '1.21', hideErrors: true});
      client.on('packet', (d, m) => {
        if (m.name === 'login') { p.id = d.entityId; ids[p.id] = name; }
        if (m.name === 'position') { client.write('teleport_confirm', {teleportId: d.teleportId}); client.write('position_look', {x: d.x, y: d.y, z: d.z, yaw: 0, pitch: 0, onGround: true}); p.at = d; p.placed = true; }
        if (m.name === 'chunk_batch_finished') client.write('chunk_batch_received', {chunksPerTick: 16});
        if (m.state !== 'play' || NOISE.has(m.name)) return;
        const line = summary(m.name, d, ids); if (line) p.trace.push(line);
      });
      client.on('error', e => p.error = String(e)); client.on('end', r => p.ended = String(r));
      // A real client keeps reporting its position. Without it the original
      // server does not look again for entities in chunks that arrived later.
      p.timer = setInterval(() => { if (p.placed && !p.ended) client.write('position', {x: p.at.x, y: p.at.y, z: p.at.z, onGround: true}); }, 200);
      await until(() => p.placed, 'join ' + name);
      return p;
    };
    const keeper = await join('Keeper'), watcher = await join('Watcher');
    await pause(1500);
    const say = async (command, ms = 400) => { keeper.client.write('chat_command', {command}); await pause(ms); };
    ['diamond_sword', 'cobblestone'].forEach((item, n) => keeper.client.write('set_creative_slot', {slot: 36 + n,
      item: {itemCount: 1, itemId: md.itemsByName[item].id, addedComponentCount: 0, removedComponentCount: 0, components: [], removeComponents: []}}));
    await say('experience add Keeper 100 points'); await say('gamemode survival', 1500);
    const report = {};
    const stage = async (name, act, done) => {
      keeper.trace.length = watcher.trace.length = 0; act(); await done(); await pause(1800);
      // The answer to the first position can bring a second one.
      const own = keeper.trace.filter((l, i, all) => !UNTIMED.player.test(l) && (l !== 'position' || all.indexOf(l) === i));
      report[name] = {player: own, bystander: watcher.trace.filter(l => !UNTIMED.bystander.test(l))};
    };
    const kill = () => keeper.client.write('chat_command', {command: 'kill'});
    const respawn = () => { keeper.placed = false; keeper.client.write('client_command', {actionId: 0}); };
    const dead = () => until(() => keeper.trace.some(l => l.startsWith('death_combat_event')), 'death');
    const back = () => until(() => keeper.placed, 'respawn');
    // The death that drops something comes last, and without experience: who
    // collects drops and orbs afterwards depends on the random respawn position.
    await say('gamerule keepInventory true');
    await stage('death_keep_inventory', kill, dead); await stage('respawn_keep_inventory', respawn, back);
    await say('gamerule keepInventory false'); await say('experience set Keeper 0 points'); await say('experience set Keeper 0 levels');
    await stage('death', kill, dead); await stage('respawn', respawn, back);
    assert.equal(keeper.ended ?? watcher.ended, undefined);
    return report;
  } finally {
    server.kill('SIGTERM'); await until(() => false, 'stop', 15000).catch(() => {}); if (server.exitCode === null) server.kill('SIGKILL');
  }
}

const java = (folder, port) => ({command: 'java', args: ['-Xms128M', '-Xmx1024M', '-jar', path.resolve(jar), 'nogui'], ready: 'Done (', cwd: folder});
const native = (folder, port) => ({command: path.resolve(binary), ready: '"event":"listening"', cwd: process.cwd(), args: ['--allow-offline', '--bind', '127.0.0.1', '--port', String(port),
  '--world', path.join(folder, 'world.json'), '--server-directory', folder, '--view-distance', '2']});
const [original, port] = await Promise.all([record('original', 25751, java), record('native', 25752, native)]);
const equal = Object.fromEntries(Object.keys(original).flatMap(stage => ['player', 'bystander'].map(side =>
  [`${stage}.${side}`, JSON.stringify(original[stage][side]) === JSON.stringify(port[stage][side])])));
await writeFile(path.resolve(output), JSON.stringify({equal, original, native: port}, null, 1));
console.log(JSON.stringify(equal));
process.exit(Object.values(equal).every(Boolean) ? 0 : 1);
