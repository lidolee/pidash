//! The place search without the provider: what is asked, and which hit comes first.

use super::*;
use serde_json::json;

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn only_a_validated_language_goes_into_the_address() {
    for (app, header, langs) in [
        ("it", Some("it-CH,it;q=0.9"), &["it", "en"][..]),
        ("it", Some("de-CH,de;q=0.9,en;q=0.8"), &["it", "de", "en"]),
        ("en", Some("TR"), &["en", "tr"]),
        ("en", Some(" ar;q=1"), &["en", "ar"]),
        ("de", None, &["de", "en"]),
        ("en", Some(""), &["en"]),
        ("en", Some("*"), &["en"]),
        ("en", Some("gsw-CH,de"), &["en"]),
        ("en", Some("de&count=99"), &["en"]),
        ("en", Some("d%"), &["en"]),
        ("en", Some("é"), &["en"]),
        ("en", Some("&x-y"), &["en"]),
    ] {
        assert_eq!(languages(app, header), langs, "{header:?}");
    }
}

/// "text/language", with the country, and with `~` if similar names count.
fn asked(text: &str, langs: &[&str], home: Option<&str>) -> Vec<Vec<String>> {
    let line = |a: Ask| {
        let country = a.country.map_or(String::new(), |c| format!("@{c}"));
        let like = a.like.map_or("", |_| "~");
        format!("{like}{}/{}{country}", a.text, a.lang)
    };
    rounds(text, &strings(langs), home)
        .into_iter()
        .map(|asks| asks.into_iter().map(line).collect())
        .collect()
}

#[test]
fn each_round_asks_in_a_wider_circle() {
    assert_eq!(
        asked("Zuerich", &["it", "en"], Some("CH")),
        [
            strings(&["Zuerich/it", "Zuerich/en", "Zuerich/it@CH"]),
            strings(&["Zürich/it", "Zuerich/de", "Zuerich/fr"]),
            strings(&["~Zue/it@CH", "~Zue/de@CH", "~Zue/fr@CH"]),
        ]
    );
    // Without a known country everywhere is searched.
    assert_eq!(
        asked("Zurigo", &["de", "en"], None),
        [
            strings(&["Zurigo/de", "Zurigo/en"]),
            strings(&["Zurigo/fr", "Zurigo/it"]),
            strings(&["~Zur/de", "~Zur/fr", "~Zur/it"]),
        ]
    );
    assert_eq!(
        asked("8400", &["it", "en"], Some("CH")),
        [strings(&["8400/it@CH"]), strings(&["8400/it"])]
    );
    assert_eq!(asked("8400", &["it"], None), [strings(&["8400/it"])]);
    assert_eq!(asked("Uri", &["it"], None)[2], strings(&[]), "too short");
    assert!(asked("", &["it"], None).is_empty());
}

