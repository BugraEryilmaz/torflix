//! A live search against the Internet Archive and the default PeerTube
//! instances. It needs the network, so it only runs when asked:
//! `cargo test -p torflix-providers --test live_search -- --ignored --nocapture`.

use std::sync::Arc;
use std::time::Duration;

use torflix_core::catalog::TitleKind;
use torflix_core::policy::release::Confidence;
use torflix_providers::Http;
use torflix_providers::search::{Event, Request, Sources, search};

#[test]
#[ignore = "uses the network"]
fn an_open_film_is_found_on_the_validated_providers() {
    let http = Arc::new(Http::new(None).unwrap());
    let sources = Sources {
        archive: true,
        peertube: vec!["video.blender.org".into()],
        ..Default::default()
    };
    let request = Request {
        kind: Some(TitleKind::Movie),
        title: "Sprite Fright".into(),
        year: Some(2021),
        runtime_minutes: Some(10),
        ..Default::default()
    };
    let events = search(http, sources, request, Duration::from_secs(40), |_| false);
    let mut found = Vec::new();
    for event in events {
        match event {
            Event::Results {
                provider,
                candidates,
                elapsed,
            } => {
                println!(
                    "{provider}: {} in {:.1} s",
                    candidates.len(),
                    elapsed.as_secs_f64()
                );
                for c in &candidates {
                    println!("  {:?} {} [{}]", c.confidence, c.name, c.quality());
                }
                found.extend(candidates);
            }
            Event::Failed {
                provider, message, ..
            } => println!("{provider} failed: {message}"),
            Event::Done => break,
        }
    }
    assert!(
        found.iter().any(|c| c.confidence == Confidence::High),
        "no confident match"
    );
}
