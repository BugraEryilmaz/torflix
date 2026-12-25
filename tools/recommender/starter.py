"""Write crates/recommend/src/starter.json: the series a new viewer is asked
about first, with TMDB and IMDb numbers taken from an index of the catalog. And
famous.json: the series most looked at there, none of which is little known.

    python starter.py INDEX

The lines and terms below are our own. Every line is: name, year, a line that
helps to recognise it, and terms from crates/recommend/src/traits.rs.
A name may be followed by = and what the catalog calls the series.
"""

import json
import struct
import sys
from pathlib import Path

SERIES = """
Breaking Bad|2008|A chemistry teacher with cancer turns to cooking meth|crime-underworld moral-ambiguity tense psychological family-secrets intricate-plot
The Wire|2002|Police, dealers and City Hall in Baltimore|crime-underworld politics large-ensemble gritty naturalistic slow-burn big-city
The Sopranos|1999|A New Jersey mob boss sees a therapist|crime-underworld psychological family-bonds dark-humor moral-ambiguity
Mad Men|2007|Advertising men and women in 1960s New York|period-setting workplace identity slow-burn melancholy glamour
Game of Thrones|2011|Noble houses fight for a throne as winter nears|power-struggle magic large-ensemble war tense royal-court
Stranger Things|2016|Children in 1980s Indiana face something from another world|friendship vampires-and-monsters small-town period-setting coming-of-age parallel-worlds
Friends|1994|Six friends in New York|friendship romance banter big-city cozy
The Office|2005|A paper company's branch, as if a camera crew were there|workplace cringe-humor documentary-style romance
Seinfeld|1989|Four friends in New York and the smallest of problems|friendship banter absurd-humor big-city
Parks and Recreation|2009|Small-town officials who mean well|workplace gentle-humor small-town hopeful documentary-style
Brooklyn Nine-Nine|2013|A squad of detectives who joke more than they brood|workplace detective-work banter found-family self-contained-cases
Fleabag|2016|A woman in London who tells us what she tells no one else|grief dark-humor family-bonds romance limited-story
Ted Lasso|2020|An American coach takes over an English football club|sport hopeful friendship gentle-humor
The Good Place|2016|A woman wakes in the afterlife by mistake|moral-ambiguity absurd-humor friendship religion-and-cults
Schitt's Creek|2015|A rich family loses it all and moves to a small town|family-bonds small-town gentle-humor class-and-money
BoJack Horseman|2014|A washed-up actor, who is a horse, tries to be better|addiction melancholy dark-humor identity absurd-humor
Rick and Morty|2013|A drunk scientist drags his grandson through universes|parallel-worlds absurd-humor dark-humor space fast-paced
The Simpsons|1989|A family in Springfield, for a very long time|family-bonds satire small-town absurd-humor
South Park|1997|Four boys in Colorado and whatever is in the news|satire absurd-humor small-town
Avatar: The Last Airbender|2005|A boy who can bend all elements must end a war|magic coming-of-age friendship hopeful swashbuckling-action
Arcane=Arcane: League of Legends|2021|Two sisters on the two sides of a divided city|family-bonds class-and-money stylized power-struggle magic
Dark|2017|Children vanish in a German town where time does not run straight|time-travel family-secrets intricate-plot small-town eerie serialized-mystery bleak
Severance|2022|Office workers whose work and home selves never meet|corporate-control identity memory eerie workplace deadpan-humor serialized-mystery clinical
Black Mirror|2011|Stories of technology gone wrong|anthology technology bleak dystopia satire
Lost|2004|Survivors of a plane crash on an island that is not empty|survival serialized-mystery large-ensemble shifting-timelines remote-landscape
The Leftovers|2014|What is left after two in a hundred people vanish|grief religion-and-cults melancholy surreal slow-burn
Twin Peaks|1990|An FBI agent in a town of cherry pie and bad dreams|surreal small-town serialized-mystery eerie detective-work
The X-Files|1993|Two agents and the cases nobody can explain|aliens detective-work self-contained-cases eerie espionage
Fringe|2008|An FBI team and science that should not work|parallel-worlds nature-and-science detective-work family-bonds
Battlestar Galactica|2003|The last of humankind flees its own machines|space artificial-intelligence survival war religion-and-cults politics
The Expanse|2015|Earth, Mars and the Belt on the brink of war|space politics serialized-mystery large-ensemble war
Firefly|2002|A smuggler's crew at the edge of settled space|space found-family frontier banter swashbuckling-action
Star Trek: The Next Generation|1987|The Enterprise explores, and talks things through|space self-contained-cases moral-ambiguity hopeful found-family
Doctor Who|2005|A traveller in time and space, and whoever comes along|time-travel aliens self-contained-cases hopeful swashbuckling-action
Andor|2022|How a thief becomes a rebel under the Empire|espionage politics space tense war
The Mandalorian|2019|A bounty hunter and the child he should have handed in|space frontier found-family swashbuckling-action
Westworld|2016|A park of robots who start to remember|artificial-intelligence identity intricate-plot shifting-timelines frontier
The Last of Us|2023|A smuggler takes a girl across a ruined America|survival parenthood grief vampires-and-monsters tense
The Walking Dead|2010|Survivors among the dead, and one another|survival vampires-and-monsters large-ensemble bleak gritty
Squid Game|2021|People in debt play children's games for their lives|survival class-and-money tense dystopia
Sherlock|2010|Sherlock Holmes in today's London|detective-work banter friendship intricate-plot big-city
True Detective|2014|Detectives haunted by one case for years|detective-work serial-killer dread anthology psychological shifting-timelines
Mindhunter|2017|The FBI learns to talk with serial killers|serial-killer psychological period-setting slow-burn dread true-story
Broadchurch|2013|A boy's death divides an English seaside town|detective-work small-town grief serialized-mystery
The Bridge|2011|A body on the border of Sweden and Denmark|detective-work serial-killer noir bleak
Law & Order: Special Victims Unit|1999|New York detectives, a case a week|detective-work self-contained-cases courtroom big-city
Criminal Minds|2005|Profilers hunt a killer a week|serial-killer self-contained-cases detective-work tense
Columbo|1968|A rumpled lieutenant who has just one more thing to ask|detective-work self-contained-cases cozy gentle-humor
Midsomer Murders|1997|Quiet villages with a great many murders|detective-work self-contained-cases cozy small-town
Only Murders in the Building|2021|Three neighbours make a podcast about a murder|detective-work friendship gentle-humor cozy big-city
Better Call Saul|2015|How a small-time lawyer becomes someone else|courtroom moral-ambiguity slow-burn identity crime-underworld
Suits|2011|A lawyer who never went to law school|courtroom banter glamour workplace
House|2004|A brilliant, rude doctor and the case nobody can solve|medicine self-contained-cases deadpan-humor addiction
Grey's Anatomy|2005|Surgeons, their patients and their hearts|medicine romance large-ensemble workplace
The Bear|2022|A chef comes home to run his brother's sandwich shop|food grief workplace tense family-bonds naturalistic
Succession|2018|Four children want their father's media empire|power-struggle family-bonds business-and-ambition satire class-and-money dark-humor
Peaky Blinders|2013|A gang family in Birmingham after the first war|crime-underworld period-setting family-bonds stylized power-struggle
Narcos|2015|The hunt for the men who sold cocaine to the world|crime-underworld true-story espionage tense
Money Heist=La Casa de Papel|2017|A crew in red locks itself in the Spanish mint|heist-and-con tense romance intricate-plot fast-paced
Lupin|2021|A gentleman thief takes on a rich family in Paris|heist-and-con revenge big-city banter
Homeland|2011|A CIA officer suspects a war hero|espionage terror-and-security psychological tense
The Americans|2013|Two Soviet spies raise a family near Washington|espionage marriage period-setting slow-burn family-secrets
Slow Horses|2022|Failed spies in the worst office of MI5|espionage dark-humor workplace tense
24|2001|One agent, one day, in real time|terror-and-security fast-paced tense espionage
Chernobyl|2019|The reactor explodes, and nobody may say so|true-story limited-story dread politics nature-and-science bleak
Band of Brothers|2001|One company of paratroopers from Normandy on|war true-story limited-story friendship gritty
The Crown|2016|The life and reign of Elizabeth II|royal-court true-story period-setting politics glamour
Downton Abbey|2010|A great house, upstairs and downstairs|period-setting class-and-money large-ensemble romance cozy
Bridgerton|2020|The marriage season among the rich of London|romance period-setting glamour class-and-money
Outlander|2014|A nurse of 1945 finds herself in the Scotland of 1743|time-travel romance period-setting war
Pride and Prejudice|1995|Elizabeth Bennet and Mr Darcy|romance period-setting limited-story class-and-money banter
Normal People|2020|Two young people in Ireland, on and off|romance coming-of-age tender naturalistic limited-story melancholy
Sex and the City|1998|Four women, their loves and New York|romance friendship glamour big-city
Crash Landing on You|2019|A paraglider from Seoul comes down in the North|romance gentle-humor tender espionage
Attack on Titan|2013|Behind walls, humankind hides from giants|war survival bleak vampires-and-monsters swashbuckling-action
Death Note|2006|A student finds a notebook that kills|moral-ambiguity detective-work intricate-plot psychological
Cowboy Bebop|1998|Bounty hunters in space with jazz and regrets|space stylized melancholy found-family noir self-contained-cases
Fullmetal Alchemist: Brotherhood|2009|Two brothers look for what their magic cost them|magic family-bonds war moral-ambiguity hopeful
One Piece|1999|A boy who wants to be king of the pirates|swashbuckling-action friendship found-family absurd-humor
Buffy the Vampire Slayer|1997|A schoolgirl fights the dark, and grows up|vampires-and-monsters coming-of-age friendship banter school
Supernatural|2005|Two brothers hunt monsters across America|vampires-and-monsters family-bonds self-contained-cases religion-and-cults
The Haunting of Hill House|2018|A family that never quite left a haunted house|ghosts grief family-bonds dread limited-story shifting-timelines
The Boys|2019|What if superheroes were owned by a company|superpowers satire corporate-control dark-humor gritty
Daredevil=Marvel's Daredevil|2015|A blind lawyer fights crime at night|superpowers courtroom gritty crime-underworld religion-and-cults
Watchmen|2019|Masked police and an old crime in Tulsa|superpowers alternate-history surreal limited-story politics
The Queen's Gambit|2020|An orphan plays her way to the top of chess|addiction coming-of-age period-setting limited-story sport
Gilmore Girls|2000|A mother and daughter who talk very fast|family-bonds small-town banter cozy coming-of-age
This Is Us|2016|One family, then and now|family-bonds shifting-timelines tender grief parenthood
Sex Education|2019|A shy boy whose mother is a sex therapist|school coming-of-age queer-lives friendship gentle-humor
Skins|2007|Teenagers in Bristol, wild and lost|coming-of-age school friendship addiction naturalistic
Euphoria|2019|Teenagers, drugs and love in glitter|addiction coming-of-age stylized identity bleak
Planet Earth|2006|The natural world as nobody had filmed it|nature-and-science remote-landscape documentary-style contemplative
Making a Murderer|2015|Was the wrong man convicted, twice|true-story courtroom documentary-style serialized-mystery
The Great British Bake Off|2010|Amateur bakers in a tent, kind to each other|food cozy gentle-humor hopeful
Top Gear|2002|Three men and too many cars|banter documentary-style fast-paced
Borgen|2010|The first woman to lead Denmark|politics journalism marriage power-struggle
The West Wing|1999|The people around a president who means well|politics banter workplace hopeful
House of Cards|2013|A politician who stops at nothing|politics power-struggle moral-ambiguity journalism
Deadwood|2004|A gold camp without law in 1876|frontier period-setting gritty power-struggle crime-underworld
Vikings|2013|A farmer becomes a raider and a king|period-setting war power-struggle myth-and-folklore
Shōgun|2024|An English sailor among the lords of Japan in 1600|period-setting power-struggle politics war slow-burn
Kingdom|2019|A crown prince and a plague of the dead in old Korea|vampires-and-monsters royal-court period-setting power-struggle fast-paced
Call My Agent!=Dix pour cent|2015|Agents of actors in Paris, and their crises|workplace satire banter glamour big-city
Gomorrah=Gomorra: La Serie|2014|A crime clan at war in Naples|crime-underworld gritty bleak power-struggle
The Returned=Les Revenants|2012|The dead come home to a French mountain town|grief eerie small-town serialized-mystery slow-burn
Midnight Diner: Tokyo Stories|2016|A cook who opens at midnight, and his guests|food contemplative tender anthology big-city
Reply 1988=Answer Me 1988|2015|Five families in one alley in Seoul|family-bonds friendship period-setting tender coming-of-age gentle-humor
Detectorists|2014|Two men with metal detectors look for gold and company|friendship gentle-humor remote-landscape contemplative small-town
Halt and Catch Fire|2014|Dreamers at the start of the computer age|technology business-and-ambition period-setting workplace slow-burn
Rectify|2013|A man comes home after nineteen years on death row|redemption contemplative family-bonds small-town prison
"""


