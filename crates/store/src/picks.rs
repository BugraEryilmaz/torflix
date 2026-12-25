//! What the recommender chose for a profile, and what TMDB says of titles
//! that are not saved: the cards of suggestions, and descriptions of titles
//! the recommendation model does not know.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use torflix_core::ProfileId;
use torflix_core::policy::suggest::{Key, Tie};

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
    /// What it has to do with them. Before it was told apart, all of it was
    /// said to be a likeness.
    pub tie: Tie,
    /// Of what kind it and they are: "Crime drama".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Why, for a title that none of them speaks for: "Popular in Crime".
    pub note: Option<String>,
    /// What it shares with them: "The time travel of Dark".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    /// How it came to be chosen, as JSON, for whoever wants to know.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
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
        // Without the people on the card, which nobody looks at here.
        for sql in [
            "SELECT name, year, overview, poster, genres FROM title_cards
             WHERE kind = ?1 AND tmdb_id = ?2",
            "SELECT name, year, overview, poster, genres FROM suggestions
             WHERE kind = ?1 AND tmdb_id = ?2 LIMIT 1",
        ] {
            let found = self
                .tx
                .query_row(sql, params![key.0.as_str(), key.1 as i64], |r| {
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
                .optional()?;
            if found.is_some() {
                return Ok(found);
            }
        }
        Ok(None)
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

    /// Of what genres films with a card are.
    pub fn film_genres(&self) -> Result<HashMap<Key, Vec<String>>> {
        let mut query = self
            .tx
            .prepare_cached("SELECT tmdb_id, genres FROM title_cards WHERE kind = 'movie'")?;
        let rows = query.query_map([], |r| {
            let key = (
                torflix_core::catalog::TitleKind::Movie,
                r.get::<_, i64>(0)? as u64,
            );
            Ok((key, home::genres(&r.get::<_, String>(1)?)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// TMDB lets its details be kept for six months at most: drop the cards
    /// fetched before `before_ms`. Those still needed are fetched again.
    pub fn forget_cards(&self, before_ms: i64) -> Result<usize> {
        self.tx.execute(
            "DELETE FROM title_ratings WHERE fetched_ms < ?1",
            [before_ms],
        )?;
        Ok(self
            .tx
            .execute("DELETE FROM title_cards WHERE fetched_ms < ?1", [before_ms])?)
    }

    /// Keep what TMDB's visitors rate titles, with how many of them did.
    pub fn save_ratings(&self, ratings: &[(Key, f32, u32)]) -> Result<()> {
        let mut insert = self.tx.prepare_cached(
            "INSERT OR REPLACE INTO title_ratings (kind, tmdb_id, rating, votes, fetched_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (key, rating, votes) in ratings.iter().filter(|(_, _, votes)| *votes > 0) {
            let (kind, id) = (key.0.as_str(), key.1 as i64);
            insert.execute(params![kind, id, rating, votes, now_ms()])?;
        }
        Ok(())
    }

    pub fn ratings(&self) -> Result<HashMap<Key, (f32, u32)>> {
        let mut query = self
            .tx
            .prepare_cached("SELECT kind, tmdb_id, rating, votes FROM title_ratings")?;
        let rows = query.query_map([], |r| {
            let kind = home::kind(&r.get::<_, String>(0)?)?;
            let key = (kind, r.get::<_, i64>(1)? as u64);
            Ok((key, (r.get(2)?, r.get(3)?)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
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

    /// What a shelf is called, or that its place says it.
    pub fn name_shelf(&self, profile: ProfileId, shelf: &str, title: Option<&str>) -> Result<bool> {
        let old = self.shelf_name(profile, shelf)?;
        if old.as_deref() == title {
            return Ok(false);
        }
        match title {
            Some(title) => self.tx.execute(
                "INSERT OR REPLACE INTO pick_shelves VALUES (?1, ?2, ?3)",
                params![profile.0, shelf, title],
            )?,
            None => self.tx.execute(
                "DELETE FROM pick_shelves WHERE profile_id = ?1 AND shelf = ?2",
                params![profile.0, shelf],
            )?,
        };
        Ok(true)
    }

    pub fn shelf_name(&self, profile: ProfileId, shelf: &str) -> Result<Option<String>> {
        let query = "SELECT title FROM pick_shelves WHERE profile_id = ?1 AND shelf = ?2";
        Ok(self
            .tx
            .query_row(query, params![profile.0, shelf], |r| r.get(0))
            .optional()?)
    }

    /// What the picks were last made from, as [`Self::save_round`] was told.
    pub fn round(&self, profile: ProfileId) -> Result<Option<String>> {
        let query = "SELECT round FROM pick_rounds WHERE profile_id = ?1";
        Ok(self
            .tx
            .query_row(query, [profile.0], |r| r.get(0))
            .optional()?)
    }

    /// Belongs in the transaction that saves the picks. `None` has them made
    /// anew at the next start.
    pub fn save_round(&self, profile: ProfileId, round: Option<&str>) -> Result<()> {
        self.tx.execute(
            "DELETE FROM pick_rounds WHERE profile_id = ?1",
            params![profile.0],
        )?;
        if let Some(round) = round {
            self.tx.execute(
                "INSERT INTO pick_rounds VALUES (?1, ?2)",
                params![profile.0, round],
            )?;
        }
        Ok(())
    }

    /// These stood on Home today. Days long past are forgotten.
    pub fn expose(&self, profile: ProfileId, titles: &[Key], now: i64) -> Result<()> {
        let day = now.div_euclid(86_400_000);
        let mut put = self
            .tx
            .prepare_cached("INSERT OR IGNORE INTO exposures VALUES (?1, ?2, ?3, ?4)")?;
        for key in titles {
            put.execute(params![profile.0, key.0.as_str(), key.1 as i64, day])?;
        }
        self.tx.execute(
            "DELETE FROM exposures WHERE profile_id = ?1 AND day < ?2",
            params![profile.0, day - EXPOSED_DAYS],
        )?;
        Ok(())
    }

    /// The viewer opened a title: it was not passed over.
    pub fn opened(&self, profile: ProfileId, key: Key) -> Result<()> {
        self.tx.execute(
            "DELETE FROM exposures WHERE profile_id = ?1 AND kind = ?2 AND tmdb_id = ?3",
            params![profile.0, key.0.as_str(), key.1 as i64],
        )?;
        Ok(())
    }

    /// On how many days before today each title stood on Home unopened.
    pub fn exposures(&self, profile: ProfileId, now: i64) -> Result<HashMap<Key, u32>> {
        let day = now.div_euclid(86_400_000);
        let mut query = self.tx.prepare_cached(
            "SELECT kind, tmdb_id, count(*) FROM exposures
             WHERE profile_id = ?1 AND day < ?2 GROUP BY kind, tmdb_id",
        )?;
        let rows = query.query_map(params![profile.0, day], |r| {
            let kind = home::kind(&r.get::<_, String>(0)?)?;
            Ok(((kind, r.get::<_, i64>(1)? as u64), r.get(2)?))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn save_comparison(&self, profile: ProfileId, c: &Comparison) -> Result<()> {
        self.tx.execute(
            "INSERT INTO comparisons (profile_id, at_ms, left_method, right_method, left_titles,
                                      right_titles, vote)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                profile.0,
                c.at_ms,
                c.left.method,
                c.right.method,
                serde_json::to_string(&c.left.titles)?,
                serde_json::to_string(&c.right.titles)?,
                c.vote.as_str(),
            ],
        )?;
        Ok(())
    }

    /// The comparisons a profile made, oldest first.
    pub fn comparisons(&self, profile: ProfileId) -> Result<Vec<Comparison>> {
        let mut query = self.tx.prepare_cached(
            "SELECT at_ms, left_method, right_method, left_titles, right_titles, vote
             FROM comparisons WHERE profile_id = ?1 ORDER BY at_ms, id",
        )?;
        let rows = query.query_map([profile.0], |r| {
            let side = |method: usize, titles: usize| -> rusqlite::Result<Side> {
                Ok(Side {
                    method: r.get(method)?,
                    titles: serde_json::from_str(&r.get::<_, String>(titles)?).unwrap_or_default(),
                })
            };
            Ok(Comparison {
                at_ms: r.get(0)?,
                left: side(1, 3)?,
                right: side(2, 4)?,
                vote: Vote::parse(&r.get::<_, String>(5)?),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// TMDB's numbers for IMDb's, 0 where it has none, as far as asked.
    pub fn imdb_links(&self) -> Result<HashMap<u32, u64>> {
        let mut query = self
            .tx
            .prepare_cached("SELECT imdb, tmdb_id FROM imdb_links")?;
        let rows = query.query_map([], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn save_imdb_link(&self, imdb: u32, tmdb: Option<u64>) -> Result<()> {
        self.tx.execute(
            "INSERT OR REPLACE INTO imdb_links VALUES (?1, ?2, ?3)",
            params![imdb, tmdb.unwrap_or(0) as i64, now_ms()],
        )?;
        Ok(())
    }

    /// Like the cards, these are kept for six months at most.
    pub fn forget_imdb_links(&self, before_ms: i64) -> Result<usize> {
        let forget = "DELETE FROM imdb_links WHERE fetched_ms < ?1";
        Ok(self.tx.execute(forget, [before_ms])?)
    }

    /// How many titles the profile has rated, brought in from elsewhere and
    /// stopped, for Settings to say.
    pub fn count_marks(&self, profile: ProfileId) -> Result<MarkCount> {
        Ok(self.tx.query_row(
            "SELECT count(DISTINCT CASE WHEN what IN ('rating', 'opinion') THEN kind || tmdb_id END),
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

/// Days an exposure is remembered.
const EXPOSED_DAYS: i64 = 45;

/// A title of a comparison.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    pub kind: String,
    pub id: u64,
    pub name: String,
}

/// What one way to suggest put forward.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    pub method: String,
    pub titles: Vec<Shown>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Vote {
    Left,
    Right,
    Both,
    Neither,
    Skip,
}

impl Vote {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Both => "both",
            Self::Neither => "neither",
            Self::Skip => "skip",
        }
    }

    fn parse(text: &str) -> Self {
        let all = [Self::Left, Self::Right, Self::Both, Self::Neither];
        all.into_iter()
            .find(|v| v.as_str() == text)
            .unwrap_or(Self::Skip)
    }
}

/// A blind comparison and its answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison {
    pub at_ms: i64,
    pub left: Side,
    pub right: Side,
    pub vote: Vote,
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
            let (film, show) = ((TitleKind::Movie, 1), (TitleKind::Series, 1));
            r.save_ratings(&[(film, 5.5, 900), (show, 9., 0)])?;
            r.save_ratings(&[(film, 6., 1000)])?;
            assert_eq!(r.ratings()?, HashMap::from([(film, (6., 1000))]));
            assert_eq!(r.forget_cards(now_ms() - 1_000)?, 0);
            assert_eq!(r.forget_cards(now_ms() + 1)?, 1);
            assert!(r.ratings()?.is_empty());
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
                    ..Because::default()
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
