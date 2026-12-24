# Running Cinderstone

Cinderstone is a native Rust server for Minecraft Java 1.21, protocol 767.
It is a development implementation with a limited gameplay profile. Running it
does not establish complete vanilla compatibility. See
[CURRENT_WORK.md](CURRENT_WORK.md) for the supported mechanics and remaining gaps.

The project runs locally. The earlier Railway preview is no longer used and there
is no public endpoint to verify.

## Local binary

```sh
cargo build --locked --release
./target/release/mc121-rust --allow-offline --world runtime/world.json
```

This listens on `127.0.0.1:25565` and accepts offline accounts. The
[README](../README.md) lists the other login modes and options. Use a separate
world path for every test run.

## Saved files

These paths belong together and must be preserved together. In the container they
are on the `/data` volume; for a local binary they lie next to the `--world` path:

- `/data/world.json`: native world changes and simulation owners.
- `/data/world.players/`: native player data and statistics.
- `/data/world.entities.native.json`: native entity/source checkpoint paired
  with the world snapshot.

Run one writer for these files. Restoring only one file of a paired checkpoint
can be rejected as an inconsistent save. For backups, stop the server gracefully
and copy all of them.

By default, the container uses `--online-mode`, binds to `0.0.0.0`, and verifies player
sessions through the Mojang session service over outbound HTTPS. Set
`MC_ONLINE_MODE=false` to accept offline accounts instead. The entrypoint then
uses `--allow-offline --allow-public-offline`, explicitly allowing the public
bind address. This mode does not require a verified Mojang session or a valid
Java account.

Offline nicknames are not authenticated: someone using the same name receives
the same name-derived offline UUID. These UUIDs differ from online-account UUIDs;
existing online player data is not migrated automatically when changing modes.
The container includes trusted CA certificates and the OpenSSL runtime. No Java
server process or JAR is included.

## Configuration

The image entrypoint reads the following optional environment variables:

| Variable | Default | Purpose |
| --- | --- | --- |
| `MC_ONLINE_MODE` | `true` | `true` verifies Mojang sessions; `false` accepts offline accounts |
| `MC_BIND` | `0.0.0.0` | Listening interface |
| `MC_PORT` | `25565` | Internal Minecraft TCP port |
| `MC_DATA_DIR` | `/data` | Directory containing the paired native saves |
| `MC_VIEW_DISTANCE` | `2` | Supported range 2–6 |
| `MC_DIFFICULTY` | `easy` | `peaceful`, `easy`, `normal` or `hard` |

If `MC_PORT` changes, publish the new port as well. If `MC_DATA_DIR` changes,
update the persistent volume mount. The standard startup
uses the immutable `/app/fixtures/configuration.json` and sibling `join.json`.
The other generated catalogue files are included in the image and/or binary.

The server's normal shutdown path saves its world and players when it receives
SIGTERM or SIGINT. Allow the draining interval to finish; force termination
can interrupt a save. Startup and runtime failures are written to standard
output/error. A running process alone does not prove that
every gameplay path is supported.

## Local Docker

```sh
docker build -t cinderstone:local .
docker volume create cinderstone-data
docker run --name cinderstone --rm \
  --stop-timeout 60 \
  -p 25565:25565 \
  -v cinderstone-data:/data \
  cinderstone:local
```

Use `docker stop --time 60 cinderstone` to stop it gracefully. Connect a
Java 1.21 client to `localhost:25565`. This command uses the image's default online
authentication. Add `-e MC_ONLINE_MODE=false` before the image name to accept
offline accounts.

The multi-stage build pins Rust 1.99.1 on Debian Trixie. It builds with
`cargo build --locked --release`, uses system OpenSSL 3.2 or newer during compilation, and
copies only the native executable, generated data and entrypoint into the final
image. Java analysis tools, Oracle JARs, local saves and build caches are excluded.

## References

- [Official Rust container images](https://hub.docker.com/_/rust)
