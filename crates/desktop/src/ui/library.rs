//! The cards shown on Home. Local files come from the database with the
//! active profile's history. Torrents named on the command line play without
//! saved history until torrent import lands. With `--samples`, generated
//! cards exercise layout, long titles, delayed artwork and virtualization.

use gpui::SharedString;
use torflix_core::{Progress, WorkId, WorkKind};

/// Card IDs at or above this are not database works.
const TRANSIENT: u64 = 1 << 40;

#[derive(Clone)]
pub struct Work {
    /// Stable card ID. Selects the poster and keys its cache entry. For a
    /// saved work it is the work's ID.
    pub id: u64,
    /// The saved work, whose history this card shows.
    pub work: Option<WorkId>,
    pub title: SharedString,
    pub detail: SharedString,
    /// A file, torrent or magnet link. Samples have none.
    pub input: Option<String>,
    /// Seconds played and total, updated live while playing.
    pub played: f64,
    pub duration: Option<f64>,
    pub watched: bool,
}

impl Work {
    pub fn progress(&self) -> Option<f32> {
        let total = self.duration.filter(|d| *d > 0.)?;
        Some((self.played / total).clamp(0., 1.) as f32)
    }

    /// The accessible name: the full title, never the truncated one.
    pub fn label(&self) -> SharedString {
        let mut label = format!("{}, {}", self.title, self.detail);
        if let Some(progress) = self.progress().filter(|p| *p > 0.) {
            label += &format!(", {:.0}% watched", progress * 100.);
        }
        if self.watched {
            label += ", watched";
        }
        if self.input.is_none() {
            label += ", sample";
        }
        label.into()
    }

    fn saved(work: &torflix_core::Work, progress: &Progress) -> Self {
        let WorkKind::LocalFile { path, .. } = &work.kind;
        Self {
            id: work.id.0 as u64,
            work: Some(work.id),
            title: work.title.clone().into(),
            detail: if progress.watched {
                "Local file · Watched".into()
            } else {
                "Local file".into()
            },
            input: Some(path.to_string_lossy().into_owned()),
            played: progress.resume_at(),
            duration: progress.duration_ms.map(|d| d as f64 / 1000.),
            watched: progress.watched,
        }
    }
}

pub struct ShelfData {
    pub title: &'static str,
    pub works: Vec<Work>,
}

/// The active profile's saved works.
#[derive(Default)]
pub struct Saved {
    pub continuing: Vec<(torflix_core::Work, Progress)>,
    pub library: Vec<(torflix_core::Work, Progress)>,
}

/// Titles that stress wrapping, shaping and fallback fonts.
const TITLES: &[&str] = &[
    "Night Train",
    "The Remarkably Long and Winding Account of a Lighthouse Keeper Who Kept Every Letter",
    "Ω",
    "Donaudampfschifffahrtsgesellschaftskapitänsmütze",
    "千と千尋の神隠し",
    "Harbour Lights: Part Two — The Return of the Tide",
    "M",
    "Le Fabuleux Destin d’une Très Longue Phrase Sans Retour à la Ligne",
    "Coastline",
    "A Season of Small Hours (Extended Director’s Cut, Remastered in 4K HDR)",
];

fn sample(id: u64, title: &str, detail: String) -> Work {
    Work {
        id,
        work: None,
        title: title.to_owned().into(),
        detail: detail.into(),
        input: None,
        played: 0.,
        duration: None,
        watched: false,
    }
}

fn input_title(input: &str) -> String {
    if let Some(name) = input
        .strip_prefix("magnet:")
        .and_then(|m| m.split(['?', '&']).find_map(|p| p.strip_prefix("dn=")))
    {
        return name.replace('+', " ");
    }
    if input.starts_with("magnet:") {
        return "Magnet link".into();
    }
    torflix_core::model::title_from_path(std::path::Path::new(input))
}

