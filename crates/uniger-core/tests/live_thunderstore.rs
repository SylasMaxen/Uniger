//! Checks against the real Thunderstore. Run with `cargo test -- --ignored`.

use std::collections::HashSet;
use uniger_core::ror2;
use uniger_core::thunderstore::{Client, Sort};

#[test]
#[ignore = "downloads from thunderstore.io"]
fn popular_mods_install_from_the_real_site() {
    let dir = tempfile::tempdir().unwrap();
    let client = Client::new(&dir.path().join("cache"));
    let quiet: &(dyn Fn(&str, usize, usize) + Sync) = &|_, _, _| {};
    let index = client.fetch_index(quiet).unwrap();
    assert!(index.packages.len() > 1000);
    assert_eq!(client.cached_index().unwrap().packages.len(), index.packages.len());

    let names: Vec<String> =
        index.search("", Sort::Downloads, 0, 12).0.into_iter().map(|hit| hit.name).collect();
    let mods = index.resolve(&names, &HashSet::new()).unwrap();
    println!("{} packages in the list, installing {}", index.packages.len(), mods.len());
    let profile = dir.path().join("profile");
    ror2::install(&profile, &mods, &index, &client, quiet).unwrap();

    let args = ror2::launch_args(&profile).unwrap();
    println!("{args:?}\n{:?}", ror2::loader_files(&profile).unwrap());
    for file in uniger_core::fsutil::walk_files(&profile).unwrap() {
        println!("{}", file.display());
    }
}
