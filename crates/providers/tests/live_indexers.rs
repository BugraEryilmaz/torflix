//! Reads the indexers of a running Jackett or Prowlarr, and asks each what it
//! supports at the address made for it. It needs one, so it only runs when
//! asked: `TORFLIX_PROGRAM="<address> <key>" cargo test -p torflix-providers
//! --test live_indexers -- --ignored --nocapture`.

use torflix_providers::torznab::Torznab;
use torflix_providers::{Failure, Http, indexers};

#[test]
#[ignore = "needs a running Jackett or Prowlarr"]
fn the_indexers_of_a_real_program_answer_where_they_should() {
    let program = std::env::var("TORFLIX_PROGRAM").expect("TORFLIX_PROGRAM");
    let (address, key) = program.split_once(' ').expect("an address and a key");
    let http = Http::new(None).unwrap();
    let root = indexers::root(address).unwrap();
    let listing = indexers::read(&http, &root, key).unwrap();
    println!("{} at {}", listing.program.name(), listing.root);
    assert!(!listing.indexers.is_empty());
    for indexer in &listing.indexers {
        let url = listing.program.endpoint(&root, &indexer.id);
        let caps = Torznab::new(&http, &url, Some(key.into())).capabilities();
        println!("{} ({}): {caps:?}", indexer.name, indexer.id);
        assert!(caps.is_ok());
    }
    let refused = indexers::read(&http, &root, "wrong").unwrap_err();
    assert!(matches!(refused.failure, Failure::Unauthorized));
}
