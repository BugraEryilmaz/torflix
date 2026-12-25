"""Write crates/recommend/src/stories.json: films and series that tell one
story, in the order they came out, so that nobody is sent into the middle of
one; and crates/recommend/src/worlds.json: those that share a world, the first
of it first, so that what is new in one is not shown to who knows none of it.

    python stories.py WORK

Asks Wikidata (CC0) once and keeps its answers in WORK/stories. Every line is
a name for whoever reads the file, then TMDB numbers: 438631 is a film, and
"tv1437" a series. Run it again now and then: what came out since is known
only by its name.
"""

import json
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
from collections import defaultdict
from pathlib import Path

# Longer ones are worlds of many stories, or lists of what a studio made.
LONGEST = 12
# A new start after so many years, unless it keeps the name.
YEARS = 7
# Shorts, holiday specials and other cuts come between the parts.
SHORTEST = 60
LEAST_KNOWN = 8
NOT_STORIES = re.compile(r"\b(list of|films by|in film|universe|phase|infinity|multiverse)\b", re.I)
NOT_PARTS = {
    "Once Upon a Deadpool",
    "Seoul Station",
    "Buzz Lightyear of Star Command: The Adventure Begins",
    "Spider-Man: No Way Home - The More Fun Stuff Version",
    "Mean Girls 2",
}
# Made to be a new beginning, although they keep the name.
STARTS = {"Mad Max: Fury Road", "Jurassic World", "Rise of the Planet of the Apes"}
# A series of which no end is known still runs, if it is not older than this.
RUNS_SINCE = 1985
# Told as one although their names do not say so.
STORIES = {"Unbreakable", "X", "The Dark Knight trilogy", "Star Wars original trilogy"}
FOLLOW = {
    ("The Handmaid's Tale", "The Testaments"),
    ("Avatar: The Last Airbender", "The Legend of Korra"),
    ("Life on Mars", "Ashes to Ashes"),
    ("The Pillars of the Earth", "World Without End"),
    ("The Silence of the Lambs", "Hannibal"),
    ("Pitch Black", "The Chronicles of Riddick"),
    ("Unbreakable", "Split"),
    ("Split", "Glass"),
    ("Train to Busan", "Peninsula"),
    ("Friends", "Friends: The Reunion"),
    ("24", "24: Legacy"),
    ("Avatar: The Last Airbender", "Avatar Aang: The Last Airbender"),
    ("Bleach", "Bleach: Thousand-Year Blood War"),
    ("Boy Meets World", "Girl Meets World"),
    ("Breaking Bad", "Better Call Saul"),
    ("Buffy the Vampire Slayer", "Angel"),
    ("Daredevil", "Daredevil: Born Again"),
    ("Dexter: New Blood", "Dexter: Resurrection"),
    ("Dragon Ball Z", "Dragon Ball GT"),
    ("Dragon Ball Z", "Dragon Ball Super"),
    ("Friends", "Joey"),
    ("Full House", "Fuller House"),
    ("Grey's Anatomy", "Private Practice"),
    ("How I Met Your Mother", "How I Met Your Father"),
    ("Money Heist", "Berlin"),
    ("Reacher", "Neagley"),
    ("Roseanne", "The Conners"),
    ("Sex and the City", "And Just Like That..."),
    ("Star Trek: The Next Generation", "Star Trek: Picard"),
    ("Star Wars Rebels", "Ahsoka"),
    ("Star Wars: The Clone Wars", "Star Wars: The Bad Batch"),
    ("Stargate SG-1", "Stargate Atlantis"),
    ("Stargate SG-1", "Stargate Universe"),
    ("Stranger Things", "Stranger Things: Tales from '85"),
    ("Suits", "Suits LA"),
    ("That '70s Show", "That '90s Show"),
    ("The Big Bang Theory", "Stuart Fails to Save the Universe"),
    ("The Boys", "Gen V"),
    ("The Fosters", "Good Trouble"),
    ("The Good Wife", "The Good Fight"),
    ("The Mandalorian", "The Book of Boba Fett"),
    ("The Originals", "Legacies"),
    ("The Vampire Diaries", "The Originals"),
    ("The Walking Dead", "The Walking Dead: Daryl Dixon"),
    ("The Walking Dead", "The Walking Dead: Dead City"),
    ("The Walking Dead", "The Walking Dead: The Ones Who Live"),
    ("Victorious", "Hollywood Arts"),
    ("Victorious", "Sam & Cat"),
    ("WandaVision", "Agatha All Along"),
    ("Yellowstone", "Dutton Ranch"),
    ("Yellowstone", "Marshals"),
    ("Young Sheldon", "Georgie & Mandy's First Marriage"),
}
# Series, each with the films that are its episodes and are listed by themselves
# as well: whoever watched the one has seen the others.
WHOLE = [
    ("Dekalog", "tv42699", 118662, 51108, 118663, 51110, 118665, 118667, 118668, 51111, 118669, 118670),
]
# The same by number: Wikidata lacks one of them, two go by the name, or it is
# a special, which goes with a story and is no part of it. Most series that
# have the name of an older one tell it anew; those here go on from it.
BY_NUMBER = [
    ("A Different World", "tv115", "tv305357"),
    ("Apu", 5801, 897, 896),
    ("Aquaman", 297802, 572802),
    ("Attack on Titan: The Last Attack", "tv1429", 1333100),
    ("Avengers: Endgame", 299534, "tv84958"),
    ("Avengers: Endgame", 299534, "tv85271"),
    ("Avengers: Endgame", 299534, "tv88329"),
    ("Avengers: Endgame", 299534, "tv88396"),
    ("Ballard", "tv153657", "tv239826"),
    ("Batman: The Dark Knight Returns", 123025, 142061),
    ("Batman: The Long Halloween", 736073, 736074),
    ("Baymax!", 177572, "tv114466"),
    ("Beetlejuice", 4011, 917496),
    ("Ben 10: Omniverse", "tv31109", "tv46922"),
    ("Ben 10: Ultimate Alien", "tv6040", "tv31109"),
    ("Berlin", "tv146176", "tv308014"),
    ("Big Hero 6 The Series", 177572, "tv68665"),
    ("Black Panther: Wakanda Forever", 505642, "tv114471"),
    ("Black Widow", 497698, 986056),
    ("Boruto: Naruto Next Generations", "tv31910", "tv70881"),
    ("Captain America: Civil War", 271110, 284054),
    ("Captain America: Civil War", 271110, 315635),
    ("Captain America: Civil War", 271110, 497698),
    ("Captain Marvel", 299537, "tv114472"),
    ("Captain Marvel", 299537, 609681),
    ("Casino Royale", 36557, 10764),
    ("Casino Royale", 36557, 206647, 370172),
    ("Chainsaw Man: Reze Arc", "tv114410", 1218925),
    ("Che: Part Two", 8881, 8880),
    ("Class", "tv57243", "tv64073"),
    ("Cobra Kai", 1885, "tv77169"),
    ("DC's Legends of Tomorrow", "tv60735", "tv62643"),
    ("Dallas", "tv40", "tv37759"),
    ("Deadwood: The Movie", "tv1406", 538225),
    ("Demon Slayer: Mugen Train", 635302, 1311031),
    ("Dhurandhar: The Revenge", 1291608, 1582770),
    ("Disenchanted", 4523, 338958),
    ("Doctor Who", "tv57243", "tv239770"),
    ("Dragon Ball DAIMA", "tv12971", "tv236994"),
    ("Dragon Ball Super: Broly", "tv62715", 503314),
    ("Dragon Ball Super: Super Hero", "tv62715", 610150),
    ("Dragon Ball Z: Battle of Gods", "tv12971", 126963),
    ("DreamWorks Dragons", 10191, "tv44305"),
    ("Echo", "tv88329", "tv122226"),
    ("Eternals", 299534, 524434),
    ("Evangelion", 15137, 22843, 75629, 283566),
    ("Evil Dead II", 765, "tv62264"),
    ("Fairy Tail: 100 Years Quest", "tv46261", "tv248947"),
    ("Frasier", "tv3452", "tv195241"),
    ("Galactica 1980", "tv501", "tv4621"),
    ("Ghostbusters: Afterlife", 620, 425909),
    ("Good Burger", 14817, 1101582),
    ("Grave Encounters", 50698, 134366),
    ("Haikyu!!: The Dumpster Battle", "tv60863", 1012201),
    ("Halloween", 948, 424139),
    ("Hell House LLC", 359246, 532973, 614722),
    ("How to Train Your Dragon: Homecoming", 10191, 638507),
    ("IT: Welcome to Derry", 346364, "tv200875"),
    ("Ice Age: A Mammoth Christmas", 425, 79218),
    ("Ivan the Terrible", 9797, 43118),
    ("Jailer", 937020, 1234139),
    ("Jujutsu Kaisen: Execution", "tv95479", 1539104),
    ("Jurassic World: Chaos Theory", "tv93741", "tv237512"),
    ("Justice League: Crisis on Infinite Earths", 1155089, 1209288, 1209290),
    ("Kingdom: Ashin of the North", "tv70593", 845222),
    ("Lady Snowblood", 2487, 18818),
    ("Lilo & Stitch: The Series", 11544, "tv2355"),
    ("Looking: The Movie", "tv57774", 371738),
    ("Malcolm in the Middle: Life's Still Unfair", "tv2004", "tv279471"),
    ("Man of Steel", 49521, 209112),
    ("Man of Steel", 49521, 298618),
    ("Marshals", "tv73586", "tv290856"),
    ("Marvel Zombies", "tv91363", "tv138505"),
    ("Marvel's Agent Carter", 1771, "tv61550"),
    ("Marvel's Agents of S.H.I.E.L.D.", 24428, "tv1403"),
    ("Marvel's The Defenders", "tv38472", "tv62126", "tv62127", "tv62285"),
    ("Mayans M.C.", "tv1409", "tv76231"),
    ("Mean Girls 2", 10625, 51481),
    ("Melrose Place", "tv4349", "tv18109"),
    ("Mission: Impossible - Dead Reckoning", 575264, 575265),
    ("Mobile Suit Gundam ZZ", "tv13674", "tv5660"),
    ("Mobile Suit Zeta Gundam", "tv21731", "tv13674"),
    ("Monarch: Legacy of Monsters", 124905, "tv202411"),
    ("Monsters at Work", 585, "tv90461"),
    ("Mr. Monk's Last Case", "tv1695", 1100795),
    ("My Hero Academia: Heroes Rising", "tv65930", 592350),
    ("Night Court", "tv162", "tv202101"),
    ("Nymphomaniac", 258216, 249397),
    ("Pocahontas", 10530, 13761),
    ("Power Book II: Ghost", "tv54650", "tv97890"),
    ("Power Book IV: Force", "tv54650", "tv119845"),
    ("Psych 2: Lassie Come Home", 457840, 582218),
    ("Psych: The Movie", "tv1447", 457840),
    ("Quantum Leap", "tv4018", "tv202102"),
    ("Raven's Home", "tv4602", "tv72027"),
    ("Return to Lonesome Dove", "tv41692", "tv5742"),
    ("Ring 2", 2671, 9669),
    ("Satan's Slaves", 467012, 925786),
    ("Saved by the Bell", "tv4345", "tv93825"),
    ("Saw X", 215, 951491),
    ("Scream", 4232, 646385),
    ("Scrubs", "tv4556", "tv295778"),
    ("She-Hulk: Attorney at Law", 299534, "tv92783"),
    ("Sherlock: The Abominable Bride", "tv19885", 379170),
    ("Shrek the Halls", 808, 13394),
    ("Spartacus: House of Ashur", "tv46296", "tv240459"),
    ("Spinal Tap", 11031, 975225),
    ("Star Trek: Generations", "tv655", 193),
    ("Star Trek: Nemesis", "tv655", 201),
    ("Star Trek: Section 31", "tv67198", 1114894),
    ("Star Wars: Episode III", 1895, "tv92830"),
    ("Star Wars: Maul - Shadow Lord", "tv4194", "tv289219"),
    ("Star Wars: Tales of the Empire", "tv4194", "tv251091"),
    ("Star Wars: Tales of the Jedi", "tv4194", "tv203085"),
    ("Star Wars: Tales of the Underworld", "tv4194", "tv288055"),
    ("Star Wars: The Clone Wars", 1894, "tv4194"),
    ("Steins;Gate 0", "tv42509", "tv78102"),
    ("Stree", 533991, 1112426),
    ("Super Troopers 3", 50022, 675871),
    ("Terminator: The Sarah Connor Chronicles", 280, "tv433"),
    ("The Boys Presents: Diabolical", "tv76479", "tv152483"),
    ("The Human Condition", 31217, 34528, 34530),
    ("The Inbetweeners 2", "tv7317", 242022),
    ("The L Word: Generation Q", "tv3475", "tv89630"),
    ("The Mighty Ducks: Game Changers", 10414, "tv114621"),
    ("The Penguin", 414906, "tv194764"),
    ("The Punisher: One Last Kill", "tv67178", 1439930),
    ("The Sarah Jane Adventures", "tv57243", "tv203"),
    ("The Seven Deadly Sins: Four Knights of the Apocalypse", "tv62104", "tv218843"),
    ("The Shining", 694, 501170),
    ("The Souvenir Part II", 473019, 473021),
    ("The Suicide Squad", 436969, "tv110492"),
    ("The Two Jakes", 829, 32669),
    ("The Wolverine", 36668, 76170),
    ("Through My Window: Across the Sea", 818647, 988078),
    ("Torchwood", "tv57243", "tv424"),
    ("Toy Story That Time Forgot", 862, 863, 10193, 256835),
    ("Toy Story of Terror!", 862, 863, 10193, 213121),
    ("Frank Herbert's Children of Dune", "tv19566", "tv9156"),
    ("UQ Holder!: Mahou Sensei Negima! 2", "tv8859", "tv74189"),
    ("SPY x FAMILY CODE: White", "tv120089", 1062807),
    ("V/H/S", 84348, 159117),
    ("Violet Evergarden: The Movie", "tv75214", 533514),
    ("VisionQuest", "tv85271", "tv213375"),
    ("Watchmen: Chapter II", 1155058, 1299652),
    ("Wet Hot American Summer: Ten Years Later", 2171, "tv73132"),
    ("What If...?", 299534, "tv91363"),
    ("Willow", 847, "tv111837"),
    ("Wizards Beyond Waverly Place", "tv3498", "tv245026"),
    ("Wizards: Tales of Arcadia", "tv84154", "tv105797"),
    ("X-Men '97", "tv4574", "tv138502"),
    ("Yashahime: Princess Half-Demon", "tv35610", "tv103254"),
    ("Your Christmas or Mine", 865559, 1176139),
    ("Zootopia+", 269149, "tv114463"),
    ("iCarly", "tv5371", "tv119243"),
    # Named by somebody who had seen nothing of this file.
    ("Stargate SG-1", 2164, "tv4629"),
    ("Danger Force", "tv61852", "tv99583"),
    ("Invader ZIM: Enter the Florpus", "tv3793", 472983),
    ("3Below: Tales of Arcadia", "tv68267", "tv84154"),
    ("The Transformers: The Movie", "tv4269", 1857),
    ("David Brent: Life on the Road", "tv2996", 339792),
    ("Smiley's People", "tv35430", "tv20053"),
    ("Cold Lazarus", "tv3636", "tv3349"),
    ("Going Straight", "tv2292", "tv1821"),
    ("Whatever Happened to the Likely Lads?", "tv2735", "tv420"),
    ("In Sickness and in Health", "tv550", "tv3316"),
    ("Upstairs Downstairs", "tv492", "tv46609"),
    ("Hold the Dream", "tv14362", "tv45609"),
    ("To Be the Best", "tv14362", "tv45609", "tv154066"),
    ("This Is England '86", 11798, "tv33933"),
    ("War and Remembrance", "tv42240", "tv32675"),
    ("Streets of Laredo", "tv41692", "tv45270"),
    ("Scarlett", 770, "tv15724"),
    ("AfterMASH", "tv918", "tv3000"),
    ("The Golden Palace", "tv1678", "tv3068"),
    ("Archie Bunker's Place", "tv1922", "tv4277"),
    ("Three's a Crowd", "tv2686", "tv1066"),
    ("What's Happening Now!!", "tv1869", "tv67"),
    ("The Suite Life on Deck", "tv4605", "tv15079"),
    ("Beast Machines: Transformers", "tv958", "tv932"),
    ("Bride of Chucky", 10585, 11186, 11932),
    ("Chucky", 10585, 393345, "tv90462"),
    ("Wet Hot American Summer: First Day of Camp", 2171, "tv61967"),
    ("MacGruber", 37931, "tv107314"),
    ("The Santa Clauses", 11395, 13767, "tv155631"),
    ("My Big Fat Greek Life", 8346, "tv6587"),
    ("Minority Report", 180, "tv63175"),
    ("The Exorcist", 9552, "tv67135"),
    ("Tales of the Teenage Mutant Ninja Turtles", 614930, "tv231394"),
    ("Jack-Jack Attack", 9806, 13932),
    ("BURN·E", 10681, 13413),
    ("Carl's Date", 14160, "tv114501", 1076364),
    ("Riley's First Date?", 150540, 355338),
    ("Party Central", 62211, 258152),
    ("Ciao Alberto", 508943, 876716),
    ("Lamp Life", 301528, 594530),
    ("Olaf's Frozen Adventure", 109445, 326359, 460793),
    ("Wallace & Gromit: Vengeance Most Fowl", 531, 929204),
    ("Marvel One-Shot: All Hail the King", 68721, 253980),
    ("The Guardians of the Galaxy Holiday Special", 118340, 283995, 774752),
    ("Marvel's The Punisher", "tv61889", "tv67178"),
    ("Reign of the Supermen", 487670, 487672),
    ("Justice League Dark: Apokolips War", 183011, 408220, 487672, 618344),
    ("The Color of Money", 990, 11873),
    ("The Jewel of the Nile", 9326, 10303),
    ("Riddick", 2787, 2789, 87421),
    ("Jay and Silent Bob Reboot", 2294, 440762),
    ("Be Cool", 8012, 4551),
    ("Candyman", 9529, 565028),
    ("Antoine and Colette", 147, 256),
    ("Stolen Kisses", 147, 256, 255),
    ("Bed and Board", 147, 255, 258),
    ("Love on the Run", 147, 258, 259),
    ("Model Shop", 40641, 85942),
    ("The Testament of Dr. Mabuse", 5998, 12206),
    ("Ku'damm 59", "tv71594", "tv78144"),
    ("Ku'damm 63", "tv71594", "tv78144", "tv121203"),
    ("Manderlay", 553, 1951),
    ("Dagvaktin", "tv7198", "tv19128"),
    ("Fangavaktin", "tv7198", "tv19128", "tv32064"),
    ("Kuruluş Orhan", "tv95603", "tv302658"),
    ("Kurtlar Vadisi Pusu", "tv34587", "tv49071"),
    ("Suburræterna", "tv73671", "tv235350"),
    ("Vis a vis: El Oasis", "tv62455", "tv45871"),
    ("Vestidas de azul", "tv100834", "tv201352"),
    ("El final del paraíso", "tv67335", "tv95439"),
    ("City of God: The Fight Rages On", 598, "tv223397"),
    ("Vikram", 587030, 743563),
    ("Dongjae, the Good or the Bastard", "tv70626", "tv220089"),
    ("Female Prisoner Scorpion: Jailhouse 41", 71138, 39872),
    ("Godzilla: Tokyo S.O.S.", 12636, 39469),
    ("Violet Evergarden: Eternity and the Auto Memory Doll", "tv75214", 610892),
    ("Great Mazinger", "tv19253", "tv9148"),
    ("Bubblegum Crash", "tv42882", "tv44546"),
    ("Puella Magi Madoka Magica the Movie Part III: Rebellion", "tv39218", 212162),
    ("Star Trek: Picard", "tv655", 201, "tv85949"),
    ("Rise of the Teenage Mutant Ninja Turtles: The Movie", "tv81026", 765172),
    ("Cobra Kai", 1885, 10495, "tv77169"),
    ("Leroy & Stitch", 11544, "tv2355", 21316),
    ("Scream", 4232, 41446, 646385),
    ("Secret Invasion", 299537, 429617, "tv114472"),
    ("Demon Slayer: Mugen Train", "tv85937", 635302, 1311031),
    ("Violet Evergarden: The Movie", "tv75214", 610892, 533514),
    ("Crusade", "tv3137", "tv2120"),
    ("The Bradys", "tv2126", "tv10027"),
    ("Tangled", 38757, "tv70047"),
    ("Tales of the City (2019)", "tv18745", "tv87731"),
    ("Saved by the Bell (2020)", "tv4345", "tv93825"),
    ("Dallas (2012)", "tv40", "tv37759"),
    ("Lost Bullet", 706503, 1144430),
    ("Ferry: The Series", "tv86942", "tv196857"),
    ("Betty la Fea: The Story Continues", "tv16286", "tv230424"),
    ("Through the Olive Trees", 49964, 47104),
    ("The Wayward Cloud", 24166, 36253),
    ("World of Tomorrow", 303867, 471495, 729775),
]
# What a title needs besides what else it goes on from. Of all other stories a
# title is a later part of, any one will do.
NEEDED = [
    ("Avengers: Infinity War", 271110, 299536),
    ("Captain America: Brave New World", "tv88396", 822119),
    ("Captain America: Civil War", 99861, 271110),
    ("Deadpool & Wolverine", 383498, 533535),
    ("Doctor Strange in the Multiverse of Madness", "tv85271", 453395),
    ("Spider-Man: Far From Home", 299534, 429617),
    ("Steven Universe Future", 537061, "tv94280"),
    ("The Marvels", "tv92782", 609681),
    ("Thunderbolts*", "tv88396", 986056),
]
# Told by themselves, though a number in the name or an older series that has it
# would have them go on from something. Each is a story of one part.
ALONE = [
    ("Asako I & II", 487850),
    ("Batman: Assault on Arkham", 242643),
    ("Batman: Gotham Knight", 13851),
    ("Batman: Under the Red Hood", 40662),
    ("Batman: Year One", 69735),
    ("Code 3", 1161617),
    ("Dungeons & Dragons: Honor Among Thieves", 493529),
    ("El Internado: Las Cumbres", "tv97513"),
    ("Fantastic Four", 166424),
    ("Godzilla vs. Mechagodzilla II", 6593),
    ("Godzilla: Final Wars", 15767),
    ("Heartbreak High", "tv158154"),
    ("Heathers: The Musical", 941605),
    ("Homecoming: A Film by Beyoncé", 593691),
    ("Horizon: An American Saga – Chapter 1", 932086),
    ("I Am Number Four", 46529),
    ("I Am: Celine Dion", 879805),
    ("It Takes Two", 33689),
    ("Juror #2", 1106739),
    ("Lupin III: The First", 614587),
    ("Midnight Diner: Tokyo Stories", "tv92408"),
    ("Miroirs No. 3", 1178602),
    ("Nineteen Eighty-Four", 9314),
    ("Ninja III: The Domination", 28148),
    ("No Activity", "tv74317"),
    ("On the Count of Three", 776512),
    ("One, Two, Three", 430),
    ("Penny Dreadful: City of Angels", "tv83685"),
    ("Phase IV", 59189),
    ("Robin Hood", "tv272418"),
    ("Robin Hood: Men in Tights", 8005),
    ("Robin Hood: Prince of Thieves", 8367),
    ("Shaun the Sheep: The Flight Before Christmas", 785545),
    ("Sinbad: Legend of the Seven Seas", 14411),
    ("Sirens", "tv246992"),
    ("South Park: Bigger, Longer & Uncut", 9473),
    ("Superman: Doomsday", 13640),
    ("Tales from the Crypt: Demon Knight", 9059),
    ("Tales from the Darkside: The Movie", 20701),
    ("The Beatles: Eight Days a Week", 391698),
    ("The Big 4", 683328),
    ("The Fantastic 4: First Steps", 617126),
    ("The Fantastic Four", 22059),
    ("The Simpsons Movie", 35),
    ("The Slap", "tv61816"),
    ("The Taking of Pelham 1 2 3", 18487),
    ("The Taking of Pelham One Two Three", 8333),
    ("The Transformers: The Movie", 1857),
    ("Transformers: Animated", "tv10548"),
    ("Ultraman: Rising", 829402),
    ("Van der Valk", "tv97085"),
    ("Wilfred", "tv39525"),
    ("Winx Club: The Magic Is Back", "tv286822"),
    ("X-Men: Evolution", "tv668"),
]
# Worlds of stories that go on side by side, with Wikidata's names for each. One
# whose stories have only a format or a figure in common, such as the many "Law
# & Order" or every "Batman", is none.
WORLDS = {
    "Marvel Cinematic Universe": ["Q642878"],
    "Star Wars": ["Q462", "Q19786052"],
    "DC Universe": ["Q1152150", "Q116545465", "Q18281265"],
    "Arrowverse": ["Q113094863", "Q20775209"],
    "DC Animated Universe": ["Q900829"],
    "Star Trek": ["Q1092", "Q18043309"],
    "Doctor Who": ["Q98137611", "Q3567870"],
    "The Walking Dead": ["Q3177580"],
    "Game of Thrones": ["Q17164884", "Q2461698"],
    "Yellowstone": ["Q136297400"],
    "The Conjuring": ["Q25339704"],
    "The Witcher": ["Q142592704", "Q1989642"],
    "Dune": ["Q18011049"],
    "Stargate": ["Q11927", "Q17486229"],
    "Battlestar Galactica": ["Q836013", "Q101072612"],
    "Babylon 5": ["Q2901808", "Q797909"],
    "The Boys": ["Q113071736"],
    "Dexter": ["Q98538809", "Q98539264"],
    "Breaking Bad": ["Q113461786"],
    "Avatar: The Last Airbender": ["Q56886698", "Q60518601"],
    "Harry Potter": ["Q30739117", "Q5410773"],
    "Middle-earth": ["Q142330074"],
    "Dragon Ball": ["Q2020", "Q3551230"],
    "Gundam": ["Q732120", "Q2713151"],
    "Digimon": ["Q193884"],
    "Bleach": ["Q904", "Q435261"],
    "Naruto": ["Q642"],
    "My Hero Academia": ["Q104918088", "Q104884320"],
    "Sword Art Online": ["Q131457240"],
    "Fate": ["Q56323794", "Q116516449"],
    "Neon Genesis Evangelion": ["Q66834583", "Q91628201"],
    "Grey's Anatomy": ["Q142842347"],
    "Suits": ["Q142842052"],
    "The Good Wife": ["Q142842828"],
    "Sex and the City": ["Q142842702"],
    "Pretty Little Liars": ["Q32450", "Q65090906"],
    "The Big Bang Theory": ["Q141934409"],
    "The Vampire Diaries": ["Q98792599"],
    "Vikings": ["Q142841984"],
    "Money Heist": ["Q113115081"],
    "Stranger Things": ["Q123728481"],
    "The Karate Kid": ["Q3987783", "Q124099279"],
    "Jurassic Park": ["Q2336369"],
    "MonsterVerse": ["Q21527684"],
    "John Wick": ["Q29554576"],
    "Blade Runner": ["Q48724847"],
    "Alien": ["Q1990792"],
    "Predator": ["Q2138108"],
    "Terminator": ["Q620588"],
    "The Hunger Games": ["Q11885031"],
    "The X-Files": ["Q7776405"],
    "Teen Wolf": ["Q121833512"],
}
# Said to go on from one another, and told by themselves.
APART = {
    ("Captain America: The First Avenger", "The Avengers"),
    ("Godzilla Resurgence", "Godzilla Minus One"),
    ("The Batman", "Batman: The Brave and the Bold"),
    ("Fantastic Four", "Fantastic Four: World's Greatest Heroes"),
    ("My Little Pony", "My Little Pony: Friendship Is Magic"),
    ("Planet Earth", "Planet Earth II"),
    ("Spider-Man", "Spider-Man Unlimited"),
    ("Strawberry Shortcake", "Strawberry Shortcake's Berry Bitty Adventures"),
    ("Teen Titans", "Teen Titans Go!"),
    ("ThunderCats", "ThunderCats Roar"),
    ("X-Men", "X-Men: Evolution"),
}
# Series whose episodes stand by themselves, and so do their films; or whose
# film tells the same again.
EPISODIC = {
    "Beavis and Butt-Head",
    "Bob's Burgers",
    "Case Closed",
    "Doraemon",
    "Goof Troop",
    "Jackass",
    "Mr. Bean",
    "Paw Patrol",
    "Pokémon",
    "Police Squad!",
    "Shaun the Sheep",
    "South Park",
    "SpongeBob SquarePants",
    "State of Play",
    "Teen Titans Go!",
    "The Simpsons",
    "The Three Musketeers",
    "The Transformers",
    "Thomas & Friends",
    "Tom and Jerry",
}

