include!("../../../platform.rs");

use fleet_types::SessionRecord;

pub fn session_rows_json(
    rows: &[SessionRecord],
    now: u64,
    silence_after: u64,
) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(
        &rows
            .iter()
            .map(|row| row.view(now, silence_after))
            .collect::<Vec<_>>(),
    )
}
