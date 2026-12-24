//! Who plays in a title and who directed it, listed by a button of its page.

use fliks_core::api::{Client, Result};
use fliks_core::models::{Credit, List};

use super::grid::{GridPage, Set};
use super::{ChoicePage, Cmd, Cx};
use crate::sheet::row;
use crate::{Row, Title};

#[derive(Default)]
pub struct Cast {
    pub cast: Vec<Credit>,
    pub directors: Vec<Credit>,
}

impl Cast {
    pub fn read(c: &Client, id: i64) -> Result<Self> {
        let cast = c.get::<List<Credit>>(&format!("/api/media/{id}/cast"))?.0;
        let mut directors = c.get::<List<Credit>>(&format!("/api/media/{id}/crew"))?.0;
        directors.retain(|p| p.job.as_deref().is_some_and(|j| j.eq_ignore_ascii_case("director")));
        Ok(Self { cast, directors })
    }

    /// The directors first, each person once.
    fn people(&self) -> Vec<(i64, &str)> {
        let mut people: Vec<(i64, &str)> = Vec::new();
        for credit in self.directors.iter().chain(&self.cast) {
            if !people.iter().any(|p| p.0 == credit.person.id) {
                people.push((credit.person.id, &credit.person.name));
            }
        }
        people
    }

    pub fn is_empty(&self) -> bool {
        self.cast.is_empty() && self.directors.is_empty()
    }

    pub fn open(&self, cx: &mut Cx) {
        let people: Vec<Row> = self.people().iter().map(|&(_, name)| Row { text: name.into(), ..row() }).collect();
        if !people.is_empty() {
            cx.cmds.push(Cmd::Open(Box::new(ChoicePage::new(Title::Cast, people))));
        }
    }

    pub fn chosen(&self, index: usize, cx: &mut Cx) {
        if let Some(&(id, name)) = self.people().get(index) {
            cx.cmds.push(Cmd::Open(Box::new(GridPage::set(Set::Person(id), name.into()))));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_director_who_plays_is_listed_once_and_first() {
        let credit = |id| serde_json::from_value::<Credit>(serde_json::json!({"person": {"id": id, "name": "n"}})).unwrap();
        let cast = Cast { cast: vec![credit(1), credit(2)], directors: vec![credit(2)] };
        assert_eq!(cast.people().iter().map(|p| p.0).collect::<Vec<_>>(), [2, 1]);
    }
}