FILM = (
    f"?film wdt:P4947 ?tmdb ; wikibase:sitelinks ?links . FILTER(?links >= {LEAST_KNOWN}) "
    "{ ?film p:P179 [] } UNION { ?film wdt:P155 [] } UNION { ?film wdt:P156 [] } "
    "UNION { ?film wdt:P144/wdt:P4983 [] } UNION { ?film wdt:P8345 [] } "
)
SHOW = f"?show wdt:P4983 ?tmdb ; wikibase:sitelinks ?links . FILTER(?links >= {LEAST_KNOWN}) "
NAMED = 'rdfs:label ?name . FILTER(LANG(?name) IN ("en", "mul")) }'
QUERIES = {
    "parts": "SELECT ?tmdb ?of WHERE { ?film p:P179/ps:P179 ?of ; wdt:P4947 ?tmdb }",
    "stories": "SELECT DISTINCT ?of ?name (LANG(?name) AS ?in) WHERE { ?film p:P179/ps:P179 ?of ; wdt:P4947 [] . "
    f"?of {NAMED}",
    "films": "SELECT ?tmdb (MIN(?day) AS ?first) (MAX(?long) AS ?minutes) WHERE { "
    f"{FILM} ?film wdt:P577 ?day . OPTIONAL {{ ?film wdt:P2047 ?long }} }} GROUP BY ?tmdb",
    "names": f"SELECT DISTINCT ?tmdb ?name (LANG(?name) AS ?in) WHERE {{ {FILM} ?film {NAMED}",
    "shows": "SELECT ?tmdb (MIN(?day) AS ?first) (MAX(?end) AS ?last) WHERE { "
    f"{SHOW} {{ ?show wdt:P580 ?day }} UNION {{ ?show wdt:P577 ?day }} "
    "OPTIONAL { ?show wdt:P582 ?end } } GROUP BY ?tmdb",
    "show_names": f"SELECT DISTINCT ?tmdb ?name (LANG(?name) AS ?in) WHERE {{ {SHOW} ?show {NAMED}",
}
# What goes on from what, by who says so.
for name, (first, second) in {
    "films_on": ("P4947", "P4947"),
    "shows_on": ("P4983", "P4983"),
    "out_of_shows": ("P4983", "P4947"),
}.items():
    QUERIES[name] = (
        "SELECT DISTINCT ?a ?b WHERE { { ?x wdt:P156 ?y } UNION { ?y wdt:P155 ?x } "
        f"?x wdt:{first} ?a . ?y wdt:{second} ?b }}"
    )
