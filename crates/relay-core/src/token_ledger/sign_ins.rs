//! Which account an agent was signed in with, and when: only what was seen.
//!
//! Neither Codex nor Antigravity writes who paid for an answer. Codex writes the account that
//! opened a session, and keeps it when the sign-in changes and the session goes on: a session
//! says who was signed in when it began, not who paid later. Antigravity writes nothing, so
//! Relay looks itself while it runs. An answer belongs to the account signed in when it came.

use serde::{Deserialize, Serialize};

use crate::shared::types::js::ser_num;

/// More changes of account than this are not kept, the oldest first.
const MAX_SPANS: usize = 1_000;
/// An answer that came so soon after the last look is still the same account's; later than that
/// nobody has looked yet.
const LOOK_HOLDS_MS: f64 = 60_000.0;

/// One account, seen signed in at `from` and at `to` with no other one seen in between.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Span {
    account: String,
    #[serde(serialize_with = "ser_num")]
    from: f64,
    #[serde(serialize_with = "ser_num")]
    to: f64,
}

/// The accounts one agent was signed in with, in time order. Times are epoch milliseconds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SignIns(Vec<Span>);

impl SignIns {
    /// `account` was signed in at `time`. Whether that told something new: seeing the same
    /// account again only moves its last sighting on, which is not worth a save.
    pub fn seen(&mut self, account: &str, time: f64) -> bool {
        if account.is_empty() || !time.is_finite() {
            return false;
        }
        let spans = &mut self.0;
        let next = spans.partition_point(|span| span.from <= time);
        let one = |account: &str, from: f64, to: f64| Span {
            account: account.to_owned(),
            from,
            to,
        };
        if let Some(before) = next.checked_sub(1).map(|i| &mut spans[i]) {
            if before.account == account {
                before.to = before.to.max(time);
                return false;
            }
            if time < before.to {
                // Between two sightings of another account, of which only the first and the last
                // are known: when it left and when it was back nobody saw.
                let back = one(&before.account, before.to, before.to);
                before.to = before.from;
                spans.insert(next, one(account, time, time));
                spans.insert(next + 1, back);
                return true;
            }
        }
        match spans.get_mut(next) {
            Some(after) if after.account == account => after.from = time,
            _ => spans.insert(next, one(account, time, time)),
        }
        if spans.len() > MAX_SPANS {
            spans.drain(..spans.len() - MAX_SPANS);
        }
        true
    }

    /// The account signed in at `time`, and whether that is certain: between the last sighting
    /// of one account and the first of the next, nobody saw when it changed, and long after the
    /// last look at all it may have.
    pub fn at(&self, time: f64) -> Option<(&str, bool)> {
        let next = self.0.partition_point(|span| span.from <= time);
        let span = &self.0[next.checked_sub(1)?];
        let looked = next == self.0.len() && time - span.to <= LOOK_HOLDS_MS;
        Some((&span.account, time <= span.to || looked))
    }

    /// The only account ever seen, if there was just one.
    pub fn only(&self) -> Option<&str> {
        let first = &self.0.first()?.account;
        self.0
            .iter()
            .all(|span| span.account == *first)
            .then_some(first)
    }

    /// Forgets accounts last seen before `time`, but never the last one.
    pub fn forget_before(&mut self, time: f64) {
        let keep = self
            .0
            .iter()
            .position(|span| span.to >= time)
            .unwrap_or(self.0.len().saturating_sub(1));
        self.0.drain(..keep);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(sightings: &[(&str, f64)]) -> SignIns {
        let mut sign_ins = SignIns::default();
        for (account, time) in sightings {
            sign_ins.seen(account, *time);
        }
        sign_ins
    }

    #[test]
    fn an_answer_belongs_to_the_account_signed_in_when_it_came() {
        let sign_ins = seen(&[("a", 10.0), ("a", 20.0), ("b", 30.0), ("b", 40.0)]);
        assert_eq!(sign_ins.at(5.0), None);
        assert_eq!(sign_ins.at(10.0), Some(("a", true)));
        assert_eq!(sign_ins.at(15.0), Some(("a", true)));
        // Changed somewhere in between, and nobody saw when.
        assert_eq!(sign_ins.at(25.0), Some(("a", false)));
        assert_eq!(sign_ins.at(30.0), Some(("b", true)));
        // Just after the last look, and long after it: nobody has looked again.
        assert_eq!(sign_ins.at(40.0 + 60_000.0), Some(("b", true)));
        assert_eq!(sign_ins.at(40.0 + 60_001.0), Some(("b", false)));
        assert_eq!(sign_ins.only(), None);
        assert_eq!(seen(&[("a", 1.0), ("a", 9.0)]).only(), Some("a"));
        assert_eq!(SignIns::default().only(), None);
    }

    #[test]
    fn sightings_may_come_in_any_order() {
        let sorted = seen(&[("a", 10.0), ("a", 20.0), ("b", 30.0), ("b", 40.0)]);
        assert_eq!(
            seen(&[("b", 40.0), ("a", 20.0), ("b", 30.0), ("a", 10.0)]),
            sorted
        );
        // One of `b` inside `a`: `a` was back by its next sighting, and until then it is likely `b`.
        let back = seen(&[("a", 10.0), ("a", 30.0), ("b", 20.0)]);
        assert_eq!(back.at(10.0), Some(("a", true)));
        assert_eq!(back.at(15.0), Some(("a", false)));
        assert_eq!(back.at(20.0), Some(("b", true)));
        assert_eq!(back.at(25.0), Some(("b", false)));
        assert_eq!(back.at(30.0), Some(("a", true)));
        assert_eq!(back.only(), None);
        assert_eq!(back, seen(&[("a", 10.0), ("b", 20.0), ("a", 30.0)]));
        // Two at once: the one told last.
        assert_eq!(
            seen(&[("a", 10.0), ("b", 10.0)]).at(10.0),
            Some(("b", true))
        );
        // Nothing is known from no account, or from no time.
        assert!(!SignIns::default().seen("", 1.0));
        assert!(!SignIns::default().seen("a", f64::NAN));
    }

    #[test]
    fn only_a_change_is_worth_a_save_and_old_ones_are_forgotten() {
        let mut sign_ins = SignIns::default();
        assert!(sign_ins.seen("a", 10.0));
        assert!(!sign_ins.seen("a", 20.0));
        assert!(sign_ins.seen("b", 30.0));
        sign_ins.forget_before(25.0);
        assert_eq!(sign_ins.at(15.0), None);
        // Whoever was last is still signed in, however long ago that was seen.
        sign_ins.forget_before(1_000.0);
        assert_eq!(sign_ins.at(2_000.0), Some(("b", true)));
        let saved = serde_json::to_string(&sign_ins).unwrap();
        assert_eq!(saved, r#"[{"account":"b","from":30,"to":30}]"#);
        assert_eq!(serde_json::from_str::<SignIns>(&saved).unwrap(), sign_ins);
    }
}
