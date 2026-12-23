//! What is read from where. TVmaze lists every series and says what each is;
//! Wikidata says which number each has elsewhere, who made it, and how it is
//! called in other countries. docs/catalog.md has the terms of both, and
//! why other services are not read.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use torflix_recommend::words::plain_name;

use crate::web::{Trouble, Web};

const TVMAZE: &str = "https://api.tvmaze.com";
const WIKIDATA: &str = "https://query.wikidata.org/sparql";

/// A series as TVmaze lists it, with only what is used.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Listed {
    pub id: u32,
    pub name: String,
    #[serde(default)]
    pub form: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub genres: Vec<String>,
    #[serde(default)]
    pub status: String,
    pub runtime: Option<u32>,
    pub premiered: Option<String>,
    pub ended: Option<String>,
    pub rating: Option<f32>,
    #[serde(default)]
    pub fame: u8,
    pub imdb: Option<u32>,
    pub tvdb: Option<u32>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub updated: i64,
}

#[derive(Deserialize)]
struct Raw {
    id: u32,
    name: Option<String>,
    #[serde(rename = "type")]
    form: Option<String>,
    language: Option<String>,
    #[serde(default)]
    genres: Vec<String>,
    status: Option<String>,
    runtime: Option<u32>,
    #[serde(rename = "averageRuntime")]
    average: Option<u32>,
    premiered: Option<String>,
    ended: Option<String>,
    rating: Option<Rating>,
    #[serde(default)]
    weight: u8,
    network: Option<Channel>,
    #[serde(rename = "webChannel")]
    web: Option<Channel>,
    externals: Option<Externals>,
    summary: Option<String>,
    #[serde(default)]
    updated: i64,
}

#[derive(Deserialize)]
struct Rating {
    average: Option<f32>,
}

#[derive(Deserialize)]
struct Channel {
    country: Option<Country>,
}

#[derive(Deserialize)]
struct Country {
    code: Option<String>,
}

#[derive(Deserialize)]
struct Externals {
    thetvdb: Option<u32>,
    imdb: Option<String>,
}

/// 5753856 for "tt5753856".
pub fn imdb_number(id: &str) -> Option<u32> {
    id.trim().strip_prefix("tt")?.parse().ok()
}

/// Text without its HTML.
pub fn plain(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut inside = false;
    for c in html.chars() {
        match c {
            '<' => inside = true,
            '>' if inside => {
                inside = false;
                out.push(' ');
            }
            c if !inside => out.push(c),
            _ => {}
        }
    }
    for (sign, is) in [
        ("&amp;", "&"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&apos;", "'"),
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
    ] {
        out = out.replace(sign, is);
    }
    let words: Vec<&str> = out.split_whitespace().collect();
    words.join(" ").replace(" .", ".").replace(" ,", ",")
}

impl From<Raw> for Listed {
    fn from(raw: Raw) -> Self {
        let country = |c: &Option<Channel>| c.as_ref()?.country.as_ref()?.code.clone();
        Self {
            id: raw.id,
            name: raw.name.unwrap_or_default().trim().to_owned(),
            form: raw.form.unwrap_or_default(),
            language: raw.language.unwrap_or_default(),
            country: country(&raw.network)
                .or_else(|| country(&raw.web))
                .unwrap_or_default(),
            genres: raw.genres,
            status: raw.status.unwrap_or_default(),
            runtime: raw.average.or(raw.runtime).filter(|m| *m > 0),
            premiered: raw.premiered.filter(|d| d.len() == 10),
            ended: raw.ended.filter(|d| d.len() == 10),
            rating: raw.rating.and_then(|r| r.average),
            fame: raw.weight.min(100),
            imdb: raw
                .externals
                .as_ref()
                .and_then(|e| imdb_number(e.imdb.as_deref()?)),
            tvdb: raw.externals.and_then(|e| e.thetvdb),
            summary: plain(&raw.summary.unwrap_or_default()),
            updated: raw.updated,
        }
    }
}

fn unreadable(what: &str) -> impl Fn(serde_json::Error) -> Trouble + '_ {
    move |e| Trouble::Later(format!("{what} sent something unreadable: {e}"))
}

/// A page of TVmaze's list of every series, or none after the last. A page
/// always holds the same numbers, so what is gone from it was deleted.
pub fn listing(web: &dyn Web, page: u32) -> Result<Option<Vec<Listed>>, Trouble> {
    let page = page.to_string();
    let body = match web.get(&format!("{TVMAZE}/shows"), &[("page", &page)]) {
        Err(Trouble::Missing) => return Ok(None),
        other => other?,
    };
    let raw: Vec<Raw> = serde_json::from_slice(&body).map_err(unreadable("TVmaze"))?;
    let named = raw.into_iter().map(Listed::from);
    Ok(Some(named.filter(|s| !s.name.is_empty()).collect()))
}

/// The numbers one Wikidata item has elsewhere.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Link {
    pub item: String,
    pub tmdb: u64,
    pub maze: Option<u32>,
    pub imdb: Option<u32>,
    pub tvdb: Option<u32>,
}

