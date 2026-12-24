// SPDX-License-Identifier: GPL-2.0-only
//! The world's named loot sequences in `data/random_sequences.dat`, beside the scoreboard.
use super::*;
use mc121_rust::{
    loot::sequences::RandomSequences,
    saved_data::{
        owners::{random_sequences_factory, RANDOM_SEQUENCES},
        DimensionDataStorage,
    },
};

pub(super) fn folder(options: &Options) -> PathBuf {
    main_scoreboard::path(options)
        .parent()
        .expect("scoreboard path has a data folder")
        .to_owned()
}
/// `DimensionDataStorage.computeIfAbsent`: a missing file starts every stream from the seed, and
/// so does an unreadable one, which the next dirty save replaces.
pub(super) fn load(folder: &Path, world_seed: i64) -> Result<RandomSequences> {
    let mut storage = DimensionDataStorage::new(folder);
    let sequences = storage
        .compute_if_absent(&random_sequences_factory(world_seed), RANDOM_SEQUENCES)?
        .clone();
    for reason in storage.diagnostics() {
        eprintln!("{}", json!({"event":"random_sequences_load_failed","reason":reason,"using_defaults":true}));
    }
    Ok(sequences)
}
pub(super) fn save(folder: &Path, sequences: &mut RandomSequences) -> Result<()> {
    if !sequences.is_dirty() {
        return Ok(());
    }
    std::fs::create_dir_all(folder)?;
    let mut storage = DimensionDataStorage::new(folder);
    storage.set(RANDOM_SEQUENCES, sequences.clone());
    storage.save();
    ensure!(
        storage.diagnostics().is_empty(),
        "{}",
        storage.diagnostics().join("; ")
    );
    sequences.clear_dirty();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use mc121_rust::random::RandomSource as _;

    #[test]
    fn sequences_continue_after_reload_and_an_unreadable_file_starts_fresh() {
        let root = std::env::temp_dir().join(format!("random-sequences-{}", std::process::id()));
        let folder = root.join("data");
        let id = "minecraft:chests/simple_dungeon";
        let mut sequences = load(&folder, 42).unwrap();
        save(&folder, &mut sequences).unwrap();
        assert!(!folder.exists(), "a clean object writes nothing");
        sequences.get(id).next_i32();
        save(&folder, &mut sequences).unwrap();
        assert!(!sequences.is_dirty());
        let mut loaded = load(&folder, 42).unwrap();
        assert!(!loaded.is_dirty());
        assert_eq!(loaded.state(id), sequences.state(id));
        assert_eq!(loaded.get(id).next_i64(), sequences.get(id).next_i64());

        let file = folder.join("random_sequences.dat");
        std::fs::write(&file, b"not nbt").unwrap();
        let mut fresh = load(&folder, 42).unwrap();
        assert!(fresh.state(id).is_none() && !fresh.is_dirty());
        save(&folder, &mut fresh).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"not nbt");

        fresh.get(id).next_i32();
        std::fs::remove_dir_all(&folder).unwrap();
        std::fs::write(&folder, b"").unwrap();
        assert!(save(&folder, &mut fresh).is_err());
        assert!(fresh.is_dirty(), "a failed write stays pending");
        std::fs::remove_dir_all(root).unwrap();
    }
}
