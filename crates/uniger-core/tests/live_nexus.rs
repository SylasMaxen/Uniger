//! Checks against the real Nexus Mods. Run with `cargo test -- --ignored`.

use uniger_core::games::GameId;
use uniger_core::nexus::{Nexus, NexusSort};

#[test]
#[ignore = "searches nexusmods.com"]
fn both_games_can_be_searched_on_the_real_site() {
    let nexus = Nexus::default();
    for game in [GameId::EldenRing, GameId::DarkSouls3] {
        for sort in [NexusSort::Downloads, NexusSort::Endorsements, NexusSort::Updated] {
            let all = nexus.search(game, "", sort, 0).unwrap();
            let some = nexus.search(game, "armor", sort, 0).unwrap();
            println!(
                "{game:?} {sort:?}: {} mods, {} for armor, first {:?}",
                all.total, some.total, some.mods[0]
            );
            assert!(some.total > 0 && some.total < all.total);
            assert!(some.mods.iter().all(|m| m.name.to_lowercase().contains("armor")));
        }
    }
}