QUERIES["of_shows"] = (
    "SELECT DISTINCT ?a ?b WHERE { { ?y wdt:P144 ?x } UNION { ?y wdt:P179 ?x } "
    "UNION { ?y wdt:P8345 ?x } ?x wdt:P4983 ?a . ?y wdt:P4947 ?b }"
)

QUERIES["worlds"] = (
    f"SELECT ?of ?film ?show (MIN(?day) AS ?first) WHERE {{ VALUES ?of {{ {' '.join(f'wd:{q}' for own in WORLDS.values() for q in own)} }} "
    "{ ?x wdt:P8345 ?of } UNION { ?x wdt:P1434 ?of } UNION { ?x wdt:P179 ?of } UNION { ?x wdt:P361 ?of } "
    "{ ?x wdt:P4947 ?film } UNION { ?x wdt:P4983 ?show } "
    "{ ?x wdt:P577 ?day } UNION { ?x wdt:P580 ?day } } GROUP BY ?of ?film ?show"
)


def ask(folder, name, query=None):
    """The answer to one of the questions above, or to another."""
    query = query or QUERIES[name]
    kept = folder / f"{name}.json"
    for wait in (10, 30, 60, None):
        if kept.exists():
            break
        request = urllib.request.Request(
            "https://query.wikidata.org/sparql",
            data=urllib.parse.urlencode({"query": query, "format": "json"}).encode(),
            headers={"User-Agent": "torflix-tools/1"},
        )
        try:
            found = json.load(urllib.request.urlopen(request, timeout=120))["results"]["bindings"]
        except (urllib.error.HTTPError, json.JSONDecodeError):
            # An answer that took too long is cut off, and may be quick the next time.
            if wait is None:
                raise
            time.sleep(wait)
            continue
        rows = [{k: v["value"] for k, v in row.items()} for row in found]
        kept.write_text(json.dumps(rows, ensure_ascii=False), encoding="utf-8")
        time.sleep(5)
    return json.loads(kept.read_text(encoding="utf-8"))


