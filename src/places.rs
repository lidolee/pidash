//! Place search for the settings and the first setup: names, coordinates and time zones from
//! Open-Meteo, fetched by the server.

use serde_json::Value;

use crate::process::curl_json;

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
    population: u64,
}

impl Place {
    /// The same place has the same coordinates in every language.
    fn spot(&self) -> (u64, u64) {
        (self.latitude.to_bits(), self.longitude.to_bits())
    }
}

/// Maximum number of results in the place search.
const MAX_PLACES: usize = 8;

/// Language of the place search from `Accept-Language`: the first entry if it starts with exactly two
/// letters, otherwise English. Only these two letters go into the URL.
pub fn search_lang(accept: Option<&str>) -> String {
    let first = accept.unwrap_or_default().split([',', ';']).next();
    let lang = first.and_then(|l| l.trim().split('-').next());
    lang.filter(|l| l.len() == 2 && l.bytes().all(|b| b.is_ascii_alphabetic()))
        .unwrap_or("en")
        .to_ascii_lowercase()
}

/// Place search at Open-Meteo; `lang` from [`search_lang`]. It only finds names
/// in the requested language ("Mecca" in German only in the USA), so English is always searched too.
/// `None` = unreachable.
pub async fn geocode(name: &str, lang: &str) -> Option<Vec<Place>> {
    if lang == "en" {
        return search(name, lang).await;
    }
    match tokio::join!(search(name, lang), search(name, "en")) {
        (Some(own), Some(english)) => Some(merge(own, english)),
        (own, english) => own.or(english),
    }
}

async fn search(name: &str, lang: &str) -> Option<Vec<Place>> {
    // curl encodes the search text itself; after `name=`, even an `@` has no special meaning.
    let q = format!("name={name}");
    let url = format!(
        "https://geocoding-api.open-meteo.com/v1/search?count={MAX_PLACES}&language={lang}&format=json"
    );
    let v = curl_json(&["-G", "--data-urlencode", &q, &url]).await?;
    Some(places(&v))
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
        population: 0,
    }])
}

/// Both lists without duplicates, in the provider's order and with the names in the user's language
/// first. Only the top entry is decided by the population of the two first results.
fn merge(own: Vec<Place>, english: Vec<Place>) -> Vec<Place> {
    let people = |l: &[Place]| l.first().map_or(0, |p| p.population);
    let first = (people(&english) > people(&own)).then(|| english[0].spot());
    let mut all = own;
    for p in english {
        if all.iter().all(|a| a.spot() != p.spot()) {
            all.push(p);
        }
    }
    all.sort_by_key(|p| Some(p.spot()) != first);
    all.truncate(MAX_PLACES);
    all
}

/// Results from the response. Without a match, `results` is missing; entries without coordinates or a
/// time zone are unusable and dropped.
fn places(v: &Value) -> Vec<Place> {
    let list = v.get("results").and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .filter_map(|r| {
            let text = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or_default();
            let region: Vec<_> = [text("admin1"), text("country")]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect();
            Some(Place {
                country_code: text("country_code").to_string(),
                latitude: r.get("latitude")?.as_f64()?,
                longitude: r.get("longitude")?.as_f64()?,
                name: r.get("name")?.as_str()?.to_string(),
                region: region.join(", "),
                timezone: r.get("timezone")?.as_str()?.to_string(),
                population: r.get("population").and_then(Value::as_u64).unwrap_or(0),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn place_search_only_takes_a_validated_language() {
        for (header, lang) in [
            (Some("de-CH,de;q=0.9,en;q=0.8"), "de"),
            (Some("TR"), "tr"),
            (Some(" ar;q=1"), "ar"),
            (None, "en"),
            (Some(""), "en"),
            (Some("*"), "en"),
            (Some("gsw-CH,de"), "en"),
            (Some("de&count=99"), "en"),
            (Some("d%"), "en"),
            (Some("é"), "en"),
            (Some("&x-y"), "en"),
        ] {
            assert_eq!(search_lang(header), lang, "{header:?}");
        }
    }

    /// Name, country and population as from Open-Meteo; the latitude identifies the place.
    fn hits(list: &[(&str, &str, f64, u64)]) -> Vec<Place> {
        let list: Vec<_> = list
            .iter()
            .map(|(name, country, latitude, people)| {
                json!({"name": name, "country": country, "latitude": latitude, "longitude": 1.0,
                       "timezone": "UTC", "population": (*people > 0).then_some(people)})
            })
            .collect();
        places(&json!({ "results": list }))
    }

    #[test]
    fn place_search_merges_both_languages() {
        let top = |own: &[_], english: &[_]| {
            let all = merge(hits(own), hits(english));
            let all: Vec<_> = all
                .iter()
                .map(|p| (p.name.clone(), p.region.clone()))
                .collect();
            (format!("{}, {}", all[0].0, all[0].1), all.len())
        };
        let usa = ("Mecca", "Vereinigte Staaten", 33.6, 8577);
        let english = [
            ("Mecca", "Saudi Arabia", 21.4, 1_578_722),
            ("Mecca", "United States", 33.6, 8577),
        ];
        assert_eq!(top(&[usa], &english), ("Mecca, Saudi Arabia".into(), 2));
        // In both lists: the name in the user's language wins, even if the entry moves to the top.
        let both = [usa, ("Mekka", "Saudi-Arabien", 21.4, 1_578_722)];
        assert_eq!(top(&both, &english), ("Mekka, Saudi-Arabien".into(), 2));
        let cairo = [
            ("Kairo", "Ägypten", 30.0, 9_606_916),
            ("Qairawān", "Tunesien", 35.7, 139_070),
        ];
        assert_eq!(
            top(&cairo, &[("Kairouan", "Tunisia", 35.7, 139_070)]),
            ("Kairo, Ägypten".into(), 2)
        );
        // Larger places further down do not displace the best result.
        let baar = [
            ("Baar", "Schweiz", 47.2, 20_546),
            ("Baarn", "Niederlande", 52.2, 24_584),
        ];
        assert_eq!(top(&baar, &baar), ("Baar, Schweiz".into(), 2));
        assert_eq!(top(&[], &english).1, 2);
        assert!(merge(vec![], vec![]).is_empty());
        let many: Vec<_> = (0..8).map(|i| ("A", "B", f64::from(i), 0)).collect();
        let other: Vec<_> = (8..16).map(|i| ("A", "B", f64::from(i), 9)).collect();
        assert_eq!(top(&many, &other).1, MAX_PLACES);
    }

    #[test]
    fn place_search_only_takes_complete_results() {
        let v = json!({"results": [
            {"name": "Winterthur", "latitude": 47.5, "longitude": 8.75, "timezone": "Europe/Zurich",
             "admin1": "Zurich", "country": "Switzerland", "elevation": 447.0},
            {"name": "No time zone", "latitude": 1.0, "longitude": 2.0},
            {"name": "Country only", "latitude": 1, "longitude": 2, "timezone": "UTC", "country": "X"},
        ]});
        let p = places(&v);
        assert_eq!(p.len(), 2);
        assert_eq!(
            (p[0].name.as_str(), p[0].region.as_str()),
            ("Winterthur", "Zurich, Switzerland")
        );
        assert_eq!((p[0].latitude, p[0].longitude), (47.5, 8.75));
        assert_eq!(p[0].timezone, "Europe/Zurich");
        assert_eq!(p[1].region, "X");
        // No match: Open-Meteo omits `results`.
        assert_eq!(places(&json!({"generationtime_ms": 0.5})), vec![]);
    }
}
