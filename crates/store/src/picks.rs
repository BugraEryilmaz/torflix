//! What the recommender chose for a profile, and what TMDB says of titles
//! that are not saved: the cards of suggestions, and descriptions of titles
//! the recommendation model does not know.

use std::collections::HashSet;

use anyhow::Result;
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use torflix_core::ProfileId;
use torflix_core::policy::suggest::Key;

use crate::repo::{Repo, now_ms};
use crate::{TitleRef, home};

/// What TMDB says of a title, as far as suggesting it needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub title: TitleRef,
    /// Directors of a movie, creators of a series.
    pub makers: Vec<String>,
    /// In billing order.
    pub cast: Vec<String>,
    /// ISO 639-1, such as "en".
    pub language: String,
    /// When it first came out, YYYY-MM-DD.
    pub released: Option<String>,
}

/// Why a title was picked: the titles of the history that speak for it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Because {
    /// The strongest first.
    pub names: Vec<String>,
    /// How many there are in all.
    pub speak: usize,
    /// Why, for a title that none of them speaks for: "Popular in Crime".
    pub note: Option<String>,
}

/// One title chosen for a shelf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picked {
    pub key: Key,
    pub name: String,
    pub year: Option<i32>,
    pub because: Because,
}

fn list(names: &[String]) -> String {
    serde_json::to_string(names).expect("names are plain text")
}

const CARD: &str = "kind, tmdb_id, name, year, overview, poster, genres, makers, cast_names, \
                    language, released";

fn card(row: &Row) -> rusqlite::Result<Card> {
    let texts =
        |i: usize| -> rusqlite::Result<Vec<String>> { Ok(home::genres(&row.get::<_, String>(i)?)) };
    Ok(Card {
        title: TitleRef {
            kind: home::kind(&row.get::<_, String>(0)?)?,
            tmdb_id: row.get::<_, i64>(1)? as u64,
            name: row.get(2)?,
            year: row.get(3)?,
            overview: row.get(4)?,
            poster: row.get(5)?,
            genres: texts(6)?,
        },
        makers: texts(7)?,
        cast: texts(8)?,
        language: row.get(9)?,
        released: row.get(10)?,
    })
}

