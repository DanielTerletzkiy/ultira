//! Fuzzy matching for the search boxes. A half-remembered title is found whatever the word
//! order, with plurals and verb forms folded and one typo forgiven in longer words, so
//! "webhooks retrying" finds "Retry failed webhook deliveries".

/// How well a query fits, lower is better: a tier (see [`score`]), then how much of the field
/// is left over, so a short name beats a long title that merely starts the same way. Within
/// tier 4, words written as typed beat words that only share a stem (see [`STEMMED`]).
pub(crate) type Score = (u8, usize);

/// Added to a score's leftover per query word that matched only by its stem.
const STEMMED: usize = 1 << 16;

/// Tier of a ticket that matched only in its description: after every title match.
pub(crate) const IN_DESCRIPTION: u8 = 7;
/// Tier of a ticket that Jira's text search found elsewhere (its comments).
pub(crate) const IN_COMMENTS: u8 = 8;

/// Best [`Score`] of `query` over `fields`; `None` when nothing matches. Tiers: 0 a field is
/// the query, 1 starts with it, 2 has it at a word's start, 3 anywhere; 4 every word of the
/// query is in one field, in any order, 5 they are spread over the fields, 6 some only with a
/// typo. An empty query matches everything equally.
pub(crate) fn score(query: &str, fields: &[&str]) -> Option<Score> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some((0, 0));
    }
    let lowered: Vec<String> = fields.iter().map(|f| f.to_lowercase()).collect();
    let whole = lowered
        .iter()
        .filter_map(|field| {
            let rank = if *field == query {
                0
            } else if field.starts_with(&query) {
                1
            } else if field.match_indices(&query).any(|(i, _)| !field[..i].chars().next_back().is_some_and(char::is_alphanumeric)) {
                2
            } else if field.contains(&query) {
                3
            } else {
                return None;
            };
            Some((rank, field.len() - query.len()))
        })
        .min();
    whole.or_else(|| by_words(&query, &lowered))
}

/// Whether every word of `query` is somewhere in `text` (a description), in any order; no typos,
/// since long text has room for accidental near-misses.
pub(crate) fn text_has(query: &str, text: &str) -> bool {
    let (query, text) = (query.to_lowercase(), text.to_lowercase());
    let wanted: Vec<Word> = words(&query).into_iter().map(Word::new).collect();
    let have: Vec<Word> = words(&text).into_iter().map(Word::new).collect();
    !wanted.is_empty() && wanted.iter().all(|w| have.iter().any(|h| fit(w, h).is_some_and(|f| f < Fit::Typo)))
}

/// Tiers 4 to 6: the query's words, each matched by some word of a field.
fn by_words(query: &str, fields: &[String]) -> Option<Score> {
    let wanted: Vec<Word> = words(query).into_iter().map(Word::new).collect();
    if wanted.is_empty() {
        return None;
    }
    let fields: Vec<(usize, Vec<Word>)> = fields.iter().map(|f| (f.len(), words(f).into_iter().map(Word::new).collect())).collect();
    let best = |want: &Word, field: &[Word]| field.iter().filter_map(|have| fit(want, have)).min();
    // One field with every word, without typos: the one with the fewest words matched only by
    // stem, then the shortest.
    let together = fields
        .iter()
        .filter_map(|(len, f)| {
            let fits: Vec<Fit> = wanted.iter().map(|w| best(w, f)).collect::<Option<_>>()?;
            (!fits.contains(&Fit::Typo)).then(|| fits.iter().filter(|f| **f == Fit::Stem).count() * STEMMED + len)
        })
        .min();
    if let Some(rest) = together {
        return Some((4, rest));
    }
    let mut typo = false;
    for want in &wanted {
        typo |= fields.iter().filter_map(|(_, f)| best(want, f)).min()? == Fit::Typo;
    }
    let len = fields.iter().map(|(len, _)| *len).min().unwrap_or(0);
    Some((if typo { 6 } else { 5 }, len))
}

/// How a query word fits a field's word, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    Typed,
    Stem,
    Typo,
}

/// A word as typed and its stem.
struct Word<'a> {
    text: &'a str,
    stem: String,
}

impl<'a> Word<'a> {
    fn new(text: &'a str) -> Self {
        Word { text, stem: stem(text) }
    }
}

/// How `want` (from the query) fits `have` (from a field): the start of it as typed so far, the
/// same stem, or (words of 5 letters or more) one letter off.
fn fit(want: &Word, have: &Word) -> Option<Fit> {
    if have.text.starts_with(want.text) {
        return Some(Fit::Typed);
    }
    if have.stem == want.stem || (want.stem.len() >= 3 && have.text.starts_with(&want.stem)) {
        return Some(Fit::Stem);
    }
    let long = want.text.chars().count() >= 5;
    let prefix: String = have.text.chars().take(want.text.chars().count()).collect();
    (long && (within_one(&want.stem, &have.stem) || within_one(want.text, &prefix))).then_some(Fit::Typo)
}

/// Lowercase words of `text`: runs of letters and digits.
fn words(text: &str) -> Vec<&str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect()
}

