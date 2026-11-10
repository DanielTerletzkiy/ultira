//! Prints the repositories Ultira would list: `cargo run -p ultira-git --example discover -- ~/Projects`.
fn main() {
    let roots: Vec<std::path::PathBuf> = std::env::args().skip(1).map(Into::into).collect();
    for path in ultira_git::discover(&roots, 3) {
        println!("{}", path.display());
    }
}