def called_by(rows, key):
    """What each is called, in English where it has a name there."""
    order = sorted(rows, key=lambda r: (r["in"] == "en", r["name"]))
    return {r[key]: r["name"] for r in order}


def words(name):
    return [w for w in re.findall(r"\w+", name.lower()) if w not in ("the", "a", "an", "of", "and")]


def shares(name, others):
    """Whether a name has a word of its own in common with any of the others:
    "Aliens" goes on from "Alien"."""
    own = {w.rstrip("s") for w in words(name) if len(w) > 1}
    return any(own & {w.rstrip("s") for w in words(o)} for o in others)


def within(name, other):
    """Whether all of a name is in another, in its order: "Breaking Bad" is in
    "El Camino: A Breaking Bad Movie"."""
    rest = iter(words(other))
    return bool(words(name)) and all(w in rest for w in words(name))


def year(day):
    return int(day[:4])


def in_series(films, names, parts, called):
    """Films of what Wikidata calls a series."""
    out = {}
    for of, some in parts.items():
        name = called.get(of, "")
        if not name or not 2 <= len(some) <= LONGEST or NOT_STORIES.search(name):
            continue
        order = sorted(some, key=lambda f: (films[f], int(f)))
        story = [order[0]]
        for film in order[1:] + [None]:
            if film:
                years = year(films[film]) - year(films[story[-1]])
                # "Star Trek", years after another, starts anew.
                anew = words(names[film]) in (words(name), words(names[story[0]]))
                goes_on = names[film] not in STARTS
                if goes_on and years < YEARS or goes_on and not anew and shares(names[film], [name, names[story[0]]]):
                    story.append(film)
                    continue
            told = [f for f in story[1:] if shares(names[f], [name, names[story[0]]])]
            # Else it is a theme its maker came back to, and not a story.
            if len(story) > 1 and (2 * len(told) >= len(story) - 1 or name in STORIES):
                out[tuple(story)] = name
            story = [film]
    return out