/// English endings folded away, so "retrying", "retries" and "retry", or "webhooks" and
/// "webhook", compare equal. Light on purpose: a wrong fold only adds a match.
fn stem(word: &str) -> String {
    let mut w = word.to_string();
    if w.chars().count() <= 3 {
        return w;
    }
    if !(cut(&mut w, "ies", "y") || cut(&mut w, "ied", "y") || cut(&mut w, "sses", "ss")) {
        if ["ses", "xes", "zes", "ches", "shes"].iter().any(|s| w.ends_with(s)) {
            cut(&mut w, "es", "");
        } else if w.ends_with('s') && !["ss", "us", "is"].iter().any(|s| w.ends_with(s)) {
            cut(&mut w, "s", "");
        } else if cut(&mut w, "ing", "") || cut(&mut w, "ed", "") {
            // stopped → stop, running → run
            let b = w.as_bytes();
            let last = b[b.len() - 1];
            if b.len() >= 4 && last == b[b.len() - 2] && last.is_ascii_alphabetic() && !b"aeioulsz".contains(&last) {
                w.pop();
            }
        }
    }
    if w.ends_with('e') && w.len() > 3 {
        w.pop();
    }
    w
}

/// Replaces `suffix` with `with` when at least three letters stay before it.
fn cut(w: &mut String, suffix: &str, with: &str) -> bool {
    if !w.ends_with(suffix) || w.len() - suffix.len() < 3 {
        return false;
    }
    w.truncate(w.len() - suffix.len());
    w.push_str(with);
    true
}

/// Edit distance of at most one (a letter added, dropped, changed, or two swapped).
fn within_one(a: &str, b: &str) -> bool {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let (ra, rb) = (&a[head..], &b[head..]);
    match (ra.len(), rb.len()) {
        (0, 0) => true,
        _ if ra.len() == rb.len() => ra[1..] == rb[1..] || (ra.len() >= 2 && ra[0] == rb[1] && ra[1] == rb[0] && ra[2..] == rb[2..]),
        _ if ra.len() > rb.len() => ra[1..] == *rb,
        _ => *ra == rb[1..],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_beats_prefix_beats_word_beats_anywhere() {
        assert_eq!(score("shop-155", &["SHOP-155", "Safari iframe bug"]), Some((0, 0)));
        assert_eq!(score("mobile", &["mobile-app"]), Some((1, 4)));
        assert_eq!(score("retry", &["PAY-311 Webhook retry"]).map(|s| s.0), Some(2));
        assert_eq!(score("etry", &["Webhook retry"]).map(|s| s.0), Some(3));
        assert_eq!(score("webhook jitter", &["Webhook retries with jitter"]).map(|s| s.0), Some(4));
        assert_eq!(score("design", &["web-shop"]), None);
    }

    #[test]
    fn words_match_in_any_order_and_any_form() {
        let title = "Retry failed webhooks with exponential backoff";
        assert_eq!(score("webhooks retrying", &["PAY-311", title]).map(|s| s.0), Some(4));
        assert_eq!(score("webhook retries", &[title]).map(|s| s.0), Some(4));
        assert_eq!(score("Retry failed webhook deliveries", &["Retrying a failed webhook delivery"]).map(|s| s.0), Some(4));
        assert_eq!(score("backoff exp", &[title]).map(|s| s.0), Some(4), "the last word may be half typed");
        assert_eq!(score("pay webhooks", &["PAY-311", title]).map(|s| s.0), Some(5), "spread over key and title");
        assert_eq!(score("webhooks payouts", &[title]), None);
    }

    #[test]
    fn words_as_typed_beat_shared_stems() {
        let exact = score("webhooks retrying", &["Retry failed webhooks with exponential backoff"]).unwrap();
        let stems = score("webhooks retrying", &["Alert on webhook retry queue depth"]).unwrap();
        assert!(exact < stems, "{exact:?} {stems:?}");
    }

    #[test]
    fn one_typo_is_forgiven_in_longer_words() {
        let title = "Retry failed webhooks with exponential backoff";
        assert_eq!(score("webhoks retry", &[title]).map(|s| s.0), Some(6));
        assert_eq!(score("exponetial", &[title]).map(|s| s.0), Some(6));
        assert_eq!(score("rtry", &[title]), None, "short words must be right");
        assert_eq!(score("wobhaks", &[title]), None, "two letters off is another word");
    }

    #[test]
    fn a_short_name_beats_a_long_title_that_starts_the_same() {
        let project = score("mobile", &["mobile-app"]).unwrap();
        let ticket = score("mobile", &["MOB-198", "Mobile checkout crashes on older Android phones"]).unwrap();
        assert!(project < ticket);
    }

    #[test]
    fn descriptions_need_every_word() {
        let text = "Deliveries that fail are retried with exponential backoff, capped at 24 h.";
        assert!(text_has("retrying deliveries", text));
        assert!(text_has("capped backoff", text));
        assert!(!text_has("capped jitter", text));
        assert!(!text_has("", text));
    }

    #[test]
    fn stems_fold_common_endings() {
        for (a, b) in [("retrying", "retry"), ("retries", "retry"), ("retried", "retry"), ("webhooks", "webhook"), ("crashes", "crash"), ("stopped", "stop"), ("caches", "cache"), ("timezones", "timezone"), ("processing", "processes")] {
            assert_eq!(stem(a), stem(b), "{a} / {b}");
        }
        assert_eq!(stem("status"), "status");
        assert_eq!(stem("analysis"), "analysis");
        assert_ne!(stem("pay"), stem("payout"));
    }

    #[test]
    fn edit_distance_one() {
        assert!(within_one("webhok", "webhook"));
        assert!(within_one("wbehook", "webhook"));
        assert!(within_one("webhoox", "webhook"));
        assert!(!within_one("wobhaks", "webhook"));
        assert!(within_one("same", "same"));
    }
}
