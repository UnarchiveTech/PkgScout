#![no_main]

use std::io::{Cursor, Write};
use std::sync::Once;

use libfuzzer_sys::fuzz_target;
use pkgscout_analysis::{
    Analyzer,
    limits::{AnalysisLimits, set_analysis_limits, set_max_extracted_bytes},
};

static INIT: Once = Once::new();

fn init_limits() {
    INIT.call_once(|| {
        set_max_extracted_bytes(|| Some(4 * 1024 * 1024));
        set_analysis_limits(AnalysisLimits {
            max_stack_len: 256,
            max_registry_entries: 512,
            max_fs_nodes: 512,
        });
    });
}

fuzz_target!(|data: &[u8]| {
    init_limits();
    if data.len() < 2 || data.len() > 2 * 1024 * 1024 {
        return;
    }
    let file_name = match data[0] % 5 {
        0 => "fuzz.exe",
        1 => "fuzz.msi",
        2 => "fuzz.msix",
        3 => "fuzz.msixbundle",
        _ => "fuzz.zip",
    };
    let payload = &data[1..];
    let mut cursor = Cursor::new(Vec::with_capacity(payload.len()));
    if cursor.write_all(payload).is_err() {
        return;
    }
    cursor.set_position(0);
    let _ = Analyzer::new(&mut cursor, file_name);
});