def one_by_one(films, names, pairs, out):
    """Films said to go on from one another, where no series holds them."""
    after = {}
    for a, b in sorted(pairs, key=lambda p: (films[p[0]], films[p[1]])):
        told = names[b] in STARTS or (names[a], names[b]) in APART
        if films[a] >= films[b] or told or any(a in s and b in s for s in out):
            continue
        # "Star Trek" after "Star Trek: Nemesis" starts anew.
        anew = set(words(names[b])) <= set(words(names[a]))
        if (shares(names[b], [names[a]]) and not anew) or (names[a], names[b]) in FOLLOW:
            after[b] = a
    ends = [b for b in after if b not in after.values()]
    for film in ends:
        story = [film]
        while story[0] in after and after[story[0]] not in story:
            story.insert(0, after[story[0]])
        if len(story) <= LONGEST:
            out[tuple(story)] = names[story[0]]


def by_hand(titles, shows):
    """What FOLLOW says of series, whether Wikidata does or not."""

    def of(name):
        return sorted((shows[s][0], f"tv{s}") for s in shows if titles[s] == name)

    for first, second in sorted(FOLLOW):
        for day, later in of(second):
            before = [show for began, show in of(first) if began < day]
            if before:
                yield (second, before[0], later)


def chained(lines):
    """Pairs of series as whole stories: what goes on from "Dexter: New Blood"
    is the third part of "Dexter", whatever is said to come before it too."""
    pairs = {line for line in lines if len(line) == 3 and all(str(part).startswith("tv") for part in line[1:])}
    before = defaultdict(set)
    for _, first, second in pairs:
        before[second].add(first)

    def longest(show, seen=()):
        paths = [longest(one, (*seen, show)) for one in before.get(show, ()) if one not in seen]
        return [*max(paths, key=lambda path: (len(path), path), default=[]), show]

    return (lines - pairs) | {(name, *longest(second)) for name, _, second in pairs}