#[derive(Deserialize)]
struct Answer {
    results: Rows,
}

#[derive(Deserialize)]
struct Rows {
    bindings: Vec<BTreeMap<String, Cell>>,
}

#[derive(Deserialize)]
struct Cell {
    value: String,
}

type Row = BTreeMap<String, Cell>;

fn ask(web: &dyn Web, query: &str) -> Result<Vec<Row>, Trouble> {
    let body = web.get(WIKIDATA, &[("query", query), ("format", "json")])?;
    // An answer that took too long ends in the middle.
    let answer: Answer = serde_json::from_slice(&body).map_err(unreadable("Wikidata"))?;
    Ok(answer.results.bindings)
}

fn cell<'a>(row: &'a Row, name: &str) -> &'a str {
    row.get(name).map_or("", |c| c.value.as_str())
}

fn item(row: &Row) -> String {
    let url = cell(row, "i");
    url.rsplit('/').next().unwrap_or_default().to_owned()
}

/// Every series Wikidata knows TMDB's number of.
pub fn links(web: &dyn Web) -> Result<Vec<Link>, Trouble> {
    let rows = ask(
        web,
        "SELECT ?i ?tmdb ?maze ?imdb ?tvdb WHERE { ?i wdt:P4983 ?tmdb . \
         OPTIONAL { ?i wdt:P8600 ?maze } OPTIONAL { ?i wdt:P345 ?imdb } \
         OPTIONAL { ?i wdt:P4835 ?tvdb } }",
    )?;
    let links = rows.iter().filter_map(|row| {
        Some(Link {
            item: item(row),
            tmdb: cell(row, "tmdb").parse().ok()?,
            maze: cell(row, "maze").parse().ok(),
            imdb: imdb_number(cell(row, "imdb")),
            tvdb: cell(row, "tvdb").parse().ok(),
        })
    });
    Ok(links.collect())
}

/// What Wikidata says of a series beyond its numbers. People and countries
/// are items of their own, whose names are read apart.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Facts {
    /// Its original title first.
    pub names: Vec<String>,
    pub creators: Vec<String>,
    pub cast: Vec<String>,
    pub countries: Vec<String>,
}

/// The name of a person or a country, and of the latter its ISO 3166-1 code.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Label {
    pub name: String,
    pub code: String,
}

/// Items Wikidata's API gives at once.
pub const ITEMS: usize = 50;

#[derive(Deserialize)]
struct Entities {
    #[serde(default)]
    entities: BTreeMap<String, Entity>,
    error: Option<Refusal>,
}

#[derive(Deserialize)]
struct Refusal {
    code: String,
}

#[derive(Deserialize)]
struct Entity {
    #[serde(default)]
    labels: BTreeMap<String, Cell>,
    #[serde(default)]
    claims: BTreeMap<String, Vec<Claim>>,
}

#[derive(Deserialize)]
struct Claim {
    #[serde(default)]
    rank: String,
    mainsnak: Snak,
}

#[derive(Deserialize)]
struct Snak {
    datavalue: Option<Value>,
}

#[derive(Deserialize)]
struct Value {
    value: serde_json::Value,
}

impl Entity {
    /// What is claimed of it: another item, a text, or a plain value.
    fn claimed(&self, property: &str) -> Vec<String> {
        let claims = self.claims.get(property).into_iter().flatten();
        let mut found: Vec<String> = Vec::new();
        for claim in claims.filter(|c| c.rank != "deprecated") {
            let Some(value) = &claim.mainsnak.datavalue else {
                continue;
            };
            let value = &value.value;
            let text = ["id", "text"].iter().find_map(|k| value[*k].as_str());
            if let Some(text) = text.or(value.as_str()).map(str::to_owned)
                && !found.contains(&text)
            {
                found.push(text);
            }
        }
        found
    }
}

fn entities(
    web: &dyn Web,
    items: &[String],
    props: &str,
    languages: &str,
) -> Result<BTreeMap<String, Entity>, Trouble> {
    let ids = items.join("|");
    let body = web.get(
        "https://www.wikidata.org/w/api.php",
        &[
            ("action", "wbgetentities"),
            ("format", "json"),
            // Wikidata says no while it is behind with its own work.
            ("maxlag", "5"),
            ("props", props),
            ("languages", languages),
            ("ids", &ids),
        ],
    )?;
    let got: Entities = serde_json::from_slice(&body).map_err(unreadable("Wikidata"))?;
    match got.error {
        Some(error) => Err(Trouble::Later(format!("Wikidata: {}", error.code))),
        None => Ok(got.entities),
    }
}

