//! The party this device is in, as its events leave it.

use super::stream::Event;
use super::{Anchor, Item, Member, Message, Party, State};

/// Messages kept.
const KEPT: usize = 200;

/// What the players are on. Absent in the lobby.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Live {
    pub state: State,
    pub anchor: Anchor,
    /// When to start, as the server's time.
    pub when_ms: Option<f64>,
    /// Another one for each state to apply.
    pub serial: u64,
}

#[derive(Debug, Default)]
pub struct Room {
    /// Without its `live` part, which is spread below.
    pub party: Party,
    pub members: Vec<Member>,
    pub messages: Vec<Message>,
    pub live: Option<Live>,
    /// The programme from the playing item on.
    pub queue: Vec<Item>,
    rev: u64,
}

/// What an event asks beyond the room itself.
#[derive(Debug, PartialEq)]
pub enum Effect {
    /// Something was missed, or the room cannot say it alone.
    Refetch,
    LoadQueue,
    Closed {
        reason: String,
        by: Option<String>,
    },
    Message(Message),
    Reaction {
        username: String,
        emoji: String,
    },
}

impl Room {
    pub fn new(party: Party) -> Self {
        let mut room = Self::default();
        room.snapshot(party);
        room
    }

    fn set_live(&mut self, state: State, anchor: Anchor, when_ms: Option<f64>) {
        let last = self.live.unwrap_or_default();
        if self.live.is_some() && (last.state, last.anchor) == (state, anchor) {
            return;
        }
        self.live = Some(Live { state, anchor, when_ms, serial: last.serial + 1 });
    }

    /// Sent with an intent, which the server refuses when behind.
    pub fn rev(&self) -> u64 {
        self.rev
    }

    /// An answer of the server; `false` when an event already applied is newer, and it was dropped.
    pub fn snapshot(&mut self, mut party: Party) -> bool {
        let live = party.live.take();
        if let Some(live) = live {
            for message in live.messages {
                self.said(message);
            }
            if live.rev < self.rev {
                return false;
            }
            (self.rev, self.members) = (live.rev, live.members);
            if let Some(playback) = live.playback {
                self.set_live(playback.state, playback.anchor, None);
            }
        }
        if !party.live() {
            self.live = None;
        }
        self.party = party;
        true
    }

    fn said(&mut self, message: Message) -> bool {
        let at = self.messages.partition_point(|m| m.id < message.id);
        if self.messages.get(at).is_some_and(|m| m.id == message.id) {
            return false;
        }
        self.messages.insert(at, message);
        if self.messages.len() > KEPT {
            self.messages.remove(0);
        }
        true
    }

    /// `false` for a change already seen; `Refetch` joins `effects` when some were not.
    fn newer(&mut self, rev: u64, effects: &mut Vec<Effect>) -> bool {
        if rev <= self.rev {
            return false;
        }
        if self.rev != 0 && rev > self.rev + 1 {
            effects.push(Effect::Refetch);
        }
        self.rev = rev;
        true
    }