def worlds(folder):
    """Titles by world, the first of each first."""
    first = defaultdict(dict)
    for row in ask(folder, "worlds"):
        world = next(name for name, own in WORLDS.items() if row["of"].rsplit("/", 1)[1] in own)
        number = row.get("film") or row.get("show", "")
        if number.isdigit() and row["first"][:4].isdigit():
            key = int(number) if "film" in row else f"tv{number}"
            first[world][key] = min(row["first"][:10], first[world].get(key, "9999"))
    for world in sorted(first):
        yield [world, *sorted(first[world], key=lambda key: (first[world][key], str(key)))]


def written(name, lines):
    path = Path(__file__).parents[2] / "crates/recommend/src" / name
    text = ",\n".join(json.dumps(line, ensure_ascii=False) for line in lines)
    path.write_text(f"[\n{text}\n]\n", encoding="utf-8", newline="\n")


def main():
    folder = Path(sys.argv[1]) / "stories"
    folder.mkdir(exist_ok=True)
    names = called_by(ask(folder, "names"), "tmdb")
    films = {}
    for row in ask(folder, "films"):
        # A few numbers and dates there are not what they should be.
        if not (row["tmdb"].isdigit() and row["first"][:4].isdigit()):
            continue
        long = re.fullmatch(r"[\d.]+", row.get("minutes", ""))
        short = long and float(long[0]) < SHORTEST
        if not short and names.get(row["tmdb"], "") not in NOT_PARTS | {""}:
            films[row["tmdb"]] = row["first"][:10]
    called = called_by(ask(folder, "stories"), "of")
    parts = defaultdict(set)
    for row in ask(folder, "parts"):
        if row["tmdb"] in films:
            parts[row["of"]].add(row["tmdb"])
    out = in_series(films, names, parts, called)
    pairs = {(r["a"], r["b"]) for r in ask(folder, "films_on")}
    one_by_one(films, names, {(a, b) for a, b in pairs if a in films and b in films}, out)

    titles = called_by(ask(folder, "show_names"), "tmdb")
    shows = {}
    for row in ask(folder, "shows"):
        if row["first"][:4].isdigit() and row["tmdb"] in titles:
            first, last = row["first"][:10], row.get("last", "")[:10]
            if not last[:4].isdigit():
                last = "9999" if year(first) >= RUNS_SINCE else first
            shows[row["tmdb"]] = (first, last)
    # A film out of a series goes on from it, and what follows the film too.
    said = [(r["a"], r["b"], True) for r in ask(folder, "out_of_shows")]
    said += [(r["a"], r["b"], False) for r in ask(folder, "of_shows")]
    begins = {}
    by_name = defaultdict(list)
    for show, name in titles.items():
        by_name[name].append(show)
    # "Peaky Blinders: The Immortal Man" says it by its name, and so does
    # "The Simpsons Movie".
    for film in films:
        for end in re.finditer(r":|\s(the )?movie\b|\s[–-]\s", names[film], re.I):
            head = names[film][: end.start()]
            said += [(show, film, True) for show in by_name.get(head, []) if len(head) > 4]
    for show, film, follows in said:
        if show not in shows or film not in films or titles[show] in EPISODIC:
            continue
        (first, last), day = shows[show], films[film]
        # Many years later it is another take on it.
        near = year(first) < year(day) <= max(year(last), year(first) + 3) + YEARS
        near = near or (titles[show], names[film]) in FOLLOW
        if near and first < day and (follows or within(titles[show], names[film])):
            begins.setdefault(film, show)
    lines = []
    for story, name in out.items():
        # Only what comes before all of it is known to come first.
        show = begins.get(story[0])
        lines.append((name, *([f"tv{show}"] if show else []), *map(int, story)))
    told = {film for story in out for film in story}
    for film, show in begins.items():
        if film not in told:
            lines.append((names[film], f"tv{show}", int(film)))
    for row in ask(folder, "shows_on"):
        a, b = row["a"], row["b"]
        if a not in shows or b not in shows or (titles[a], titles[b]) in APART:
            continue
        # One that begins while the other still runs stands beside it.
        if shows[a][1][:7] > shows[b][0][:7] and (titles[a], titles[b]) not in FOLLOW:
            continue
        own, other = words(titles[a]), words(titles[b])
        if (own == other[: len(own)] and own != other) or (titles[a], titles[b]) in FOLLOW:
            lines.append((titles[b], f"tv{a}", f"tv{b}"))
    lines += [*by_hand(titles, shows), *BY_NUMBER]
    needed = [(f"& {name}", *parts) for name, *parts in NEEDED]
    whole = [(f"= {name}", *parts) for name, *parts in WHOLE]
    lines = sorted([*chained(set(lines)), *ALONE, *needed, *whole], key=lambda line: (line[0], [str(part) for part in line[1:]]))
    written("stories.json", lines)
    print(len(lines), "stories of", len({part for line in lines for part in line[1:]}), "titles")
    lines = list(worlds(folder))
    written("worlds.json", lines)
    print(len(lines), "worlds of", len({part for line in lines for part in line[1:]}), "titles")


if __name__ == "__main__":
    main()
