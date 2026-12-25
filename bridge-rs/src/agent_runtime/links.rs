//! A web link in an answer was read in this conversation, or it goes and its words stay (Alex 25/12). Checked while the
//! answer is written: the apps keep the words they were given, nothing can be taken back.
use std::sync::LazyLock;

use regex::{Captures, Regex};
use serde_json::Value;

#[derive(Default)]
pub(super) struct Links {
    /// The person sent a picture: the address may have been read in it, nothing is checked.
    pub pictured: bool,
    pub said: String,
    pub shown: usize,
    pub read: Option<String>,
}

impl Links {
    /// More of the answer: the words to show now. An end that may still become a link waits, until the answer is `over`.
    pub fn check(&mut self, words: &str, over: bool, messages: &[Value]) -> String {
        static OPEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:\[[^\[\]\n]*(?:\](?:\([^)\n]*)?)?|h(?:t(?:t(?:p[^\s)\]]*)?)?)?)$").expect("regex"));
        static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\[([^\[\]\n]*)\]\((https?://[^\s)]+)\)|https?://[^\s<>"()\[\]`*|]+"#).expect("regex"));
        static SEARCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/(?:search|recherche|results|maps|s(?:/|$))").expect("regex"));
        let plain = |text: &str| percent_encoding::percent_decode_str(text).decode_utf8_lossy().to_lowercase();
        self.said.push_str(words);
        let (from, rest) = (self.shown, &self.said[self.shown..]);
        let ready = &rest[..OPEN.find(rest).filter(|_| !over).map_or(rest.len(), |open| open.start())];
        self.shown += ready.len();
        LINK.replace_all(ready, |c: &Captures| {
            let code = self.said[..from + c.get(0).map_or(0, |m| m.start())].matches('`').count() % 2 == 1;
            let url = plain(c.get(2).map_or(&c[0], |url| url.as_str()));
            let page = url.split(['?', '#']).next().unwrap_or_default().split_once("://").map_or("", |(_, page)| page);
            let page = page.trim_start_matches("www.").trim_end_matches(|c: char| !c.is_alphanumeric());
            let read = self.read.get_or_insert_with(|| messages.iter().map(|m| plain(&m["content"].to_string())).collect());
            // (`amazon.fr/dp/2226257012`, shorter than the address read: its identifier was)
            let id = page.rsplit('/').next().filter(|id| id.len() >= 8 && id.contains(|c: char| c.is_ascii_digit())).unwrap_or(page);
            match page.split_once('/') {
                Some((site, _)) if !code && !self.pictured && !SEARCH.is_match(page) && !read.contains(page) && !read.contains(id) => c.get(1).map(|w| w.as_str()).filter(|w| !w.contains("://")).unwrap_or(site).to_owned(),
                _ => c[0].to_owned(),
            }
        }).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read() -> Vec<Value> {
        vec![
            json!({"role": "user", "content": [{"type": "text", "text": "Et https://www.leboncoin.fr/ad/velos/2891 ?"}]}),
            json!({"role": "assistant", "content": null, "tool_calls": [{"function": {"arguments": "{\"url\":\"https://www.booking.com/hotel/fr/le-moulin.fr.html\"}"}}]}),
            json!({"role": "tool", "content": "https://www.amazon.fr/Sapiens-Une-breve-histoire/dp/2226257012 https://www.youtube.com/watch?v=dQw4w9WgXcQ Le Moulin Vert -> https://www.booking.com/hotel/fr/le-moulin-vert-la-fleche.fr.html?aid=304142 | https://fr.wikipedia.org/wiki/Ch%C3%A2teau_d%27Angers | https://fr.wikipedia.org/wiki/Mercure_(plan%C3%A8te)"}),
        ]
    }

    #[test]
    fn a_read_link_a_front_page_and_code_stay_a_guessed_link_leaves_its_words() {
        for (answer, given) in [
            ("[Le Moulin Vert](https://www.booking.com/hotel/fr/le-moulin-vert-la-fleche.fr.html?checkin=2027-01-16), 86 €", None),
            ("https://leboncoin.fr/ad/velos/2891/. [Mercure](https://fr.wikipedia.org/wiki/Mercure_(planète)), https://fr.wikipedia.org/wiki/Château_d'Angers", None),
            ("Son site : https://www.vinted.fr/ ! [ ] à faire [1] h", None),
            ("```\ncurl https://api.example.com/v1/items\n``` puis `git clone https://github.com/a/b.git`", None),
            ("https://www.amazon.fr/dp/2226257012 https://youtu.be/dQw4w9WgXcQ", None),
            ("https://www.google.com/maps/search/pain+Angers https://www.leboncoin.fr/recherche?text=velo https://www.amazon.fr/s?k=the", None),
            ("https://www.airbnb.fr/s/Angers/homes https://www.youtube.com/results?search_query=a https://www.booking.com/searchresults.html?ss=Angers", None),
            ("https://www.amazon.fr/dp/2226257099 https://www.fnac.com/secrets/a1", Some("amazon.fr fnac.com")),
            // Alex 25/12: an address made from the hotel's name, that the agent only tried itself
            ("**[Le Moulin](https://www.booking.com/hotel/fr/le-moulin.fr.html)**, 86 €", Some("**Le Moulin**, 86 €")),
            ("```\nx\n```\nLe lien : https://www.booking.com/hotel/fr/le-moulin.fr.html.", Some("```\nx\n```\nLe lien : booking.com")),
            ("[https://www.fnac.com/a1](https://www.fnac.com/a1) | https://www.fnac.com/a1 |", Some("fnac.com | fnac.com |")),
        ] {
            let given = given.unwrap_or(answer);
            assert_eq!(Links::default().check(answer, true, &read()), given);
            // the same however it is cut, and never a link before it is checked
            let (mut links, mut shown) = (Links::default(), String::new());
            for c in answer.chars() {
                shown += &links.check(&c.to_string(), false, &read());
                assert!(given.starts_with(&shown), "{shown}");
            }
            assert_eq!(shown + &links.check("", true, &read()), given);
        }
        let guess = "https://www.fnac.com/a1";
        assert_eq!(Links { pictured: true, ..Default::default() }.check(guess, true, &read()), guess, "maybe read in the picture");
        assert_eq!(Links::default().check("Bonjour Léa, il est", false, &[]), "Bonjour Léa, il est", "words don't wait");
    }
}
