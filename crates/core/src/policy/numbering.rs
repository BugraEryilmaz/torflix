//! Two listings of a series that split it into seasons differently, such as
//! TVmaze's season 5 being the last episodes of TMDB's season 4. Matched by
//! number they would mix up episodes years apart, so they are matched by
//! the days the episodes aired, in order.

use std::collections::{BTreeMap, HashMap};

use super::follow::{Number, date_ms};

/// A regular episode as one listing has it: its number, and its date as
/// YYYY-MM-DD.
pub type Listed<'a> = (Number, Option<&'a str>);

/// So many episodes of a season must be in another season of the other
/// listing: one alone is more likely an episode filed elsewhere.
const SPLIT_MIN: usize = 2;

/// The number in `to` of each episode in `from` it has, when the two split
/// the series into seasons differently: when most of a season of `from` is,
/// by its dates, in a season of `to` with another number. `None` when the
/// seasons are the same, however the dates within them differ.
pub fn renumbered(from: &[Listed], to: &[Listed]) -> Option<BTreeMap<Number, Number>> {
    let (from, to) = (in_order(from), in_order(to));
    let matched = same_days(&from, &to);

    // Where most of each season went.
    let mut went: BTreeMap<u32, BTreeMap<u32, usize>> = BTreeMap::new();
    for &(a, b) in &matched {
        *went
            .entry(from[a].0.0)
            .or_default()
            .entry(to[b].0.0)
            .or_default() += 1;
    }
    let mut split = false;
    let mut seasons: HashMap<u32, u32> = HashMap::new();
    for (season, targets) in went {
        let Some((target, count)) = targets.into_iter().max_by_key(|(_, count)| *count) else {
            continue;
        };
        let dated = from
            .iter()
            .filter(|(number, day)| number.0 == season && day.is_some())
            .count();
        split |= target != season && count >= SPLIT_MIN && count * 2 > dated;
        seasons.insert(season, target);
    }
    if !split {
        return None;
    }

    let mut moved: BTreeMap<Number, Number> = BTreeMap::new();
    let mut start = (0, 0);
    for (a, b) in matched.into_iter().chain([(from.len(), to.len())]) {
        // Between two that match, as many episodes of a season on both
        // sides are the same ones, with a date wrong or missing in one.
        let mut left: BTreeMap<u32, (Vec<Number>, Vec<Number>)> = BTreeMap::new();
        for (number, _) in &from[start.0..a] {
            if let Some(target) = seasons.get(&number.0) {
                left.entry(*target).or_default().0.push(*number);
            }
        }
        for (number, _) in &to[start.1..b] {
            left.entry(number.0).or_default().1.push(*number);
        }
        for (ours, theirs) in left.into_values() {
            if ours.len() == theirs.len() {
                moved.extend(ours.into_iter().zip(theirs));
            }
        }
        if a < from.len() {
            moved.insert(from[a].0, to[b].0);
        }
        start = (a + 1, b + 1);
    }
    Some(moved)
}

type Day = (Number, Option<i64>);

fn in_order(list: &[Listed]) -> Vec<Day> {
    let mut days: Vec<Day> = list
        .iter()
        .map(|(number, date)| (*number, date.and_then(date_ms).map(|ms| ms / 86_400_000)))
        .collect();
    days.sort_unstable();
    days.dedup_by_key(|(number, _)| *number);
    days
}

/// The episodes of the two lists that aired on the same day, as positions
/// in both, in order. Between those, the ones a day apart: a listing may
/// have the date of another time zone.
fn same_days(from: &[Day], to: &[Day]) -> Vec<(usize, usize)> {
    let exact = longest(from, to, 0);
    let mut all = Vec::new();
    let mut start = (0, 0);
    for (a, b) in exact.into_iter().chain([(from.len(), to.len())]) {
        let near = longest(&from[start.0..a], &to[start.1..b], 1);
        all.extend(near.iter().map(|(x, y)| (x + start.0, y + start.1)));
        if a < from.len() {
            all.push((a, b));
        }
        start = (a + 1, b + 1);
    }
    all
}

