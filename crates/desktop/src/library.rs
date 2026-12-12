//! The works shown on Home. Inputs from the command line are playable.
//! Every other card is a generated sample that exercises layout, long
//! titles, delayed artwork and virtualization until the catalog exists.

use gpui::SharedString;

#[derive(Clone)]
pub struct Work {
    /// Stable within one run. Selects the poster and keys its cache entry.
    pub id: u64,
    pub title: SharedString,
    pub detail: SharedString,
    /// A file, torrent or magnet link. Samples have none.
    pub input: Option<String>,
    /// Seconds played and total, updated live while playing.
    pub played: f64,
    pub duration: Option<f64>,
}

impl Work {
    pub fn progress(&self) -> Option<f32> {
        let total = self.duration.filter(|d| *d > 0.)?;
        Some((self.played / total).clamp(0., 1.) as f32)
    }

    /// The accessible name: the full title, never the truncated one.
    pub fn label(&self) -> SharedString {
        let mut label = format!("{}, {}", self.title, self.detail);
        if let Some(progress) = self.progress() {
            label += &format!(", {:.0}% watched", progress * 100.);
        }
        if self.input.is_none() {
            label += ", sample";
        }
        label.into()
    }
}

pub struct ShelfData {
    pub title: &'static str,
    pub works: Vec<Work>,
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
        title: title.to_owned().into(),
        detail: detail.into(),
        input: None,
        played: 0.,
        duration: None,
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
    let name = std::path::Path::new(input)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| input.to_owned());
    name.trim_end_matches(".mkv")
        .trim_end_matches(".mp4")
        .replace(['.', '_'], " ")
}

pub fn shelves(inputs: &[String], samples: usize) -> Vec<ShelfData> {
    let mut id = 0;
    let mut next = || {
        id += 1;
        id
    };
    let mut continuing: Vec<Work> = inputs
        .iter()
        .map(|input| Work {
            id: next(),
            title: input_title(input).into(),
            detail: if input.starts_with("magnet:") || input.ends_with(".torrent") {
                "Torrent".into()
            } else {
                "Local file".into()
            },
            input: Some(input.clone()),
            played: 0.,
            duration: None,
        })
        .collect();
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
    vec![
        ShelfData {
            title: "Continue Watching",
            works: continuing,
        },
        ShelfData {
            title: "Up Next",
            works: up_next,
        },
        ShelfData {
            title: "Newly Available",
            works: newly,
        },
        ShelfData {
            title: "Coming Soon",
            works: coming,
        },
        ShelfData {
            title: "Recommended",
            works: recommended,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_come_first_and_are_playable() {
        let inputs = ["target/hdr-bars.mkv".to_owned(), "x.torrent".to_owned()];
        let shelves = shelves(&inputs, 50);
        let first = &shelves[0].works;
        assert_eq!(first[0].title, "hdr-bars");
        assert_eq!(first[1].detail, "Torrent");
        assert!(first[..2].iter().all(|w| w.input.is_some()));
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
