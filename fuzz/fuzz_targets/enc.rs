//! Fuzz the encrypted-session record format: any byte stream fed to the
//! decryptor must produce a clean Result, never a panic (out-of-bounds,
//! integer overflow, or allocation blowup on hostile length fields).

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // The decryptor works on files; materialize the fuzz input behind a
    // throwaway path (one per fuzz binary, single-threaded).
    let dir = std::env::temp_dir().join(format!(
        "sdoc-encfuzz-{}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("fuzz.enc");
    let _ = std::fs::write(&path, data);

    // A key is required; derive it from the input so the fuzzer explores
    // record structure without a hard-coded key.
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut hasher);
    let seed = hasher.finish();
    let key_bytes: [u8; 32] = std::array::from_fn(|i| (seed.rotate_left(i as u32 * 8) >> 8) as u8);
    let key = sdoc_core::encryption::SessionKey::from_bytes(key_bytes);
    let _ = key.decrypt_stream(&path);
    // The v2 parser (header, record kinds, sequence numbers, manifest).
    let _ = key.read_log(&path);
    // Plain-text files (no magic) must be a clean error too.
    let plain = dir.join("plain.enc");
    let _ = std::fs::write(&plain, data);
    let _ = key.decrypt_stream(&plain);
});