    pub fn apply(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = Vec::new();
        let (Event::State { party_id, .. }
        | Event::Programme { party_id, .. }
        | Event::Members { party_id, .. }
        | Event::Proposals { party_id, .. }
        | Event::Settings { party_id, .. }
        | Event::Message { party_id, .. }
        | Event::Reaction { party_id, .. }
        | Event::Closed { party_id, .. }
        | Event::Starting { party_id }
        | Event::Updated { party_id }) = event
        else {
            return effects;
        };
        if party_id != self.party.id {
            return effects;
        }
        match event {
            Event::State { rev, state, item, anchor, when_ms, .. } => {
                if !self.newer(rev, &mut effects) {
                    return effects;
                }
                if let Some(item) = item {
                    if !self.party.item.as_ref().is_some_and(|old| old.same(&item)) {
                        effects.push(Effect::LoadQueue);
                    }
                    self.party.item = Some(item);
                }
                // The start: the lobby is over.
                if self.live.is_none() {
                    self.party.status = "live".into();
                    self.party.proposals.clear();
                }
                self.set_live(state, anchor, when_ms);
            }
            Event::Programme { rev, item, .. } => {
                if self.newer(rev, &mut effects) {
                    if self.live.is_none() {
                        self.party.item = item;
                    }
                    effects.push(Effect::LoadQueue);
                }
            }
            Event::Members { rev, members, .. } => {
                if self.newer(rev, &mut effects) {
                    self.members = members;
                }
            }
            Event::Proposals { proposals, .. } => self.party.proposals = proposals,
            Event::Settings { rev, name, policy, reactions_enabled, chat_enabled, rotation, public, .. } => {
                if self.newer(rev, &mut effects) {
                    let party = &mut self.party;
                    (party.name, party.policy, party.public) = (name, policy, public);
                    (party.reactions_enabled, party.chat_enabled, party.rotation) = (reactions_enabled, chat_enabled, rotation);
                }
            }
            Event::Message { message, .. } => {
                if self.said(message.clone()) {
                    effects.push(Effect::Message(message));
                }
            }
            Event::Reaction { username, emoji, .. } => effects.push(Effect::Reaction { username, emoji }),
            Event::Closed { reason, by, .. } => effects.push(Effect::Closed { reason, by }),
            // A schedule or a guest changed, which only the party itself says.
            Event::Starting { .. } | Event::Updated { .. } => {
                if self.live.is_none() {
                    effects.push(Effect::Refetch);
                }
            }
            Event::Connected {} => {}
        }
        effects
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn party(rev: u64, state: &str, position: f64) -> Party {
        serde_json::from_value(json!({
            "id": 3, "status": "live", "item": {"mediaId": 9},
            "live": {"rev": rev, "playback": {"state": state, "anchor": {"position": position, "serverTimeMs": 1}},
                     "messages": [{"id": 5, "text": "hi"}]}
        }))
        .unwrap()
    }

    fn event(value: serde_json::Value) -> Event {
        serde_json::from_value(value).unwrap()
    }

    fn state(rev: u64, state: &str, media: i64) -> Event {
        event(json!({"type": "party.state", "partyId": 3, "rev": rev, "state": state, "item": {"mediaId": media},
                     "anchor": {"position": 1, "serverTimeMs": 2}, "whenMs": 2}))
    }

    #[test]
    fn old_changes_are_dropped_and_a_gap_asks_again() {
        let mut room = Room::new(party(10, "paused", 0.0));
        assert!(room.apply(state(10, "playing", 9)).is_empty());
        assert_eq!(room.live.unwrap().state, State::Paused);
        assert!(room.apply(state(11, "playing", 9)).is_empty());
        assert_eq!((room.live.unwrap().state, room.live.unwrap().serial), (State::Playing, 2));
        assert_eq!(room.apply(state(14, "waiting", 10)), [Effect::Refetch, Effect::LoadQueue]);
        assert!(
            room.apply(event(json!({"type": "party.state", "partyId": 4, "rev": 99, "state": "idle",
                                          "anchor": {}, "item": null, "whenMs": null})))
                .is_empty()
        );
        // A stale answer changes nothing.
        room.snapshot(party(12, "paused", 5.0));
        assert_eq!((room.live.unwrap().state, room.party.item.as_ref().unwrap().media_id), (State::Waiting, 10));
    }

    #[test]
    fn an_answer_overtaken_by_an_event_asks_to_be_read_again() {
        let mut room = Room::new(Party { id: 3, ..Party::default() });
        room.apply(state(11, "playing", 9));
        assert!(!room.snapshot(party(10, "paused", 0.0)));
        assert!(room.party.status == "live" && room.party.host.username.is_empty());
        assert!(room.snapshot(party(11, "playing", 0.0)));
    }

    #[test]
    fn the_same_state_again_is_not_applied_again() {
        let mut room = Room::new(party(1, "playing", 4.0));
        room.snapshot(party(1, "playing", 4.0));
        assert_eq!((room.live.unwrap().serial, room.messages.len()), (1, 1));
        let said = event(json!({"type": "party.message", "partyId": 3, "message": {"id": 6, "text": "yo"}}));
        assert_eq!(room.apply(said.clone()).len(), 1);
        assert!(room.apply(said).is_empty());
    }
}