/// A place as from Open-Meteo: name, country, kind, population (0 = not given).
type Hit = (&'static str, &'static str, &'static str, u64);

/// The latitude identifies the place, so it is derived from the country and the population.
fn hits(list: &[Hit], asked: &str, home: Option<&str>) -> Vec<Place> {
    let spot = |country: &str, people: u64| {
        let letters = country.bytes().fold(0, |n, b| n * 26 + u32::from(b));
        f64::from(letters) + people as f64 / 1e9
    };
    let list: Vec<_> = list
        .iter()
        .map(|(name, country, kind, people)| {
            json!({"name": name, "country_code": country, "feature_code": kind,
                   "latitude": spot(country, *people), "longitude": 1.0, "timezone": "UTC",
                   "population": (*people > 0).then_some(people)})
        })
        .collect();
    places(&json!({ "results": list }), &wanted(asked, home))
}

fn wanted<'a>(name: &'a str, home: Option<&'a str>) -> Wanted<'a> {
    Wanted {
        name,
        home,
        ..Wanted::default()
    }
}

/// Name and country of the results for `text`, typed in Switzerland; one list per question.
fn order(text: &str, answers: &[&[Hit]]) -> Vec<String> {
    let mut all = Vec::new();
    for list in answers {
        ranking::merge(&mut all, hits(list, text, Some("CH")));
    }
    let all = ranking::best(all, MAX_PLACES);
    let line = |p: &Place| format!("{} {}", p.name, p.country_code);
    all.iter().map(line).collect()
}

#[test]
fn the_likely_country_comes_first() {
    let win = [
        ("Winnipeg", "CA", "PPLA", 749_607),
        ("Windhoek", "NA", "PPLC", 386_219),
        ("Winterberg", "CH", "MT", 0),
        ("Winterthur", "CH", "PPLA2", 111_840),
    ];
    assert_eq!(
        order("Win", &[&win]),
        [
            "Winterthur CH",
            "Winnipeg CA",
            "Windhoek NA",
            "Winterberg CH"
        ]
    );
    // A small place abroad with exactly this name does not win over the town nearby …
    let winter = [
        ("Winter", "US", "PPL", 299),
        ("Winterthur", "CH", "PPLA2", 111_840),
    ];
    assert_eq!(order("Winter", &[&winter])[0], "Winterthur CH");
    // … but a city does, over a hamlet nearby that only begins like it.
    let london = [
        ("Londonhof", "CH", "PPL", 0),
        ("London", "GB", "PPLC", 8_961_989),
    ];
    assert_eq!(order("London", &[&london])[0], "London GB");
}

#[test]
fn a_town_comes_before_the_country_of_the_same_name() {
    let luxembourg = [
        ("Lussemburgo", "LU", "PCLI", 686_970),
        ("Lussemburgo", "LU", "PPLC", 76_684),
    ];
    let singapore = [
        ("Singapore", "SG", "PPLC", 5_638_700),
        ("Singapore", "SG", "PCLI", 5_638_676),
    ];
    let rome = [
        ("Romania", "RO", "PCLI", 19_020_271),
        ("Rom", "IT", "PPLC", 2_318_895),
    ];
    for (typed, hits, people) in [
        ("Lussemburgo", luxembourg, 76_684),
        ("Singapore", singapore, 5_638_700),
        ("Rom", rome, 2_318_895),
    ] {
        let found = hits_first(&hits, typed);
        assert_eq!(found, format!("{people}"), "{typed}");
    }
}

/// The population of the first result, which tells apart places of the same name.
fn hits_first(list: &[Hit], typed: &str) -> String {
    let first = &ranking::best(hits(list, typed, Some("CH")), 1)[0];
    format!("{:.0}", first.latitude.fract() * 1e9)
}

#[test]
fn a_postcode_next_to_the_name_picks_one_of_several_towns() {
    let list = json!({"results": [
        {"name": "Buchs", "admin1": "SG", "population": 10_418, "postcodes": ["9470"], "latitude": 47.2,
         "country_code": "CH", "feature_code": "PPL", "longitude": 9, "timezone": "UTC"},
        {"name": "Buchs", "admin1": "AG", "population": 6_599, "postcodes": ["5033"], "latitude": 47.4,
         "country_code": "CH", "feature_code": "PPL", "longitude": 8, "timezone": "UTC"},
    ]});
    for (typed, region) in [
        ("5033 Buchs", "AG"),
        ("9470 Buchs", "SG"),
        ("Buchs", "SG"),
        ("1234 Buchs", "SG"),
    ] {
        let (name, postcode) = spelling::needle(typed);
        let wanted = Wanted {
            postcode: postcode.as_deref(),
            ..wanted(&name, Some("CH"))
        };
        let best = ranking::best(places(&list, &wanted), 8);
        assert_eq!(best[0].region, region, "{typed}");
    }
}

#[test]
fn a_postcode_finds_its_village() {
    let list: Vec<_> = [
        ("Roquebrune-sur-Argens", "FR", 12_485, "83520", 43.4),
        ("Ricketwil", "CH", 0, "8352", 47.5),
    ]
    .into_iter()
    .map(|(name, country, people, code, latitude)| {
        json!({"name": name, "country_code": country, "feature_code": "PPL", "postcodes": [code],
               "population": people, "latitude": latitude, "longitude": 1, "timezone": "UTC"})
    })
    .collect();
    let found = places(&json!({ "results": list }), &wanted("8352", Some("CH")));
    let names: Vec<_> = ranking::best(found, 8)
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, ["Ricketwil", "Roquebrune-sur-Argens"]);
}

#[test]
fn the_name_in_the_own_language_wins() {
    // "Mecca" is known in German only in the USA.
    let own = [
        ("Mecca", "US", "PPL", 8577),
        ("Mekka", "SA", "PPLA", 1_578_722),
    ];
    let english = [
        ("Mecca", "SA", "PPLA", 1_578_722),
        ("Mecca", "US", "PPL", 8577),
    ];
    assert_eq!(order("Mecca", &[&own, &english]), ["Mekka SA", "Mecca US"]);
    assert_eq!(order("Mecca", &[&[], &english]).len(), 2);
    assert!(order("Mecca", &[&[], &[]]).is_empty());
    let many: Vec<Hit> = (1..=20).map(|n| ("A", "DE", "PPL", n)).collect();
    assert_eq!(order("A", &[&many]).len(), MAX_PLACES);
}

