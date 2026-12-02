use anyhow::Result;

use crate::paths;

pub fn show_config_path() -> Result<()> {
    paths::require_unprivileged_user()?;
    let path = paths::default_config_path()?;
    println!("Config: {}", path.display());
    if path.is_file() {
        println!("Exists: yes");
        match std::fs::File::open(&path) {
            Ok(_) => println!("Readable: yes"),
            Err(error) => println!("Readable: no ({error})"),
        }
    } else {
        println!("Exists: no");
        println!("Readable: no");
    }
    Ok(())
}