/// The most pairs of episodes no more than `within` days apart that keep the
/// order of both lists, so one with a wrong date does not pull others along.
/// It is the longest increasing run through the pairs, which are few.
fn longest(from: &[Day], to: &[Day], within: i64) -> Vec<(usize, usize)> {
    let mut on: HashMap<i64, Vec<usize>> = HashMap::new();
    for (b, (_, day)) in to.iter().enumerate() {
        if let Some(day) = day {
            on.entry(*day).or_default().push(b);
        }
    }
    // Each pair with the one before it in its run, and the pair that ends
    // the best run of each length.
    let mut pairs: Vec<(usize, usize, Option<usize>)> = Vec::new();
    let mut ends: Vec<usize> = Vec::new();
    for (a, (_, day)) in from.iter().enumerate() {
        let Some(day) = day else { continue };
        let mut near: Vec<usize> = (day - within..=day + within)
            .filter_map(|day| on.get(&day))
            .flatten()
            .copied()
            .collect();
        // Last first, so a run takes only one of them.
        near.sort_unstable_by(|x, y| y.cmp(x));
        for b in near {
            let length = ends.partition_point(|&end| pairs[end].1 < b);
            let before = length.checked_sub(1).map(|shorter| ends[shorter]);
            match ends.get_mut(length) {
                Some(end) => *end = pairs.len(),
                None => ends.push(pairs.len()),
            }
            pairs.push((a, b, before));
        }
    }
    let mut run = Vec::new();
    let mut at = ends.last().copied();
    while let Some(pair) = at {
        let (a, b, before) = pairs[pair];
        run.push((a, b));
        at = before;
    }
    run.reverse();
    run
}

#[cfg(test)]
mod tests {
    use super::*;

    fn season<'a>(season: u32, dates: &[&'a str]) -> Vec<Listed<'a>> {
        dates
            .iter()
            .zip(1..)
            .map(|(date, n)| ((season, n), Some(*date).filter(|d| !d.is_empty())))
            .collect()
    }

    #[test]
    fn a_season_split_in_two_is_matched_by_its_dates() {
        let from = [
            season(1, &["2021-09-13", "2021-09-20"]),
            season(2, &["2022-03-20", "2022-03-27", "2022-04-03"]),
            // The first has another date there.
            season(3, &["2022-09-25", "2022-10-09", "2022-10-16"]),
        ]
        .concat();
        let to = [
            // A day late, as in another time zone, and one with no date.
            season(
                1,
                &["2021-09-13", "2021-09-20", "2022-03-21", "", "2022-04-03"],
            ),
            season(2, &["2022-10-02", "2022-10-09", "2022-10-16"]),
            // Not in the first list, and none of its episodes.
            season(3, &["2023-10-01", "2023-10-08"]),
        ]
        .concat();
        let moved = renumbered(&from, &to).expect("split differently");
        let moved: Vec<_> = moved.into_iter().collect();
        assert_eq!(
            moved,
            [
                ((1, 1), (1, 1)),
                ((1, 2), (1, 2)),
                ((2, 1), (1, 3)),
                ((2, 2), (1, 4)),
                ((2, 3), (1, 5)),
                ((3, 1), (2, 1)),
                ((3, 2), (2, 2)),
                ((3, 3), (2, 3)),
            ]
        );
    }

    #[test]
    fn whole_seasons_released_in_a_day_keep_their_order() {
        let from = [
            season(3, &["2019-07-19"; 3]),
            season(4, &["2020-04-03"; 2]),
            season(5, &["2021-09-03", "2021-09-03", "2021-12-03"]),
        ]
        .concat();
        let to = [
            season(
                2,
                &[
                    "2019-07-19",
                    "2019-07-19",
                    "2019-07-19",
                    "2020-04-03",
                    "2020-04-03",
                ],
            ),
            season(3, &["2021-09-03", "2021-09-03", "2021-12-03"]),
        ]
        .concat();
        let moved = renumbered(&from, &to).expect("split differently");
        assert_eq!(moved[&(3, 3)], (2, 3));
        assert_eq!(moved[&(4, 1)], (2, 4));
        assert_eq!(moved[&(5, 3)], (3, 3));
        assert_eq!(moved.len(), 8);
    }

    #[test]
    fn the_same_seasons_are_left_alone() {
        let ours = [
            season(1, &["2024-01-01", "2024-01-08", "2024-01-15"]),
            season(2, &["2025-01-06", "2025-01-13"]),
        ]
        .concat();
        assert_eq!(renumbered(&ours, &ours), None);
        // A double first episode counted once shifts numbers, not seasons.
        let shifted = [
            season(1, &["2024-01-01", "2024-01-01", "2024-01-08", "2024-01-15"]),
            season(2, &["2025-01-06", "2025-01-13"]),
        ]
        .concat();
        assert_eq!(renumbered(&shifted, &ours), None);
        // One episode filed under the season before is no split.
        let filed = [
            season(1, &["2024-01-01", "2024-01-08", "2024-01-15", "2025-01-06"]),
            season(2, &["2025-01-13"]),
        ]
        .concat();
        assert_eq!(renumbered(&ours, &filed), None);
        // Nothing to tell by.
        assert_eq!(renumbered(&ours, &[]), None);
        assert_eq!(renumbered(&[], &ours), None);
        assert_eq!(renumbered(&season(1, &["", ""]), &ours), None);
    }
}
