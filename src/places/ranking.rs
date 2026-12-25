//! Which hit comes first. The provider sorts by its own idea of relevance and does not know where
//! the person lives: "Win" is Winnipeg there, in Switzerland it is Winterthur.

use super::spelling::folded;
use super::Place;

/// A place in the own country counts like one with a hundred times the people, a name typed in
/// full and a postcode typed with it like one with a thousand times each.
const HOME: u64 = 100;
const EXACT: u64 = 1000;
/// Villages often have no number of people. More than everything that is no settlement.
const VILLAGE: u64 = 100;
/// From this size on, a name typed in full means the place abroad (London, but not the hamlet
/// Londra), and the beginning of a name the place at home.
const TOWN: u64 = 10_000;

/// What someone is looking for.
#[derive(Debug, Default, Clone, Copy)]
pub struct Wanted<'a> {
    /// The name, or a postcode alone.
    pub name: &'a str,
    /// Typed next to the name, to tell apart places of the same name: "5033 Buchs".
    pub postcode: Option<&'a str>,
    /// The country of the person.
    pub home: Option<&'a str>,
}

/// What the provider says about a place beyond what the page gets.
#[derive(Debug, Default)]
pub struct Facts {
    pub population: u64,
    /// A town or village, not a country, a mountain or an airport.
    pub settlement: bool,
    pub postcodes: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rank {
    pub weight: u64,
    pub settlement: bool,
    /// Very likely what was meant: no further search is needed.
    pub fits: bool,
}

/// Rank of the place `name` in `country`.
pub fn rank(name: &str, country: &str, facts: &Facts, wanted: &Wanted) -> Rank {
    let has = |code: &str| facts.postcodes.iter().any(|p| p == code);
    let exact = folded(name) == folded(wanted.name) || has(wanted.name);
    let at_home = wanted.home == Some(country);
    // A country has more people than its capital of the same name, but the town is meant.
    let people = match facts.settlement {
        true => facts.population.max(VILLAGE),
        false => 1,
    };
    let factor = |applies: bool, n: u64| if applies { n } else { 1 };
    Rank {
        weight: people
            * factor(at_home, HOME)
            * factor(exact, EXACT)
            * factor(wanted.postcode.is_some_and(has), EXACT),
        settlement: facts.settlement,
        // A hamlet at home that only begins like it is not enough: the town may have this name in
        // a language not asked yet.
        fits: facts.settlement && (at_home || exact) && (people >= TOWN || (at_home && exact)),
    }
}

/// Adds `more` to `all`. A place already there keeps its name, which is in the person's language,
/// and gets the better rank of the two.
pub fn merge(all: &mut Vec<Place>, more: Vec<Place>) {
    for p in more {
        match all.iter_mut().find(|a| a.spot() == p.spot()) {
            Some(known) if known.rank.weight < p.rank.weight => known.rank = p.rank,
            Some(_) => {}
            None => all.push(p),
        }
    }
}

/// The best `max` places; those of equal weight stay in the provider's order.
pub fn best(mut all: Vec<Place>, max: usize) -> Vec<Place> {
    all.sort_by_key(|p| std::cmp::Reverse(p.rank.weight));
    all.truncate(max);
    all
}
