//! LevelDBs with real table files, and damage to them as a power loss leaves it.
#![allow(dead_code)]

use std::fs;
use std::path::Path;

/// A closed LevelDB in `dir` that holds `entries`, and enough else that it has table files.
pub fn database_with_tables(dir: &Path, entries: &[(Vec<u8>, Vec<u8>)]) {
    let options = rusty_leveldb::Options {
        create_if_missing: true,
        write_buffer_size: 4096,
        ..Default::default()
    };
    let mut db = rusty_leveldb::DB::open(dir, options).unwrap();
    for (key, value) in entries {
        db.put(key, value).unwrap();
    }
    for i in 0..400 {
        db.put(format!("zz-filler-{i:05}").as_bytes(), &[b'1'; 64])
            .unwrap();
    }
    db.flush().unwrap();
    db.close().unwrap();
}

/// Rewrites every table file of the LevelDB in `dir`; there must be one.
pub fn change_tables(dir: &Path, change: fn(Vec<u8>) -> Vec<u8>) {
    let mut tables = 0;
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "ldb") {
            fs::write(&path, change(fs::read(&path).unwrap())).unwrap();
            tables += 1;
        }
    }
    assert!(tables > 0, "no table files in {}", dir.display());
}

/// Zeroes a table's last eight bytes, the mark LevelDB ends every table with.
pub fn zero_the_end(mut data: Vec<u8>) -> Vec<u8> {
    let end = data.len();
    data[end - 8..].fill(0);
    data
}

/// Cuts a table off in the middle.
pub fn cut_in_half(mut data: Vec<u8>) -> Vec<u8> {
    data.truncate(data.len() / 2);
    data
}
