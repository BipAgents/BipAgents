//! Offline bench adapter for a synthetic browser. No networking or model.
//! Each JSON line asks for the production probe or supplies a guest observation.
use bipbridge::site_memory::Memory;
use serde_json::{json, Value};
use std::io::{self, BufRead};

fn main() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut memory = Memory::new(dir.path().into());
    for line in io::stdin().lock().lines() {
        let input: Value = serde_json::from_str(&line?)?;
        let reply = if let Some(host) = input["host"].as_str() {
            json!({"probe":memory.probe_navigation(host, r#"JSON.stringify({})"#, None)})
        } else {
            let hint = memory.observe_trip(&input["page"], true, input.get("public_trip"));
            json!({"hint":hint})
        };
        println!("{reply}");
    }
    Ok(())
}
