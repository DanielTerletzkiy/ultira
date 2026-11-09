//! Prints what Ultira knows about installed IDEs and your projects: `cargo run -p ultira-ide --example scan`.
fn main() {
    let catalog = ultira_ide::Catalog::load();
    for ide in &catalog.installed {
        println!("installed {:6} {} {}", ide.id, ide.name, ide.version.as_deref().unwrap_or(""));
    }
    let root = dirs::home_dir().unwrap().join("Projects");
    for dir in std::fs::read_dir(root).unwrap().flatten().map(|e| e.path()).filter(|p| p.join(".git").exists()) {
        let used: Vec<_> = catalog.used_by(&dir).iter().map(|u| u.ide_id.clone()).collect();
        let pick = catalog.preferred(&dir).map(|(i, s)| format!("{} ({})", i.name, s.map(|s| s.reason).unwrap_or("last used".into())));
        println!("{:40} used={:?} -> {}", dir.file_name().unwrap().to_string_lossy(), used, pick.unwrap_or_default());
    }
}
