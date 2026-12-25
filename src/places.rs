//! Place search for the settings and the first setup: names, coordinates and time zones from
//! Open-Meteo, fetched by the server.
//!
//! The provider finds a name only in the one language it is asked in, and only from its first
//! letter on. So the search goes in rounds until a place fits ([`rounds`]): as typed, then in the
//! other languages of the region and in other spellings, then with a slip of the finger.

use std::future::Future;
use std::time::Duration;

use serde_json::Value;
use tokio::task::JoinSet;
use tokio::time::{timeout_at, Instant};

use crate::process::curl_json;

pub mod country;
mod ranking;
mod spelling;

use ranking::{Facts, Rank, Wanted};

/// A result of the place search (fields in alphabetical order).
#[derive(Debug, PartialEq, serde::Serialize)]
pub struct Place {
    /// ISO 3166-1, e.g. "ID"; empty if the provider names none.
    pub country_code: String,
    pub latitude: f64,
    pub longitude: f64,
    pub name: String,
    /// Region and country, to tell apart places of the same name.
    pub region: String,
    pub timezone: String,
    #[serde(skip)]
    rank: Rank,
}

impl Place {
    /// The same place has the same coordinates in every language.
    fn spot(&self) -> (u64, u64) {
        (self.latitude.to_bits(), self.longitude.to_bits())
    }
}

/// Maximum number of results in the place search.
const MAX_PLACES: usize = 8;
/// Hits per question. More than are shown, because the best ones are chosen here.
const HITS: usize = 20;
/// Hits for the first letters alone: the most the provider gives.
const HITS_SIMILAR: usize = 100;
/// For all rounds together. Clearly below the 20 s after which the router ends a request, so that
/// the page always gets an answer.
const LIMIT: Duration = Duration::from_secs(12);
/// The languages in which people in and around Switzerland write places: "Zurigo", "Genève".
const REGIONAL: [&str; 4] = ["de", "fr", "it", "en"];

/// First language in `Accept-Language` if it starts with exactly two letters. Only these two
/// letters go into the URL.
fn header_lang(accept: Option<&str>) -> Option<String> {
    let first = accept?.split([',', ';']).next()?;
    let lang = first.trim().split('-').next()?;
    let plain = lang.len() == 2 && lang.bytes().all(|b| b.is_ascii_alphabetic());
    plain.then(|| lang.to_ascii_lowercase())
}

/// Languages of the first round, the names in the first one win: the language of the app, that of
/// the browser, and English, which knows the most places.
pub fn languages(app: &str, accept: Option<&str>) -> Vec<String> {
    let mut all = vec![app.to_string()];
    for lang in header_lang(accept).into_iter().chain(["en".to_string()]) {
        if !all.contains(&lang) {
            all.push(lang);
        }
    }
    all
}

/// One question to the provider.
#[derive(Debug, Clone, PartialEq)]
struct Ask {
    text: String,
    lang: String,
    /// Only places in this country.
    country: Option<String>,
    /// `text` is only the beginning of this name: take the places that are written like it.
    like: Option<String>,
}

/// Place search for `text`; `langs` from [`languages`], `home` = country of the person (code from
/// [`country`]). `None` = unreachable, or too slow to find anything.
pub async fn geocode(text: &str, langs: &[String], home: Option<&str>) -> Option<Vec<Place>> {
    let (name, postcode) = spelling::needle(text);
    let home = home.map(String::from);
    let rounds = rounds(&name, langs, home.as_deref());
    let question = |ask| search(ask, postcode.clone(), home.clone());
    let found = gather(rounds, Instant::now() + LIMIT, question).await?;
    Some(ranking::best(found, MAX_PLACES))
}

/// Asks round by round until a place fits or the time is up; what was found by then counts.
async fn gather<F, Q>(rounds: Vec<Vec<Ask>>, until: Instant, question: Q) -> Option<Vec<Place>>
where
    F: Future<Output = Option<Vec<Place>>> + Send + 'static,
    Q: Fn(Ask) -> F,
{
    let mut found = Vec::new();
    for asks in rounds.into_iter().filter(|asks| !asks.is_empty()) {
        let answers = answers(asks.into_iter().map(&question), until).await;
        // Without the internet the next round would only take more time.
        let over = answers.is_empty() || Instant::now() >= until;
        for places in answers {
            ranking::merge(&mut found, places);
        }
        if found.iter().any(|p| p.rank.fits) {
            break;
        }
        if over {
            // "Nothing found" would not be true for a search that was cut short.
            return (!found.is_empty()).then_some(found);
        }
    }
    Some(found)
}

/// The answers that arrive before `until`. All questions run at once, but their answers keep the
/// order: the person's own language comes first. Dropping the set ends the questions still
/// running, also when the page gives up because someone types on.
async fn answers<F>(questions: impl Iterator<Item = F>, until: Instant) -> Vec<Vec<Place>>
where
    F: Future<Output = Option<Vec<Place>>> + Send + 'static,
{
    let mut running = JoinSet::new();
    for (n, question) in questions.enumerate() {
        running.spawn(async move { (n, question.await) });
    }
    let mut got = Vec::new();
    while let Ok(Some(done)) = timeout_at(until, running.join_next()).await {
        if let Ok((n, Some(places))) = done {
            got.push((n, places));
        }
    }
    got.sort_by_key(|(n, _)| *n);
    got.into_iter().map(|(_, places)| places).collect()
}

