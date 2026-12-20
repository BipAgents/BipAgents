//! Compare what was delivered, across agents and tools. Store only keyed
//! fingerprints alongside the existing 14-day receipts on this person's place.
use super::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Subject {
    exact: String,
    words: Vec<String>,
    #[serde(default)]
    venues: Vec<String>,
    #[serde(default)]
    title: Option<String>,
}

impl Subject {
    pub(crate) fn card(key: &WordKey, offer: &Offer) -> Self {
        // Source IDs are opaque. Two unrelated appointments can share the
        // same calendar prefix, and a renamed event can keep its ID.
        let mut subject = Self::new(key, &offer.about);
        if !offer.about.is_empty() {
            subject.title = Some(subject.exact.clone());
        }
        if !offer.subject.is_empty() {
            subject.exact = print(key, &["daily-id", &offer.subject]);
        }
        subject
    }

    pub(crate) fn new(key: &WordKey, topic: &str) -> Self {
        let mut words = Vec::new();
        let mut venues = Vec::new();
        let mut after_venue = false;
        for token in topic.split(|c: char| !c.is_alphanumeric()) {
            if token.is_empty() {
                continue;
            }
            let plain = folded(token);
            // A capital at the start of a title, a city in a query or a
            // holiday name is not evidence that two ideas share a venue.
            let venue = after_venue && token.starts_with(char::is_uppercase);
            after_venue = matches!(
                plain.as_str(),
                "place" | "stade" | "fondation" | "musee" | "parc" | "salle" | "theatre" | "cinema"
            );
            let word = stem(&plain);
            if word.chars().count() < 3
                || !word.chars().all(char::is_alphabetic)
                || NOT_ABOUT.contains(&plain.as_str())
                || matches!(word,
                    "janvier" | "fevrier" | "mars" | "avril" | "mai" | "juin" | "juillet" | "aout"
                    | "septembre" | "octobre" | "novembre" | "decembre" | "ouvert" | "ferme" | "gratuit"
                    | "place" | "rue" | "avenue" | "stade" | "fondation" | "musee" | "parc" | "salle"
                    | "visite" | "visitez" | "decouvre" | "decouvrez" | "profite" | "voir" | "faites"
                    | "recette" | "exposition" | "expo" | "sortie" | "atelier" | "evenement" | "guidee")
            {
                continue;
            }
            let digest = print(key, &["daily-word", word]);
            if venue && !venues.contains(&digest) {
                venues.push(digest.clone());
            }
            if !words.contains(&digest) {
                words.push(digest);
            }
        }
        Self { exact: print(key, &["daily-topic", &folded(topic)]), words, venues, title: None }
    }

    fn matches(&self, other: &Self) -> bool {
        if self.exact == other.exact
            || self.venues.iter().any(|name| other.words.contains(name))
            || other.venues.iter().any(|name| self.words.contains(name))
        {
            return true;
        }
        // Cards have a complete title. In particular two appointments can
        // share even several words without being the same appointment.
        if self.title.is_some() || other.title.is_some() {
            return self.title.as_ref().unwrap_or(&self.exact) == other.title.as_ref().unwrap_or(&other.exact);
        }
        same_words(&self.words, &[], &other.words, &[])
    }

    pub(super) fn recent(&self, s: &Store, now: f64) -> bool {
        s.same.iter().any(|p| {
            now - p.at < SAME_DAYS * DAY && p.daily_subject.as_ref().is_some_and(|old| self.matches(old))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_opening_word_holiday_or_city_is_not_a_subject() {
        let key = WordKey::default();
        for (one, two) in [
            ("Réunion parents d’élèves", "Réunion syndic"),
            ("Rendez-vous dentiste", "Rendez-vous banque"),
            ("Dîner chez Paul", "Dîner d’équipe"),
            ("Cours de yoga", "Cours de piano"),
            ("Déjeuner client", "Déjeuner chez mamie"),
            ("Filez au marché de Noël place Carnot", "Filez voir les illuminations au parc de la Tête d’Or"),
            ("Marché de Noël", "Concert de Noël"),
            ("Marché de Noël place Carnot", "Concert de Noël à l’Auditorium"),
            ("concert jazz Lyon décembre 2026 Périscope", "impression publique bibliothèque tarif page A4 Lyon"),
        ] {
            assert!(!Subject::new(&key, one).matches(&Subject::new(&key, two)), "{one} / {two}");
        }
    }

    #[test]
    fn same_event_place_or_topic_even_with_different_wording() {
        let key = WordKey::default();
        let subject = |s| Subject::new(&key, s);
        for (one, two) in [
            ("Dimanche, visite l’exposition à la Fondation Bullukian", "Visite guidée chez Bullukian"),
            ("Samedi, le LOU reçoit Toulon à Gerland", "Dimanche, Toulon affronte le LOU"),
            ("marché de noël", "un autre marché de Noël"),
            ("Recette de pâtes", "Pates pour quatre"),
        ] {
            assert!(subject(one).matches(&subject(two)), "{one} / {two}");
        }
        assert!(!subject("Concert à Gerland le 19 décembre").matches(&subject("Concert au Transbordeur le 19 décembre")));
    }
}