/// Facts of up to [`ITEMS`] series. One without any is there too, so that
/// nobody asks for it again. `languages` are those whose names are wanted.
pub fn facts(
    web: &dyn Web,
    items: &[String],
    languages: &[String],
) -> Result<BTreeMap<String, Facts>, Trouble> {
    let got = entities(web, items, "labels|claims", &languages.join("|"))?;
    let of = |item: &String| {
        let Some(entity) = got.get(item) else {
            return Facts::default();
        };
        let labels = entity.labels.values().map(|c| c.value.clone());
        let mut names: Vec<String> = Vec::new();
        // The original title comes before the names given to it elsewhere.
        for name in entity.claimed("P1476").into_iter().chain(labels) {
            if !names.iter().any(|n| plain_name(n) == plain_name(&name)) {
                names.push(name);
            }
        }
        Facts {
            names,
            creators: entity.claimed("P170"),
            cast: entity.claimed("P161"),
            countries: entity.claimed("P495"),
        }
    };
    Ok(items.iter().map(|i| (i.clone(), of(i))).collect())
}

/// Names of up to [`ITEMS`] people and countries.
pub fn labels(web: &dyn Web, items: &[String]) -> Result<BTreeMap<String, Label>, Trouble> {
    // "mul" is a name that is the same in every language.
    let got = entities(web, items, "labels|claims", "en|mul")?;
    let of = |item: &String| {
        let entity = got.get(item);
        let name = |e: &Entity| {
            let some = e.labels.get("en").or_else(|| e.labels.get("mul"));
            some.map(|c| c.value.clone())
        };
        Label {
            name: entity.and_then(name).unwrap_or_default(),
            code: entity
                .and_then(|e| e.claimed("P297").pop())
                .unwrap_or_default(),
        }
    };
    Ok(items.iter().map(|i| (i.clone(), of(i))).collect())
}

/// ISO 639-1 for the names TVmaze gives languages.
pub fn language_code(name: &str) -> &'static str {
    const CODES: &[(&str, &str)] = &[
        ("English", "en"),
        ("Japanese", "ja"),
        ("Korean", "ko"),
        ("Chinese", "zh"),
        ("German", "de"),
        ("French", "fr"),
        ("Spanish", "es"),
        ("Italian", "it"),
        ("Portuguese", "pt"),
        ("Dutch", "nl"),
        ("Swedish", "sv"),
        ("Norwegian", "no"),
        ("Danish", "da"),
        ("Finnish", "fi"),
        ("Icelandic", "is"),
        ("Russian", "ru"),
        ("Ukrainian", "uk"),
        ("Polish", "pl"),
        ("Czech", "cs"),
        ("Slovak", "sk"),
        ("Hungarian", "hu"),
        ("Romanian", "ro"),
        ("Bulgarian", "bg"),
        ("Greek", "el"),
        ("Turkish", "tr"),
        ("Arabic", "ar"),
        ("Hebrew", "he"),
        ("Persian", "fa"),
        ("Hindi", "hi"),
        ("Tamil", "ta"),
        ("Telugu", "te"),
        ("Bengali", "bn"),
        ("Malayalam", "ml"),
        ("Marathi", "mr"),
        ("Kannada", "kn"),
        ("Gujarati", "gu"),
        ("Panjabi", "pa"),
        ("Urdu", "ur"),
        ("Thai", "th"),
        ("Vietnamese", "vi"),
        ("Indonesian", "id"),
        ("Malay", "ms"),
        ("Tagalog", "tl"),
        ("Irish", "ga"),
        ("Welsh", "cy"),
        ("Scottish Gaelic", "gd"),
        ("Catalan", "ca"),
        ("Basque", "eu"),
        ("Galician", "gl"),
        ("Croatian", "hr"),
        ("Serbian", "sr"),
        ("Slovenian", "sl"),
        ("Bosnian", "bs"),
        ("Albanian", "sq"),
        ("Estonian", "et"),
        ("Latvian", "lv"),
        ("Lithuanian", "lt"),
        ("Georgian", "ka"),
        ("Armenian", "hy"),
        ("Azerbaijani", "az"),
        ("Kazakh", "kk"),
        ("Mongolian", "mn"),
        ("Afrikaans", "af"),
        ("Latin", "la"),
        ("Belarusian", "be"),
        ("Uzbek", "uz"),
        ("Luxembourgish", "lb"),
    ];
    let found = CODES.iter().find(|(n, _)| *n == name);
    found.map_or("", |(_, code)| code)
}

/// Torflix's names for TVmaze's genres.
pub fn genres(listed: &Listed) -> Vec<String> {
    let mut names: Vec<&str> = Vec::new();
    let form = match listed.form.as_str() {
        "Animation" => "Animation",
        "Documentary" => "Documentary",
        "Reality" => "Reality",
        _ => "",
    };
    for genre in listed.genres.iter().map(String::as_str).chain([form]) {
        let name = match genre {
            "Science-Fiction" => "Science Fiction",
            "Anime" => "Animation",
            "Children" => "Family",
            "Espionage" => "Thriller",
            "Supernatural" => "Fantasy",
            "Legal" | "Medical" => "Drama",
            "" => continue,
            other => other,
        };
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names.into_iter().map(str::to_owned).collect()
}
