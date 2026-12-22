//! IntroDB (introdb.app): where viewers say an episode's intro and end
//! credits are. No key. An episode it does not know answers with nothing in
//! it, not with an error.
use serde::Deserialize;

use crate::{Http, Result};

pub const NAME: &str = "introdb";
const BASE: &str = "https://api.introdb.app";

/// What is known of one episode, in seconds from its start.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Marks {
    /// Where the intro starts and ends.
    pub intro: Option<(f64, f64)>,
    /// Where the end credits start.
    pub credits: Option<f64>,
}

#[derive(Deserialize)]
struct Segments {
    #[serde(default)]
    intro: Option<Segment>,
    #[serde(default)]
    outro: Option<Segment>,
}

#[derive(Deserialize)]
struct Segment {
    start_ms: Option<f64>,
    end_ms: Option<f64>,
}

/// Where the intro and end credits of `episode` (season, number) of the
/// series `imdb` are.
pub fn marks(http: &Http, imdb: &str, episode: (u32, u32)) -> Result<Marks> {
    let request = http.client().get(format!("{BASE}/segments")).query(&[
        ("imdb_id", imdb),
        ("season", &episode.0.to_string()),
        ("episode", &episode.1.to_string()),
    ]);
    Ok(read(http.json(NAME, request)?))
}

fn read(found: Segments) -> Marks {
    Marks {
        intro: found
            .intro
            .and_then(|s| Some((s.start_ms? / 1000., s.end_ms? / 1000.))),
        credits: found.outro.and_then(|s| Some(s.start_ms? / 1000.)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(body: &str) -> Marks {
        read(crate::parse(NAME, body.as_bytes()).unwrap())
    }

    #[test]
    fn an_episodes_marks_are_read() {
        assert_eq!(
            parsed(
                r#"{"imdb_id":"tt0000001","season":1,"episode":2,
                "intro":{"start_sec":61.5,"end_sec":151,"start_ms":61500,"end_ms":151000,
                    "confidence":0.9,"submission_count":4,"updated_at":"2026-01-01T00:00:00Z"},
                "recap":null,
                "outro":{"start_sec":3431,"end_sec":3500,"start_ms":3431000,"end_ms":3500000}}"#
            ),
            Marks {
                intro: Some((61.5, 151.)),
                credits: Some(3431.)
            }
        );
    }

    #[test]
    fn an_unknown_episode_has_none() {
        assert_eq!(
            parsed(r#"{"intro":null,"recap":null,"outro":null}"#),
            Marks::default()
        );
        assert_eq!(parsed("{}"), Marks::default());
        // Half a segment is none.
        assert_eq!(
            parsed(r#"{"intro":{"start_ms":1000,"end_ms":null}}"#),
            Marks::default()
        );
    }
}