#[test]
fn a_fitting_place_ends_the_search() {
    let fits = |hit: Hit, asked: &str| hits(&[hit], asked, Some("CH"))[0].rank.fits;
    assert!(fits(("Zurigo", "CH", "PPLA", 415_367), "Zuri"), "at home");
    assert!(fits(("London", "GB", "PPLC", 8_961_989), "london"), "exact");
    assert!(!fits(("Londra", "IN", "PPL", 0), "Londra"), "a hamlet");
    assert!(!fits(("Freiburghaus", "CH", "PPL", 0), "Freiburg"));
    assert!(fits(("Uster", "CH", "PPL", 0), "uster"), "exact at home");
    assert!(!fits(("Genfeld", "DE", "PPL", 0), "Genf"), "only similar");
    assert!(
        !fits(("St. Gallen", "CH", "AIRP", 0), "St. Gallen"),
        "airport"
    );
}

#[test]
fn only_complete_results_count() {
    let v = json!({"results": [
        {"name": "Winterthur", "latitude": 47.5, "longitude": 8.75, "timezone": "Europe/Zurich",
         "admin1": "Zurich", "country": "Switzerland", "elevation": 447.0},
        {"name": "No time zone", "latitude": 1.0, "longitude": 2.0},
        {"name": "Country only", "latitude": 1, "longitude": 2, "timezone": "UTC", "country": "X"},
    ]});
    let p = places(&v, &wanted("Winterthur", None));
    assert_eq!(p.len(), 2);
    assert_eq!(
        (p[0].name.as_str(), p[0].region.as_str()),
        ("Winterthur", "Zurich, Switzerland")
    );
    assert_eq!((p[0].latitude, p[0].longitude), (47.5, 8.75));
    assert_eq!(p[0].timezone, "Europe/Zurich");
    assert_eq!(p[1].region, "X");
    // No match: Open-Meteo omits `results`.
    assert_eq!(
        places(&json!({"generationtime_ms": 0.5}), &wanted("x", None)),
        vec![]
    );
}

/// Runs the rounds for "Freiburg" typed in Italian in Switzerland against `provider`, which gets the
/// language of each question.
async fn search_with<F>(provider: impl Fn(String) -> F) -> Option<Vec<Place>>
where
    F: Future<Output = Option<Vec<Place>>> + Send + 'static,
{
    let rounds = rounds("Freiburg", &strings(&["it", "en"]), Some("CH"));
    gather(rounds, Instant::now() + LIMIT, |ask| provider(ask.lang)).await
}

fn freiburg(list: &[Hit]) -> Option<Vec<Place>> {
    Some(hits(list, "Freiburg", Some("CH")))
}

#[tokio::test]
async fn a_hamlet_with_the_same_beginning_does_not_end_the_search() {
    let found = search_with(|lang| async move {
        match lang.as_str() {
            "de" => freiburg(&[("Freiburg", "CH", "PPLA", 38_365)]),
            _ => freiburg(&[
                ("Freiburg im Breisgau", "DE", "PPL", 215_966),
                ("Freiburghaus", "CH", "PPL", 0),
            ]),
        }
    });
    let best = ranking::best(found.await.unwrap(), 8);
    assert_eq!((best[0].name.as_str(), best.len()), ("Freiburg", 3));
}

#[tokio::test(start_paused = true)]
async fn a_question_that_hangs_does_not_cost_the_places_already_found() {
    let start = Instant::now();
    let found = search_with(|lang| async move {
        if lang == "en" {
            std::future::pending::<()>().await;
        }
        freiburg(&[("Freiburg im Breisgau", "DE", "PPL", 215_966)])
    });
    assert_eq!(found.await.unwrap().len(), 1);
    assert_eq!(start.elapsed().as_secs(), LIMIT.as_secs());

    let silent = search_with(|_| std::future::pending());
    assert_eq!(silent.await, None, "no answer at all");
    let cut_short = search_with(|lang| async move {
        if lang == "en" {
            std::future::pending::<()>().await;
        }
        freiburg(&[])
    });
    assert_eq!(cut_short.await, None, "it may well exist");
    let unknown = search_with(|_| async { freiburg(&[]) });
    assert_eq!(unknown.await, Some(vec![]), "no such place");
}