impl Repo<'_> {
    pub fn save_card(&self, card: &Card) -> Result<()> {
        let t = &card.title;
        self.tx.execute(
            &format!(
                "INSERT OR REPLACE INTO title_cards ({CARD}, fetched_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"
            ),
            params![
                t.kind.as_str(),
                t.tmdb_id as i64,
                t.name,
                t.year,
                t.overview,
                t.poster,
                list(&t.genres),
                list(&card.makers),
                list(&card.cast),
                card.language,
                card.released,
                now_ms(),
            ],
        )?;
        Ok(())
    }

    pub fn card(&self, key: Key) -> Result<Option<Card>> {
        Ok(self
            .tx
            .prepare_cached(&format!(
                "SELECT {CARD} FROM title_cards WHERE kind = ?1 AND tmdb_id = ?2"
            ))?
            .query_row(params![key.0.as_str(), key.1 as i64], card)
            .optional()?)
    }

    /// A title that was suggested, as Home shows it: from its card, or from
    /// a list it was on.
    pub fn suggested_title(&self, key: Key) -> Result<Option<TitleRef>> {
        if let Some(card) = self.card(key)? {
            return Ok(Some(card.title));
        }
        Ok(self
            .tx
            .prepare_cached(
                "SELECT name, year, overview, poster, genres FROM suggestions
                 WHERE kind = ?1 AND tmdb_id = ?2 LIMIT 1",
            )?
            .query_row(params![key.0.as_str(), key.1 as i64], |r| {
                Ok(TitleRef {
                    kind: key.0,
                    tmdb_id: key.1,
                    name: r.get(0)?,
                    year: r.get(1)?,
                    overview: r.get(2)?,
                    poster: r.get(3)?,
                    genres: home::genres(&r.get::<_, String>(4)?),
                })
            })
            .optional()?)
    }

    /// Titles with a card.
    pub fn carded(&self) -> Result<HashSet<Key>> {
        let mut query = self
            .tx
            .prepare_cached("SELECT kind, tmdb_id FROM title_cards")?;
        let rows = query.query_map([], |r| {
            Ok((
                home::kind(&r.get::<_, String>(0)?)?,
                r.get::<_, i64>(1)? as u64,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// TMDB lets its details be kept for six months at most: drop the cards
    /// fetched before `before_ms`. Those still needed are fetched again.
    pub fn forget_cards(&self, before_ms: i64) -> Result<usize> {
        Ok(self
            .tx
            .execute("DELETE FROM title_cards WHERE fetched_ms < ?1", [before_ms])?)
    }

    /// Replace what is on a shelf. Returns whether it is any different now.
    pub fn save_picks(&self, profile: ProfileId, shelf: &str, picks: &[Picked]) -> Result<bool> {
        if self.picks(profile, shelf)? == picks {
            return Ok(false);
        }
        self.tx.execute(
            "DELETE FROM picks WHERE profile_id = ?1 AND shelf = ?2",
            params![profile.0, shelf],
        )?;
        let mut insert = self.tx.prepare_cached(
            "INSERT INTO picks (profile_id, shelf, position, kind, tmdb_id, name, year, because)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for (position, pick) in picks.iter().enumerate() {
            insert.execute(params![
                profile.0,
                shelf,
                position as i64,
                pick.key.0.as_str(),
                pick.key.1 as i64,
                pick.name,
                pick.year,
                serde_json::to_string(&pick.because)?,
            ])?;
        }
        Ok(true)
    }

    /// What was chosen for a shelf, best first.
    pub fn picks(&self, profile: ProfileId, shelf: &str) -> Result<Vec<Picked>> {
        let mut query = self.tx.prepare_cached(
            "SELECT kind, tmdb_id, name, year, because FROM picks
             WHERE profile_id = ?1 AND shelf = ?2 ORDER BY position",
        )?;
        let rows = query.query_map(params![profile.0, shelf], |r| {
            Ok(Picked {
                key: (
                    home::kind(&r.get::<_, String>(0)?)?,
                    r.get::<_, i64>(1)? as u64,
                ),
                name: r.get(2)?,
                year: r.get(3)?,
                // One written by a later version: the title still stands.
                because: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// How many titles the profile has rated, brought in from elsewhere and
    /// stopped, for Settings to say.
    pub fn count_marks(&self, profile: ProfileId) -> Result<MarkCount> {
        Ok(self.tx.query_row(
            "SELECT count(DISTINCT CASE WHEN what = 'rating' THEN kind || tmdb_id END),
                    count(DISTINCT CASE WHEN what = 'seen' THEN kind || tmdb_id END),
                    count(DISTINCT CASE WHEN what = 'stopped' THEN kind || tmdb_id END)
             FROM title_marks WHERE profile_id = ?1 AND value > 0",
            [profile.0],
            |r| {
                Ok(MarkCount {
                    rated: r.get::<_, i64>(0)? as usize,
                    seen: r.get::<_, i64>(1)? as usize,
                    stopped: r.get::<_, i64>(2)? as usize,
                })
            },
        )?)
    }
}

/// Titles with each kind of mark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarkCount {
    pub rated: usize,
    pub seen: usize,
    pub stopped: usize,
}

#[cfg(test)]
mod tests {
    use torflix_core::catalog::TitleKind;

    use super::*;
    use crate::{Db, Mark, What};

    fn sample(id: u64) -> Card {
        Card {
            title: TitleRef {
                kind: TitleKind::Series,
                tmdb_id: id,
                name: format!("Show {id}"),
                year: Some(2026),
                overview: "Two detectives, one lighthouse.".into(),
                poster: Some("/poster.jpg".into()),
                genres: vec!["Crime".into(), "Drama".into()],
            },
            makers: vec!["Mae Kerr".into()],
            cast: vec!["Ada Actor".into(), "Bo \"Brisk\" Player".into()],
            language: "en".into(),
            released: Some("2026-11-02".into()),
        }
    }

    #[test]
    fn a_card_is_kept_and_forgotten_in_time() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let key = (TitleKind::Series, 9);
            assert_eq!(r.card(key)?, None);
            r.save_card(&sample(9))?;
            assert_eq!(r.card(key)?, Some(sample(9)));
            assert_eq!(r.card((TitleKind::Movie, 9))?, None);
            assert_eq!(r.suggested_title(key)?, Some(sample(9).title));
            // One that was only listed is known from its list.
            let listed = sample(12).title;
            r.save_suggestions("series:9", std::slice::from_ref(&listed))?;
            assert_eq!(r.suggested_title(listed.key())?, Some(listed));
            assert_eq!(r.suggested_title((TitleKind::Movie, 12))?, None);
            assert_eq!(r.carded()?, HashSet::from([key]));
            assert_eq!(r.forget_cards(now_ms() - 1_000)?, 0);
            assert_eq!(r.forget_cards(now_ms() + 1)?, 1);
            assert!(r.carded()?.is_empty());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn picks_belong_to_a_profile_and_a_shelf() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let (ada, bo) = (r.create_profile("Ada")?.id, r.create_profile("Bo")?.id);
            let pick = |id| Picked {
                key: (TitleKind::Movie, id),
                name: format!("Film {id}"),
                year: None,
                because: Because {
                    names: vec!["Arrival".into(), "Dark".into()],
                    speak: 12,
                    note: None,
                },
            };
            let picks = [pick(3), pick(1), pick(2)];
            assert!(r.save_picks(ada, "for you", &picks)?);
            assert!(!r.save_picks(ada, "for you", &picks)?, "nothing changed");
            assert_eq!(r.picks(ada, "for you")?, picks);
            assert!(r.picks(ada, "new")?.is_empty());
            assert!(r.picks(bo, "for you")?.is_empty());
            assert!(r.save_picks(ada, "for you", &picks[..1])?);
            assert_eq!(r.picks(ada, "for you")?, picks[..1]);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn marks_are_counted_by_title() {
        let mut db = Db::open_in_memory().unwrap();
        db.transaction(|r| {
            let ada = r.create_profile("Ada")?.id;
            let mark = |id, episode, what, value| Mark {
                key: (TitleKind::Series, id),
                episode,
                what,
                value,
                at_ms: 1,
                name: None,
                year: None,
            };
            r.set_mark(ada, &mark(1, None, What::Rating, 8))?;
            r.set_mark(ada, &mark(1, Some((1, 1)), What::Rating, 9))?;
            r.set_mark(ada, &mark(2, None, What::Rating, 0))?;
            r.set_mark(ada, &mark(2, None, What::Seen, 5))?;
            let count = r.count_marks(ada)?;
            assert_eq!((count.rated, count.seen, count.stopped), (1, 1, 0));
            Ok(())
        })
        .unwrap();
    }
}
