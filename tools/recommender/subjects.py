"""Write crates/recommend/src/subjects.json: what films and series are about, in
the words the catalog describes series with, as TMDB's genres do not tell
superheroes from other action; and crates/recommend/src/genres.json: of what
genres well-known series are, for whoever has no catalog.

    python subjects.py WORK

Asks Wikidata (CC0) once and keeps its answers in WORK/stories. Run it again
now and then, with those removed. A number is a film's, "tv1437" a series'.
"""

import json
import sys
from collections import defaultdict
from pathlib import Path

from stories import ask

# Less known films are many, and seldom suggested.
LEAST_KNOWN = 14
LEAST_KNOWN_SERIES = 8
# Terms of crates/recommend/src/traits.rs, each with Wikidata's genres that mean
# it. "Police procedural film" is not among them: The Godfather is said to be one.
# What a film says of who somebody is, such as whom they love, is left out on
# purpose: nothing here should be guessed from that.
SAME = {
    "superpowers": {
        "Q1535153": "superhero film",
        "Q141622854": "superhero television series",
        "Q7643432": "superhero fiction",
    },
    "time-travel": {
        "Q104765957": "time-travel film",
        "Q104767049": "time-travel television program",
        "Q135937128": "time-travel anime and manga",
    },
    "dystopia": {
        "Q20443008": "dystopian film",
        "Q15062348": "dystopian fiction",
        "Q101071244": "dystopian television series",
        "Q138504282": "dystopian anime and manga",
        "Q1341051": "post-apocalyptic film",
        "Q47009776": "apocalyptic film",
        "Q104123273": "post-apocalyptic television series",
        "Q103016666": "post-apocalyptic anime and manga",
    },
    "survival": {
        "Q15898171": "survival film",
        "Q846544": "disaster film",
    },
    "space": {
        "Q468478": "space opera",
        "Q4235011": "space Western",
    },
    "aliens": {
        "Q2447078": "alien invasion",
    },
    "vampires-and-monsters": {
        "Q2137852": "vampire film",
        "Q1342372": "monster film",
        "Q5258881": "werewolf film",
        "Q3072049": "zombie film",
        "Q1747837": "zombie comedy",
        "Q1065444": "kaiju",
        "Q101893835": "vampire television program",
        "Q101761418": "werewolf television program",
        "Q101856615": "zombie television program",
        "Q123198290": "zombie apocalyptic television program",
        "Q111019582": "vampire anime and manga",
    },
    "ghosts": {
        "Q31888058": "ghost film",
        "Q43911809": "supernatural horror film",
        "Q101860688": "paranormal television program",
    },
    "magic": {
        "Q699": "fairy tale",
        "Q1957385": "cinematic fairy tale",
        "Q130130466": "sword and sorcery film",
        "Q752321": "magical girl anime and manga",
    },
    "serial-killer": {
        "Q853630": "slasher film",
        "Q1332055": "giallo",
    },
    "heist-and-con": {
        "Q496523": "heist film",
    },
    "espionage": {
        "Q2297927": "spy film",
        "Q56320653": "espionage television series",
        "Q20664331": "spy fiction",
    },
    "crime-underworld": {
        "Q7444356": "gangster film",
        "Q5897543": "hood film",
    },
    "detective-work": {
        "Q25533274": "detective film",
        "Q2101714": "police film",
        "Q4984974": "buddy cop film",
        "Q2321734": "police procedural",
        "Q11396323": "police television drama",
        "Q186424": "detective fiction",
        "Q56878968": "detective television series",
    },
    "prison": {
        "Q586250": "prison film",
        "Q583768": "women in prison film",
    },
    "courtroom": {
        "Q3072039": "trial film",
        "Q643873": "legal drama",
        "Q2490520": "legal thriller",
    },
    "war": {
        "Q369747": "war film",
        "Q4774498": "anti-war film",
        "Q116456802": "war drama",
        "Q102245189": "war television series",
    },
    "politics": {
        "Q109733333": "political thriller film",
        "Q2973201": "political film",
        "Q7210294": "political drama",
    },
    "sport": {
        "Q1339864": "sport film",
        "Q895583": "boxing film",
        "Q141819660": "basketball film",
        "Q111278985": "American football film",
        "Q3076696": "association football film",
        "Q2281511": "spokon",
        "Q117830868": "sports drama",
    },
    "music-and-stage": {
        "Q842256": "musical film",
        "Q110593123": "music documentary film",
        "Q430525": "concert film",
        "Q3072043": "dance film",
    },
    "medicine": {
        "Q1786567": "medical drama",
    },
    "true-story": {
        "Q645928": "biographical film",
        "Q622370": "docudrama",
        "Q3541116": "true crime",
    },
    "coming-of-age": {
        "Q102429885": "coming-of-age film",
        "Q1146335": "teen film",
        "Q102430221": "coming-of-age television program",
        "Q775344": "teen drama television",
    },
    "swashbuckling-action": {
        "Q222639": "swashbuckler film",
        "Q2096633": "pirate film",
        "Q22981906": "treasure hunt film",
    },
    "satire": {
        "Q622548": "parody film",
        "Q138603203": "satirical film",
        "Q128758": "satire",
        "Q7225114": "political satire",
        "Q138603206": "satirical television series",
    },
    "noir": {
        "Q2421031": "neo-noir",
        "Q185867": "film noir",
    },
}
# Genres of series as the catalog and TMDB call them, each with Wikidata's.
GENRES = {
    "Action": ["Q343782", "Q15637293", "Q111997258", "Q275934", "Q188473", "Q1762165"],
    "Adventure": ["Q56064758", "Q15712918", "Q111997258", "Q319221", "Q21802675"],
    "Animation": ["Q138600175", "Q11425", "Q2580761", "Q202866", "Q138809439"],
    "Children": ["Q1273568", "Q18022096", "Q27912070", "Q2143665"],
    "Comedy": [
        "Q9335576", "Q170238", "Q157443", "Q15286013", "Q17113138", "Q40831", "Q4765080", "Q7696995",
        "Q859369", "Q860626", "Q136116331", "Q53094", "Q20652466", "Q459435", "Q743934", "Q133308333", "Q135309453",
    ],
    "Crime": [
        "Q9335577", "Q2321734", "Q11396323", "Q959790", "Q186424", "Q56878968", "Q3541116", "Q113485322", "Q138828864",
        "Q5937792", "Q7429985", "Q34487266",
    ],
    "Documentary": ["Q7603925", "Q93204", "Q1760864", "Q133731271", "Q2670855"],
    "Drama": [
        "Q1366112", "Q859369", "Q130232", "Q25372", "Q15637299", "Q775344", "Q7168625", "Q1786567", "Q643873",
        "Q11396323", "Q21010853", "Q3038946", "Q29621749", "Q482612", "Q23739", "Q23745", "Q191489", "Q7210294",
    ],
    "Family": ["Q178840", "Q1361932"],
    "Fantasy": [
        "Q98526245", "Q15637301", "Q5434357", "Q157394", "Q132311", "Q752321", "Q101893835", "Q101761418", "Q794912",
        "Q136353288", "Q1188977",
    ],
    "History": ["Q7168625", "Q20267837", "Q17013749", "Q101240934", "Q22025254", "Q118207612", "Q1196408"],
    "Horror": [
        "Q20220309", "Q12767035", "Q200092", "Q224700", "Q16575965", "Q101856615", "Q123198290", "Q123198315",
    ],
    "Mystery": ["Q101898470", "Q1200678", "Q15637305", "Q6585139", "Q186424", "Q56878968"],
    "Nature": ["Q1760864"],
    "Reality": ["Q182415", "Q1484397", "Q338632", "Q3421644", "Q5227671", "Q111812458", "Q106603795"],
    "Romance": [
        "Q1054574", "Q84270297", "Q860626", "Q3038946", "Q136116331", "Q15637310", "Q19765983", "Q23745", "Q19952572",
        "Q133308333",
    ],
    "Science Fiction": [
        "Q140472311", "Q5366020", "Q4292083", "Q471839", "Q24925", "Q104123273", "Q174526", "Q904447", "Q4235011",
        "Q104767049", "Q101071244", "Q761469",
    ],
    "Talk": ["Q622812", "Q986699"],
    "Thriller": ["Q67175872", "Q182015", "Q2484376", "Q590103", "Q622291", "Q101240755", "Q116161011"],
    "War": ["Q102245189", "Q369747"],
    "Western": ["Q7988576", "Q4235011", "Q116955088"],
}
# Series drawn, whatever genre is written down for them.
DRAWN = "wd:Q581714 wd:Q63952888 wd:Q117467246 wd:Q113671041"
QUERIES = {
    "subjects": f"SELECT ?tmdb ?of WHERE {{ VALUES ?of {{ {' '.join(f'wd:{q}' for own in SAME.values() for q in own)} }} "
    f"?film wdt:P136 ?of ; wdt:P4947 ?tmdb ; wikibase:sitelinks ?links . FILTER(?links >= {LEAST_KNOWN}) }}",
    "of_series": "SELECT ?tmdb ?of WHERE { ?show wdt:P4983 ?tmdb ; wdt:P136 ?of ; wikibase:sitelinks ?links . "
    f"FILTER(?links >= {LEAST_KNOWN_SERIES}) }}",
    "drawn": f"SELECT ?tmdb WHERE {{ VALUES ?is {{ {DRAWN} }} ?show wdt:P4983 ?tmdb ; wdt:P31 ?is ; "
    f"wikibase:sitelinks ?links . FILTER(?links >= {LEAST_KNOWN_SERIES}) }}",
}