# From how much looked at on, of 100, a series is not little known.
FAMOUS = 88


def index(path):
    raw = Path(path).read_bytes()
    size = struct.unpack("<Q", raw[:8])[0]
    begin, end = json.loads(raw[8 : 8 + size])["shows"]["data_offsets"]
    return json.loads(raw[8 + size + begin : 8 + size + end])


def main():
    shows = index(sys.argv[1])
    traits = Path(__file__).parents[2] / "crates/recommend/src/traits.rs"
    known = traits.read_text(encoding="utf-8")
    named = {}
    for show in shows:
        for name in [show["name"], *show.get("aliases", [])]:
            named.setdefault(name.casefold(), []).append(show)
    out = []
    for line in SERIES.strip().splitlines():
        name, year, about, terms = line.split("|")
        # What the catalog calls it, where that is something else.
        name, _, other = name.partition("=")
        terms = terms.split()
        for term in terms:
            assert f'"{term}"' in known, f"{name}: no term {term}"
        found = [
            s
            for s in named.get((other or name).casefold(), [])
            if abs(int((s.get("premiered") or "0")[:4]) - int(year)) <= 1
        ]
        found.sort(key=lambda s: (-(s.get("fame") or 0)))
        if not found or not found[0].get("tmdb"):
            print("NOT FOUND", name, year, [s["name"] for s in found])
            continue
        if len(found) > 1:
            print("several", name, [(s["name"], s["premiered"], s["fame"], s.get("tmdb")) for s in found])
        show = found[0]
        out.append(
            {
                "tmdb": show["tmdb"],
                "imdb": show.get("imdb"),
                "name": name,
                "year": int(year),
                "about": about,
                "genres": show["genres"],
                "language": show["language"],
                "fame": show["fame"],
                "terms": terms,
            }
        )
    path = traits.parent / "starter.json"
    lines = ",\n".join(json.dumps(o, ensure_ascii=False) for o in out)
    path.write_text(f"[\n{lines}\n]\n", encoding="utf-8", newline="\n")
    print(len(out), "series")
    famous = sorted({s["tmdb"] for s in shows if s.get("tmdb") and s["fame"] >= FAMOUS})
    path = traits.parent / "famous.json"
    path.write_text(json.dumps(famous, separators=(",", ":")) + "\n", encoding="utf-8", newline="\n")
    print(len(famous), "famous")


if __name__ == "__main__":
    main()
