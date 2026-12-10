//! A claim statement must be English whatever the language of its source (spec 0059). The
//! prompt says so, but a small model sometimes keeps one word of the source ("Tailspin Toys'
//! payment terms are 60 días."). This is the deterministic guard: which words of a statement
//! are the source's own, so that the statement can be sent back once for rewording.

use std::collections::BTreeSet;

/// Shortest word that is checked: shorter words ("de", "es", "la") are too often shared.
const MIN_WORD_CHARS: usize = 4;

/// English words (and the near-international business words) that a source in another
/// language may share with an English statement: a statement that uses one of them is not
/// untranslated. A word missing here only costs one more rewording request, never a
/// wrong claim.
const ENGLISH: &[&str] = &[
    "about",
    "above",
    "account",
    "according",
    "after",
    "again",
    "against",
    "agreement",
    "also",
    "always",
    "amount",
    "annual",
    "another",
    "approved",
    "area",
    "asked",
    "based",
    "because",
    "been",
    "before",
    "being",
    "below",
    "between",
    "both",
    "branch",
    "buys",
    "called",
    "centre",
    "center",
    "chilled",
    "city",
    "client",
    "company",
    "contact",
    "contract",
    "correction",
    "country",
    "credit",
    "currency",
    "customer",
    "date",
    "days",
    "deal",
    "delivery",
    "depot",
    "discount",
    "does",
    "done",
    "each",
    "email",
    "euro",
    "euros",
    "every",
    "except",
    "fact",
    "fee",
    "from",
    "gets",
    "give",
    "given",
    "group",
    "handles",
    "has",
    "have",
    "here",
    "hotel",
    "hours",
    "inside",
    "into",
    "invoice",
    "invoices",
    "just",
    "least",
    "less",
    "like",
    "limit",
    "list",
    "local",
    "main",
    "manager",
    "many",
    "market",
    "member",
    "month",
    "monthly",
    "more",
    "most",
    "must",
    "name",
    "named",
    "need",
    "needs",
    "net",
    "never",
    "next",
    "none",
    "normal",
    "notes",
    "number",
    "office",
    "once",
    "only",
    "open",
    "order",
    "orders",
    "other",
    "over",
    "owner",
    "pallet",
    "pallets",
    "partner",
    "pays",
    "payment",
    "payments",
    "percent",
    "person",
    "plan",
    "plant",
    "price",
    "product",
    "products",
    "quarter",
    "quarterly",
    "rate",
    "rebate",
    "region",
    "renew",
    "renewal",
    "renews",
    "report",
    "role",
    "same",
    "service",
    "services",
    "should",
    "since",
    "site",
    "some",
    "source",
    "spend",
    "standard",
    "start",
    "status",
    "such",
    "supplier",
    "team",
    "term",
    "terms",
    "than",
    "that",
    "their",
    "them",
    "then",
    "there",
    "these",
    "they",
    "this",
    "those",
    "through",
    "time",
    "total",
    "under",
    "until",
    "used",
    "uses",
    "value",
    "was",
    "week",
    "weekly",
    "were",
    "what",
    "when",
    "where",
    "which",
    "while",
    "will",
    "with",
    "within",
    "without",
    "year",
    "yearly",
    "your",
];

/// `language` is a BCP 47 tag; empty or unknown counts as English (nothing to guard).
pub(crate) fn is_english(language: &str) -> bool {
    let primary = language
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase();
    primary.is_empty() || primary == "en" || primary == "und"
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '\u{2019}')
        .map(|w| w.trim_matches(|c: char| c == '\'' || c == '\u{2019}'))
        .filter(|w| !w.is_empty())
}

fn plain_word(w: &str) -> bool {
    w.chars().all(char::is_alphabetic)
}

/// The lowercase words of `statement` that are words of `source` and not English: nothing
/// that is a name (a word of `names`, normalised lowercase, or capitalised inside the
/// statement unless `language` capitalises its nouns), a number, a short word or a word
/// of the English list.
pub(crate) fn untranslated_words(
    statement: &str,
    source: &str,
    language: &str,
    names: &BTreeSet<String>,
) -> Vec<String> {
    if is_english(language) {
        return Vec::new();
    }
    let primary = language.split(['-', '_']).next().unwrap_or_default();
    let nouns_capitalised =
        primary.eq_ignore_ascii_case("de") || primary.eq_ignore_ascii_case("lb");
    let own: BTreeSet<String> = words(source)
        .filter(|w| plain_word(w))
        .map(str::to_lowercase)
        .collect();
    let mut found = Vec::new();
    for (i, w) in words(statement).enumerate() {
        let lower = w.to_lowercase();
        let lower = lower
            .strip_suffix("'s")
            .or_else(|| lower.strip_suffix("\u{2019}s"))
            .unwrap_or(&lower)
            .to_owned();
        if lower.chars().count() < MIN_WORD_CHARS
            || !plain_word(&lower)
            || names.contains(&lower)
            || ENGLISH.contains(&lower.as_str())
            || !own.contains(&lower)
        {
            continue;
        }
        let capitalised = w.chars().next().is_some_and(char::is_uppercase);
        if capitalised && i > 0 && !nouns_capitalised {
            continue;
        }
        if !found.contains(&lower) {
            found.push(lower);
        }
    }
    found
}

/// The lowercase words of entity and author names: never counted as untranslated.
pub(crate) fn name_words<'a>(names: impl IntoIterator<Item = &'a str>) -> BTreeSet<String> {
    names
        .into_iter()
        .flat_map(words)
        .map(str::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: &[&str]) -> BTreeSet<String> {
        name_words(n.iter().copied())
    }

    #[test]
    fn a_word_of_the_spanish_source_is_found() {
        let src = "El plazo de pago de Tailspin Toys es de 60 días.";
        let got = untranslated_words(
            "Tailspin Toys' payment terms are 60 días.",
            src,
            "es",
            &names(&["Tailspin Toys"]),
        );
        assert_eq!(got, ["días"]);
    }

    #[test]
    fn a_translated_statement_names_numbers_and_english_words_are_not() {
        let src = "El plazo de pago de Tailspin Toys es de 60 días. Contrato net 60.";
        for s in [
            "Tailspin Toys' payment terms are 60 days.",
            "Tailspin Toys has payment terms of net 60.",
            "Tailspin Toys has a contract.",
        ] {
            assert!(
                untranslated_words(s, src, "es", &names(&["Tailspin Toys"])).is_empty(),
                "{s}"
            );
        }
    }

    #[test]
    fn nothing_is_checked_for_english_or_unknown_language() {
        for l in ["en", "en-GB", "", "und"] {
            assert!(
                untranslated_words("Pago is 60 días.", "El pago es de 60 días.", l, &names(&[]))
                    .is_empty()
            );
        }
    }

    #[test]
    fn a_capitalised_word_inside_the_statement_is_a_name_except_in_german() {
        let src = "Pedro Alvarez dice que el Rebate es dos por ciento.";
        assert!(
            untranslated_words("The account manager is Alvarez.", src, "es", &names(&[]))
                .is_empty()
        );
        let de = "Das Zahlungsziel beträgt 30 Tage.";
        assert_eq!(
            untranslated_words("The Zahlungsziel is 30 Tage.", de, "de", &names(&[])),
            ["zahlungsziel", "tage"]
        );
    }
}