def written(name, all_of, order):
    """One line for each word, with the numbers of its titles."""
    line = {word: sorted(all_of[word], key=lambda n: (isinstance(n, str), int(str(n).removeprefix("tv")))) for word in order}
    lines = [f' "{word}": {json.dumps(own)}' for word, own in line.items()]
    path = Path(__file__).parents[2] / "crates/recommend/src" / name
    path.write_text("{\n" + ",\n".join(lines) + "\n}\n", encoding="utf-8", newline="\n")
    print({word: len(own) for word, own in line.items()})


def main():
    folder = Path(sys.argv[1]) / "stories"
    folder.mkdir(exist_ok=True)
    films, series = (ask(folder, name, QUERIES[name]) for name in ("subjects", "of_series"))
    about, genres = defaultdict(set), defaultdict(set)
    for rows, number in ((films, int), (series, lambda n: f"tv{n}")):
        for row in rows:
            of = row["of"].rsplit("/", 1)[1]
            if not row["tmdb"].isdigit():
                continue
            for term, some in SAME.items():
                if of in some:
                    about[term].add(number(row["tmdb"]))
            if number is not int:
                for genre, some in GENRES.items():
                    if of in some:
                        genres[genre].add(int(row["tmdb"]))
    known = set().union(*genres.values())
    for row in ask(folder, "drawn", QUERIES["drawn"]):
        if row["tmdb"].isdigit() and int(row["tmdb"]) in known:
            genres["Animation"].add(int(row["tmdb"]))
    written("subjects.json", about, SAME)
    written("genres.json", genres, GENRES)


if __name__ == "__main__":
    main()