/// The questions, round by round; each round is only asked if the one before found nothing that
/// fits.
fn rounds(text: &str, langs: &[String], home: Option<&str>) -> Vec<Vec<Ask>> {
    let ask = |text: &str, lang: &str| Ask {
        text: text.into(),
        lang: lang.into(),
        country: None,
        like: None,
    };
    let at_home = |ask: Ask| Ask {
        country: home.map(String::from),
        ..ask
    };
    let Some(own) = langs.first().filter(|_| !text.is_empty()) else {
        return Vec::new();
    };
    if spelling::is_postcode(text) {
        // The same number exists in many countries.
        let mut rounds = vec![vec![at_home(ask(text, own))], vec![ask(text, own)]];
        rounds.dedup();
        return rounds;
    }
    let others: Vec<_> = REGIONAL
        .into_iter()
        .filter(|r| langs.iter().all(|l| l != r))
        .collect();

    let mut typed: Vec<_> = langs.iter().map(|l| ask(text, l)).collect();
    if home.is_some() {
        typed.push(at_home(ask(text, own)));
    }
    let mut spelled: Vec<_> = spelling::variants(text)
        .iter()
        .map(|v| ask(v, own))
        .collect();
    spelled.extend(others.iter().map(|l| ask(text, l)));

    let start: String = text.chars().take(3).collect();
    let mut similar = Vec::new();
    if text.chars().count() > 4 {
        for lang in std::iter::once(own.as_str()).chain(others) {
            similar.push(Ask {
                like: Some(text.into()),
                ..at_home(ask(&start, lang))
            });
        }
    }
    vec![typed, spelled, similar]
}

async fn search(ask: Ask, postcode: Option<String>, home: Option<String>) -> Option<Vec<Place>> {
    // curl encodes the search text itself; after `name=`, even an `@` has no special meaning.
    let q = format!("name={}", ask.text);
    let count = if ask.like.is_some() {
        HITS_SIMILAR
    } else {
        HITS
    };
    let mut url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?count={count}&language={}&format=json",
        ask.lang
    );
    if let Some(country) = &ask.country {
        url += &format!("&countryCode={country}");
    }
    let v = curl_json(&["-G", "--data-urlencode", &q, &url]).await?;
    let wanted = Wanted {
        name: ask.like.as_ref().unwrap_or(&ask.text),
        postcode: postcode.as_deref(),
        home: home.as_deref(),
    };
    let mut found = places(&v, &wanted);
    if let Some(name) = &ask.like {
        found.retain(|p| p.rank.settlement && spelling::similar(name, &p.name));
    }
    Some(found)
}

/// Place for coordinates: the provider has no name for them, but it knows the time zone. `None` =
/// unreachable.
pub async fn at(latitude: f64, longitude: f64) -> Option<Vec<Place>> {
    let url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={latitude}&longitude={longitude}\
         &timezone=auto&daily=sunrise&forecast_days=1"
    );
    let v = curl_json(&[&url]).await?;
    Some(vec![Place {
        country_code: String::new(),
        latitude,
        longitude,
        name: format!("{latitude}, {longitude}"),
        region: String::new(),
        timezone: v.get("timezone")?.as_str()?.to_string(),
        rank: Rank::default(),
    }])
}

/// Results from a response, ranked by what is `wanted`. Without a match, `results` is missing; entries without coordinates or a time zone are unusable and
/// dropped.
fn places(v: &Value, wanted: &Wanted) -> Vec<Place> {
    let list = v.get("results").and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .filter_map(|r| place(r, wanted))
        .collect()
}

fn place(r: &Value, wanted: &Wanted) -> Option<Place> {
    let text = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or_default();
    let region: Vec<_> = [text("admin1"), text("country")]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    let codes = r.get("postcodes").and_then(Value::as_array);
    let facts = Facts {
        population: r.get("population").and_then(Value::as_u64).unwrap_or(0),
        // GeoNames calls every kind of town and village PPL or PPL with an addition.
        settlement: text("feature_code").starts_with("PPL"),
        postcodes: codes
            .into_iter()
            .flatten()
            .filter_map(|c| c.as_str().map(String::from))
            .collect(),
    };
    let name = r.get("name")?.as_str()?;
    Some(Place {
        country_code: text("country_code").to_string(),
        latitude: r.get("latitude")?.as_f64()?,
        longitude: r.get("longitude")?.as_f64()?,
        name: name.to_string(),
        region: region.join(", "),
        timezone: r.get("timezone")?.as_str()?.to_string(),
        rank: ranking::rank(name, text("country_code"), &facts, wanted),
    })
}

#[cfg(test)]
mod tests;
