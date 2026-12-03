use std::io::Write;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas");
    for (name, schema) in fleet_types::record_schemas() {
        let mut file = std::fs::File::create(root.join(format!("{name}.schema.json")))?;
        serde_json::to_writer_pretty(&mut file, &schema)?;
        file.write_all(b"\n")?;
    }
    Ok(())
}