/// Home's shelves. `transient` inputs play without saved history.
pub fn shelves(saved: &Saved, transient: &[String], samples: usize) -> Vec<ShelfData> {
    let mut id = TRANSIENT;
    let mut next = || {
        id += 1;
        id
    };
    let mut continuing: Vec<Work> = saved
        .continuing
        .iter()
        .map(|(work, progress)| Work::saved(work, progress))
        .collect();
    continuing.extend(transient.iter().map(|input| Work {
        id: next(),
        work: None,
        title: input_title(input).into(),
        detail: if crate::is_torrent(input) {
            "Torrent".into()
        } else {
            "Not saved".into()
        },
        input: Some(input.clone()),
        played: 0.,
        duration: None,
        watched: false,
    }));
    let library: Vec<Work> = saved
        .library
        .iter()
        .map(|(work, progress)| Work::saved(work, progress))
        .collect();
    let mut shelves = Vec::new();
    if samples == 0 {
        if !continuing.is_empty() {
            shelves.push(ShelfData {
                title: "Continue Watching",
                works: continuing,
            });
        }
        shelves.push(ShelfData {
            title: "Library",
            works: library,
        });
        return shelves;
    }
    continuing.extend((0..3).map(|i| {
        let mut work = sample(next(), TITLES[i + 5], format!("S1 E{}", i + 3));
        work.played = 600. * (i + 1) as f64;
        work.duration = Some(2700.);
        work
    }));
    let pick = |i: usize| TITLES[i % TITLES.len()];
    let up_next = (0..8)
        .map(|i| sample(next(), pick(i + 1), format!("S{} E{}", i % 3 + 1, i + 1)))
        .collect();
    let newly = (0..24)
        .map(|i| {
            let quality = ["4K HDR", "1080p", "4K SDR", "720p"][i % 4];
            sample(next(), pick(i + 3), format!("Ready · {quality}"))
        })
        .collect();
    let days = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    let coming = (0..14)
        .map(|i| {
            sample(
                next(),
                pick(i + 7),
                format!("{} {} Jan · Episode {}", days[i % 7], i + 4, i + 1),
            )
        })
        .collect();
    let recommended = (0..samples)
        .map(|i| {
            let n = next();
            let title = format!("{} {}", pick(i), i + 1);
            sample(
                n,
                &title,
                format!("{} · Because you watched Night Train", 1950 + i % 75),
            )
        })
        .collect();
    shelves.push(ShelfData {
        title: "Continue Watching",
        works: continuing,
    });
    shelves.push(ShelfData {
        title: "Up Next",
        works: up_next,
    });
    shelves.push(ShelfData {
        title: "Newly Available",
        works: newly,
    });
    shelves.push(ShelfData {
        title: "Coming Soon",
        works: coming,
    });
    if !library.is_empty() {
        shelves.push(ShelfData {
            title: "Library",
            works: library,
        });
    }
    // The bench and tests scroll the last, largest shelf.
    shelves.push(ShelfData {
        title: "Recommended",
        works: recommended,
    });
    shelves
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn saved_work(
        id: i64,
        title: &str,
        position_ms: u64,
        watched: bool,
    ) -> (torflix_core::Work, Progress) {
        (
            torflix_core::Work {
                id: WorkId(id),
                title: title.into(),
                kind: WorkKind::LocalFile {
                    path: PathBuf::from(format!("/films/{title}.mkv")),
                    size: 1,
                },
            },
            Progress {
                position_ms,
                duration_ms: Some(100_000),
                watched,
                ..Default::default()
            },
        )
    }

    #[test]
    fn saved_works_fill_continue_watching_and_library() {
        let saved = Saved {
            continuing: vec![saved_work(2, "B", 25_000, false)],
            library: vec![
                saved_work(1, "A", 0, true),
                saved_work(2, "B", 25_000, false),
            ],
        };
        let shelves = shelves(&saved, &["x.torrent".into()], 0);
        let titles: Vec<_> = shelves.iter().map(|s| s.title).collect();
        assert_eq!(titles, ["Continue Watching", "Library"]);
        let first = &shelves[0].works;
        assert_eq!(first[0].work, Some(WorkId(2)));
        assert_eq!(first[0].id, 2);
        assert!(first[0].label().contains("25% watched"));
        assert_eq!(first[1].detail, "Torrent");
        assert!(first[1].id > TRANSIENT, "never collides with a work");
        assert!(shelves[1].works[0].label().ends_with(", watched"));
    }

    #[test]
    fn an_empty_library_still_has_a_shelf() {
        let shelves = shelves(&Saved::default(), &[], 0);
        assert_eq!(shelves.len(), 1);
        assert_eq!(shelves[0].title, "Library");
        assert!(shelves[0].works.is_empty());
    }

    #[test]
    fn samples_keep_the_probe_layout() {
        let shelves = shelves(&Saved::default(), &["x.torrent".to_owned()], 50);
        let first = &shelves[0].works;
        assert_eq!(first[0].detail, "Torrent");
        assert!(first[0].input.is_some());
        assert!(
            shelves[1..]
                .iter()
                .flat_map(|s| &s.works)
                .all(|w| w.input.is_none())
        );
        assert_eq!(shelves[4].works.len(), 50);
        let mut ids: Vec<_> = shelves
            .iter()
            .flat_map(|s| &s.works)
            .map(|w| w.id)
            .collect();
        let count = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), count, "ids are unique");
    }

    #[test]
    fn magnet_title_uses_display_name() {
        assert_eq!(
            input_title("magnet:?xt=urn:btih:abc&dn=Night+Train"),
            "Night Train"
        );
        assert_eq!(input_title("magnet:?xt=urn:btih:abc"), "Magnet link");
    }

    #[test]
    fn label_keeps_full_title_and_progress() {
        let mut work = sample(1, TITLES[1], "S1 E1".into());
        work.played = 450.;
        work.duration = Some(1800.);
        let label = work.label();
        assert!(label.starts_with(TITLES[1]));
        assert!(label.contains("25% watched"));
        assert!(label.ends_with("sample"));
    }
}
