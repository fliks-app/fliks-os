//! What an episode not seen yet must not show, as the account asks. The web's `SpoilerService` rules.

use crate::api::User;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Hidden {
    pub still: bool,
    pub overview: bool,
    pub title: bool,
}

/// `seen` is false while not known: a spoiler must not flash.
pub fn hidden(user: Option<&User>, seen: bool) -> Hidden {
    let Some(u) = user.filter(|u| u.hide_spoilers && !seen) else { return Hidden::default() };
    Hidden { still: u.spoiler_hide_stills, overview: u.spoiler_hide_overviews, title: u.spoiler_hide_titles }
}

/// The server's "S01E04 - Title", cut before the title.
pub fn number_only(label: &str) -> &str {
    label.split_once(" - ").map_or(label, |(number, _)| number)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(json: &str) -> User {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn only_an_unseen_episode_of_an_account_that_asks_is_hidden() {
        let asks = user(r#"{"id":1,"username":"a","avatar":null,"hideSpoilers":true,"spoilerHideOverviews":false}"#);
        assert_eq!(hidden(Some(&asks), false), Hidden { still: true, overview: false, title: true });
        assert_eq!(hidden(Some(&asks), true), Hidden::default());
        assert_eq!(hidden(None, false), Hidden::default());
    }

    #[test]
    fn an_account_saved_before_the_choice_hides_nothing() {
        let old = user(r#"{"id":1,"username":"a","avatar":null}"#);
        assert_eq!(hidden(Some(&old), false), Hidden::default());
    }

    #[test]
    fn a_label_keeps_its_number() {
        assert_eq!(number_only("S01E04 - The end - part 2"), "S01E04");
        assert_eq!(number_only("S01E04"), "S01E04");
    }
}
