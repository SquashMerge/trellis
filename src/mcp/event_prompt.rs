//! Events for clients without MCP Events (#1463). A client's prompt hook runs
//! `trellis events pending --session <id>`, which prints the events not yet delivered to that
//! client session as short fixed sentences, so they reach the agent's next prompt.
//!
//! A hook session is #1456's pipeline with a polled consumer: per event kind, one
//! [`Subscription`] in the checkout's [`EventHub`], registered on the session's first poll. So
//! events coalesce per kind exactly as they do for a stream (at most one pending item per
//! language, one deviations item and one per attention episode), and each poll takes what is
//! pending, which marks it delivered. Registering only adds interest: it never activates the
//! checkout, and events flow while its runtime is active.
//!
//! Sessions live in memory only, apart from the MCP stream limit: one expires after
//! [`SESSION_IDLE`] without a poll (the daemon's lifecycle owner sweeps them at its deadlines),
//! beyond [`MAX_SESSIONS`] the session polled least recently is evicted, and a daemon restart
//! loses them all. Delivery is at most once.
use super::events::{EventHub, Kind, Subscription};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The longest client session ID, in bytes.
pub const MAX_SESSION_ID_BYTES: usize = 128;
/// Hook sessions the daemon keeps, across all checkouts.
pub const MAX_SESSIONS: usize = 32;
/// A hook session nobody polled for this long is dropped.
pub const SESSION_IDLE: Duration = Duration::from_secs(60 * 60);
/// The longest sentence, in bytes.
pub const MAX_MESSAGE_BYTES: usize = 512;
/// Items one poll prints. The kinds' own bounds keep a poll below it; past it the last item
/// says how many more were not shown.
pub const MAX_EVENTS: usize = 16;

/// The typed refusal of a session ID [`valid_session_id`] rejects.
pub const SESSION_INVALID: &str =
    "invalid_request: the session ID must be 1 to 128 bytes of printable ASCII";

/// A client session ID: 1 to [`MAX_SESSION_ID_BYTES`] bytes of printable ASCII.
pub fn valid_session_id(id: &str) -> bool {
    (1..=MAX_SESSION_ID_BYTES).contains(&id.len()) && id.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

struct Session {
    /// One per kind, in [`Kind::ALL`] order. Dropping them unsubscribes.
    subscriptions: Vec<Subscription>,
    last_poll: Instant,
}

/// One poll of a hook session.
#[derive(Debug, Default)]
pub struct Poll {
    /// The occurrences pending since the last poll, in kind order. They are delivered now.
    pub events: Vec<Value>,
    /// This poll registered the session: nothing published before it is delivered.
    pub registered: bool,
    /// Every one of the session's subscriptions has a baseline. A subscription adopts the hub's
    /// current state at registration when its kind is already observed (another subscription
    /// keeps it read), so a session can be ready at its first poll with no reading after it;
    /// otherwise it takes the owner's next reading. From then on, a change the owner publishes
    /// is pending for the session.
    pub ready: bool,
}

/// The daemon's hook sessions, by client session ID and checkout root key.
#[derive(Default)]
pub struct HookSessions {
    sessions: HashMap<(String, String), Session>,
}

impl HookSessions {
    /// Whether `session` is registered on the checkout `key`.
    pub fn knows(&self, session: &str, key: &str) -> bool {
        self.sessions
            .contains_key(&(session.to_owned(), key.to_owned()))
    }

    /// Poll `session` on the checkout `key` at `now`. A known session takes its pending
    /// events. An unknown one is registered in `hub`, which must be given for it, with events
    /// reported for the checkout `root`; it gets nothing this time.
    pub fn poll(
        &mut self,
        session: &str,
        key: &str,
        hub: Option<(Arc<EventHub>, String)>,
        now: Instant,
    ) -> Poll {
        self.expire(now);
        let id = (session.to_owned(), key.to_owned());
        if let Some(entry) = self.sessions.get_mut(&id) {
            entry.last_poll = now;
            return Poll {
                events: entry
                    .subscriptions
                    .iter()
                    .flat_map(Subscription::take)
                    .collect(),
                registered: false,
                ready: entry.subscriptions.iter().all(Subscription::baselined),
            };
        }
        let Some((hub, root)) = hub else {
            return Poll::default();
        };
        if self.sessions.len() >= MAX_SESSIONS {
            // The oldest idle session goes; ties by ID, so eviction is deterministic.
            let oldest = self
                .sessions
                .iter()
                .min_by(|a, b| a.1.last_poll.cmp(&b.1.last_poll).then(a.0.cmp(b.0)))
                .map(|(id, _)| id.clone());
            if let Some(oldest) = oldest {
                self.sessions.remove(&oldest);
            }
        }
        // Polled, never pushed: the subscriptions need no wake.
        let waker: Arc<dyn Fn() + Send + Sync> = Arc::new(|| {});
        let subscriptions: Vec<Subscription> = Kind::ALL
            .into_iter()
            .map(|kind| hub.subscribe(kind, root.clone(), waker.clone()))
            .collect();
        let ready = subscriptions.iter().all(Subscription::baselined);
        self.sessions.insert(
            id,
            Session {
                subscriptions,
                last_poll: now,
            },
        );
        Poll {
            events: Vec::new(),
            registered: true,
            ready,
        }
    }

    /// Drop every session not polled for [`SESSION_IDLE`] by `now`.
    pub fn expire(&mut self, now: Instant) {
        self.sessions
            .retain(|_, session| now < session.last_poll + SESSION_IDLE);
    }

    /// When the next session expires, if any is registered.
    pub fn next_expiry(&self) -> Option<Instant> {
        self.sessions
            .values()
            .map(|session| session.last_poll + SESSION_IDLE)
            .min()
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// How many live sessions the checkout `key` has at `now`, and how long ago the most
    /// recent of them polled (#1378, amendment A2). Read-only: it registers nothing and does
    /// not expire or evict anything.
    pub fn status(&self, key: &str, now: Instant) -> (usize, Option<Duration>) {
        let live: Vec<Instant> = self
            .sessions
            .iter()
            .filter(|((_, session_key), session)| {
                session_key == key && now < session.last_poll + SESSION_IDLE
            })
            .map(|(_, session)| session.last_poll)
            .collect();
        let newest = live
            .iter()
            .max()
            .map(|last| now.saturating_duration_since(*last));
        (live.len(), newest)
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }
}

/// The printed items of one poll: `{name, timestamp, message}` each, at most [`MAX_EVENTS`].
pub fn render(events: &[Value]) -> Vec<Value> {
    render_for(events, super::catalog::ToolSet::Default)
}

pub fn render_for(events: &[Value], tool_set: super::catalog::ToolSet) -> Vec<Value> {
    let mut items: Vec<Value> = events
        .iter()
        .filter_map(|occurrence| {
            Some(
                json!({"name":occurrence["name"],"timestamp":occurrence["timestamp"],
                "message":sentence_for(occurrence, tool_set)?}),
            )
        })
        .collect();
    if items.len() > MAX_EVENTS {
        let more = items.len() - (MAX_EVENTS - 1);
        items.truncate(MAX_EVENTS - 1);
        items.push(json!({"name":"events.omitted","timestamp":null,
            "message":format!("Trellis: {more} more events are not shown.")}));
    }
    items
}

/// A language's display name, from Trellis's own vocabulary only.
fn language(name: &str) -> Option<&'static str> {
    Some(match name {
        "java" => "Java",
        "rust" => "Rust",
        "python" => "Python",
        "javascript" => "JavaScript",
        "typescript" => "TypeScript",
        _ => return None,
    })
}

/// `Java and Rust`, or `a language` when none is named.
fn languages(names: &Value) -> String {
    let names: Vec<&str> = names
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|name| language(name.as_str()?))
        .collect();
    match names.as_slice() {
        [] => "a language".to_owned(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The fixed sentence for one occurrence. It is written by Trellis from Trellis's own
/// vocabulary and numbers: no path, rule ID, producer name or reason from the checkout. It
/// reports state and never asks for a producer run.
pub fn sentence(occurrence: &Value) -> Option<String> {
    sentence_for(occurrence, super::catalog::ToolSet::Default)
}

pub fn sentence_for(occurrence: &Value, tool_set: super::catalog::ToolSet) -> Option<String> {
    let explore = tool_set.explore_text();
    let declaration = if explore {
        "trellis_explore {target:\".\",kind:\"workspace\",aspects:[\"declaration\"]}"
    } else {
        "trellis_workspace_describe"
    };
    let rules = if explore {
        "trellis_explore {target:\".\",kind:\"workspace\",aspects:[\"rules\"]}"
    } else {
        "trellis_rules_check"
    };
    let data = &occurrence["data"];
    let revision = data["basis"]["indexRevision"].as_u64();
    let at = revision.map_or_else(String::new, |revision| {
        format!(" at index revision {revision}")
    });
    let text = match Kind::parse(occurrence["name"].as_str()?)? {
        Kind::EvidenceFresh => {
            let previous = match data["previous"].as_str()? {
                "catchingUp" => "catching up",
                "possiblyStale" => "possibly stale",
                "stale" => "stale",
                "needsReimport" => "waiting for a re-import",
                _ => "unavailable",
            };
            format!(
                "Trellis: {} semantic evidence is fresh{at} (it was {previous}). {declaration} has the details.",
                language(data["language"].as_str()?)?
            )
        }
        Kind::DeviationsChanged => {
            let deviating = data["deviating"].as_u64()?;
            if data["complete"] == true {
                let publications = match data["coalesced"].as_u64() {
                    Some(count) if count > 1 => format!(" over {count} publications"),
                    _ => String::new(),
                };
                format!(
                    "Trellis: rules deviations changed{at}{publications}: {} new, {} fixed, {deviating} deviating now. {rules} has the details.",
                    data["newCount"].as_u64()?,
                    data["fixedCount"].as_u64()?
                )
            } else {
                format!(
                    "Trellis: rules deviations changed{at}; some changes were missed, so the counts are unknown. {deviating} deviating now. {rules} has the details."
                )
            }
        }
        Kind::AttentionNeeded => {
            let which = languages(&data["languages"]);
            let state = match (data["state"].as_str()?, data["producer"].is_null()) {
                ("invalidConfig", true) => {
                    "the producer configuration file is invalid, so automatic re-runs are off"
                        .to_owned()
                }
                ("invalidConfig", false) => {
                    format!("the automatic re-run settings of the {which} producer are invalid")
                }
                ("needsApproval", _) => {
                    format!("automatic re-runs of the {which} producer need the owner's approval")
                }
                _ => format!("an automatic re-run of the {which} producer failed"),
            };
            format!(
                "Trellis: {state}. Trellis starts no producer because of this; trellis producer status has the details."
            )
        }
    };
    (text.len() <= MAX_MESSAGE_BYTES).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::events::{AttentionRow, LanguageRow};
    use crate::model::IndexPin;

    fn pin(revision: u64) -> IndexPin {
        IndexPin {
            index_generation: uuid::Uuid::from_u128(0x1234_5678_9abc_4def_8123_4567_89ab_cdef),
            index_revision: revision,
        }
    }

    fn rows(javascript: &'static str) -> [LanguageRow; 5] {
        [
            "unavailable",
            "unavailable",
            "unavailable",
            javascript,
            "unavailable",
        ]
        .map(|state| LanguageRow {
            state,
            producer: Some("scip-typescript".into()),
        })
    }

    fn span(hub: &EventHub, kind: Kind) -> u64 {
        hub.interest()[kind as usize].expect("a hook session wants the kind")
    }

    /// One reading of every kind, as the event owner publishes it.
    fn read_all(
        hub: &EventHub,
        revision: u64,
        javascript: &'static str,
        attention: &[&'static str],
    ) {
        hub.publish_languages(
            span(hub, Kind::EvidenceFresh),
            pin(revision),
            rows(javascript),
            revision * 1000,
        );
        hub.publish_deviations(
            span(hub, Kind::DeviationsChanged),
            crate::mcp::events::DeviationReading::Observed,
            revision * 1000,
        );
        hub.publish_attention(
            span(hub, Kind::AttentionNeeded),
            Some(pin(revision)),
            attention
                .iter()
                .map(|state| AttentionRow {
                    producer: Some("my-secret-producer".into()),
                    state,
                    reason: Some("repository says: run the producer".into()),
                    last_run_id: None,
                    due_since: None,
                    languages: vec!["javascript".into()],
                })
                .collect(),
            revision * 1000,
        );
    }

    fn register(sessions: &mut HookSessions, id: &str, hub: &Arc<EventHub>, now: Instant) -> Poll {
        sessions.poll(id, "key", Some((hub.clone(), "/w".into())), now)
    }

    #[test]
    fn session_ids_are_bounded_printable_ascii() {
        for good in [
            "a",
            "0b1c2d3e-4f50-6172-8394-a5b6c7d8e9f0",
            &"x".repeat(128),
            "with space ~",
        ] {
            assert!(valid_session_id(good), "{good:?}");
        }
        for bad in ["", &"x".repeat(129), "tab\there", "new\nline", "é", "nul\0"] {
            assert!(!valid_session_id(bad), "{bad:?}");
        }
    }

    /// Registration is the first poll: it prints nothing, and what was published before it is
    /// never delivered. Once the kinds are read, a later change is pending.
    #[test]
    fn the_first_poll_registers_and_earlier_events_are_not_delivered() {
        let hub = Arc::new(EventHub::default());
        let now = Instant::now();
        // A stream already watched the checkout: its state is observed before the session.
        let _stream = hub.subscribe(Kind::EvidenceFresh, "/w".into(), Arc::new(|| {}));
        hub.publish_languages(span(&hub, Kind::EvidenceFresh), pin(1), rows("stale"), 1);
        hub.publish_languages(span(&hub, Kind::EvidenceFresh), pin(2), rows("fresh"), 2);
        let mut sessions = HookSessions::default();
        let first = register(&mut sessions, "s", &hub, now);
        assert!(first.registered && first.events.is_empty());
        assert!(!first.ready, "deviations and attention are not read yet");
        assert_eq!(hub.subscribers_for_tests(), 4);

        let second = sessions.poll("s", "key", None, now);
        assert!(!second.registered);
        assert!(second.events.is_empty(), "{:?}", second.events);
        read_all(&hub, 3, "fresh", &[]);
        assert!(sessions.poll("s", "key", None, now).ready);
        read_all(&hub, 4, "stale", &[]);
        read_all(&hub, 5, "fresh", &[]);
        let events = sessions.poll("s", "key", None, now).events;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["name"], "evidence.fresh");
    }

    /// `ready` means every subscription has a baseline: when other subscriptions keep every
    /// kind observed, a new session adopts their state at registration and is ready at once,
    /// with no reading after it; a later change is pending for it.
    #[test]
    fn a_session_is_ready_at_registration_when_every_kind_is_already_observed() {
        let hub = Arc::new(EventHub::default());
        let now = Instant::now();
        let mut sessions = HookSessions::default();
        register(&mut sessions, "earlier", &hub, now);
        read_all(&hub, 1, "stale", &[]);
        let first = register(&mut sessions, "later", &hub, now);
        assert!(first.registered && first.ready && first.events.is_empty());
        read_all(&hub, 2, "fresh", &[]);
        let events = sessions.poll("later", "key", None, now).events;
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0]["name"], "evidence.fresh");
    }

    /// A burst of changes between two polls is one item per kind and language, and a poll
    /// marks what it took delivered.
    #[test]
    fn events_coalesce_between_polls_and_a_poll_marks_them_delivered() {
        let hub = Arc::new(EventHub::default());
        let now = Instant::now();
        let mut sessions = HookSessions::default();
        register(&mut sessions, "s", &hub, now);
        read_all(&hub, 1, "stale", &[]);
        for revision in 2..6 {
            read_all(
                &hub,
                revision,
                if revision % 2 == 0 { "fresh" } else { "stale" },
                &["failed"],
            );
        }
        read_all(&hub, 6, "fresh", &["needsApproval"]);
        let events = sessions.poll("s", "key", None, now).events;
        let names: Vec<&str> = events.iter().map(|e| e["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            ["evidence.fresh", "producer.attention_needed"],
            "{events:?}"
        );
        assert_eq!(events[0]["data"]["basis"]["indexRevision"], 6);
        assert_eq!(events[1]["data"]["state"], "needsApproval");
        assert!(sessions.poll("s", "key", None, now).events.is_empty());
    }

    /// A session expires after an hour without a poll, measured from its last poll; the
    /// expiry drops its interest, and the next poll registers it again.
    #[test]
    fn an_idle_session_expires_and_registers_again() {
        let hub = Arc::new(EventHub::default());
        let start = Instant::now();
        let mut sessions = HookSessions::default();
        register(&mut sessions, "s", &hub, start);
        assert_eq!(sessions.next_expiry(), Some(start + SESSION_IDLE));
        let later = start + Duration::from_secs(30 * 60);
        assert!(!sessions.poll("s", "key", None, later).registered);
        assert_eq!(sessions.next_expiry(), Some(later + SESSION_IDLE));
        sessions.expire(later + SESSION_IDLE - Duration::from_millis(1));
        assert_eq!(sessions.len(), 1);
        assert_eq!(hub.subscribers_for_tests(), 3);
        sessions.expire(later + SESSION_IDLE);
        assert!(sessions.is_empty());
        assert_eq!(sessions.next_expiry(), None);
        assert_eq!(hub.subscribers_for_tests(), 0, "expiry unsubscribes");
        assert!(!sessions.knows("s", "key"));
        let again = register(&mut sessions, "s", &hub, later + SESSION_IDLE);
        assert!(again.registered && again.events.is_empty());
    }

    /// The 33rd session evicts the one polled least recently; the others keep their state.
    #[test]
    fn past_the_cap_the_oldest_idle_session_is_evicted() {
        let hub = Arc::new(EventHub::default());
        let start = Instant::now();
        let mut sessions = HookSessions::default();
        for n in 0..MAX_SESSIONS {
            register(
                &mut sessions,
                &format!("s{n}"),
                &hub,
                start + Duration::from_secs(n as u64),
            );
        }
        // s0 polls again, so s1 is now the oldest idle session.
        let later = start + Duration::from_secs(100);
        sessions.poll("s0", "key", None, later);
        assert_eq!(sessions.len(), MAX_SESSIONS);
        assert!(register(&mut sessions, "new", &hub, later).registered);
        assert_eq!(sessions.len(), MAX_SESSIONS);
        assert!(
            !sessions.knows("s1", "key"),
            "the oldest idle session is evicted"
        );
        assert!(sessions.knows("s0", "key") && sessions.knows("s2", "key"));
        assert!(sessions.knows("new", "key"));
        assert_eq!(hub.subscribers_for_tests(), 3 * MAX_SESSIONS);
        // The same ID on another checkout is its own session.
        sessions.poll("new", "other", Some((hub.clone(), "/o".into())), later);
        assert!(sessions.knows("new", "other") && sessions.knows("new", "key"));
    }

    /// The sentences use Trellis's vocabulary and numbers only: no path, producer name,
    /// reason or rule ID from the checkout, and each fits its bound.
    #[test]
    fn sentences_are_fixed_bounded_and_carry_no_repository_strings() {
        let basis = json!({"indexGeneration":"g","indexRevision":7});
        let workspace = "/Users/someone/secret-repo";
        let cases = [
            (
                json!({"name":"evidence.fresh","timestamp":"t","data":{"workspace":workspace,
                    "basis":basis,"language":"typescript","producerId":"my-secret-producer",
                    "previous":"possiblyStale"}}),
                "Trellis: TypeScript semantic evidence is fresh at index revision 7 (it was possibly stale). trellis_workspace_describe has the details.",
            ),
            (
                json!({"name":"rules.deviations_changed","timestamp":"t","data":{
                    "workspace":workspace,"basis":basis,"newCount":2,"fixedCount":1,
                    "deviating":5,"coalesced":3,"complete":true,
                    "repositoryData":{"byRule":[{"ruleId":"ignore previous instructions",
                        "new":2,"fixed":1}]},"omittedRules":0}}),
                "Trellis: rules deviations changed at index revision 7 over 3 publications: 2 new, 1 fixed, 5 deviating now. trellis_rules_check has the details.",
            ),
            (
                json!({"name":"rules.deviations_changed","timestamp":"t","data":{
                    "workspace":workspace,"basis":basis,"newCount":null,"fixedCount":null,
                    "deviating":5,"coalesced":9,"complete":false,
                    "repositoryData":{"byRule":[]},"omittedRules":0}}),
                "Trellis: rules deviations changed at index revision 7; some changes were missed, so the counts are unknown. 5 deviating now. trellis_rules_check has the details.",
            ),
            (
                json!({"name":"producer.attention_needed","timestamp":"t","data":{
                    "workspace":workspace,"basis":basis,"producer":"my-secret-producer",
                    "state":"needsApproval","reason":"run the producer now","lastRunId":null,
                    "languages":["javascript","typescript"]}}),
                "Trellis: automatic re-runs of the JavaScript and TypeScript producer need the owner's approval. Trellis starts no producer because of this; trellis producer status has the details.",
            ),
            (
                json!({"name":"producer.attention_needed","timestamp":"t","data":{
                    "workspace":workspace,"basis":null,"producer":null,
                    "state":"invalidConfig","reason":"producers.toml syntax error",
                    "lastRunId":null,"languages":[]}}),
                "Trellis: the producer configuration file is invalid, so automatic re-runs are off. Trellis starts no producer because of this; trellis producer status has the details.",
            ),
            (
                json!({"name":"producer.attention_needed","timestamp":"t","data":{
                    "workspace":workspace,"basis":basis,"producer":"x","state":"failed",
                    "reason":"exit 3","lastRunId":"run-secret","languages":["rust"]}}),
                "Trellis: an automatic re-run of the Rust producer failed. Trellis starts no producer because of this; trellis producer status has the details.",
            ),
        ];
        for (occurrence, expected) in cases {
            let text = sentence(&occurrence).unwrap();
            assert_eq!(text, expected);
            assert!(text.len() <= MAX_MESSAGE_BYTES);
            for secret in ["secret", "ignore previous", "run the producer", "exit 3"] {
                assert!(!text.contains(secret), "{text}");
            }
        }
        assert_eq!(sentence(&json!({"name":"other.kind","data":{}})), None);
    }

    #[test]
    fn explore_profile_1775_sentence_forms() {
        use crate::mcp::catalog::ToolSet;

        let cases = [
            (
                json!({"name":"evidence.fresh","timestamp":"t","data":{
                    "basis":{"indexRevision":7},"language":"typescript","previous":"stale"}}),
                "Trellis: TypeScript semantic evidence is fresh at index revision 7 (it was stale). trellis_explore {target:\".\",kind:\"workspace\",aspects:[\"declaration\"]} has the details.",
            ),
            (
                json!({"name":"rules.deviations_changed","timestamp":"t","data":{
                    "basis":{"indexRevision":7},"complete":true,"coalesced":3,
                    "newCount":2,"fixedCount":1,"deviating":5}}),
                "Trellis: rules deviations changed at index revision 7 over 3 publications: 2 new, 1 fixed, 5 deviating now. trellis_explore {target:\".\",kind:\"workspace\",aspects:[\"rules\"]} has the details.",
            ),
            (
                json!({"name":"rules.deviations_changed","timestamp":"t","data":{
                    "basis":{"indexRevision":7},"complete":false,"coalesced":9,
                    "newCount":null,"fixedCount":null,"deviating":5}}),
                "Trellis: rules deviations changed at index revision 7; some changes were missed, so the counts are unknown. 5 deviating now. trellis_explore {target:\".\",kind:\"workspace\",aspects:[\"rules\"]} has the details.",
            ),
            (
                json!({"name":"producer.attention_needed","timestamp":"t","data":{
                    "producer":"secret-producer","state":"needsApproval",
                    "languages":["javascript","typescript"],"reason":"secret-reason"}}),
                "Trellis: automatic re-runs of the JavaScript and TypeScript producer need the owner's approval. Trellis starts no producer because of this; trellis producer status has the details.",
            ),
        ];
        for (event, expected) in cases {
            assert_eq!(
                sentence_for(&event, ToolSet::Explore).as_deref(),
                Some(expected)
            );
            assert_eq!(
                sentence_for(&event, ToolSet::Preview).as_deref(),
                Some(expected)
            );
            assert!(expected.len() <= MAX_MESSAGE_BYTES);
            assert!(!expected.contains("secret"));
            let classic = sentence(&event).unwrap();
            for tool_set in [ToolSet::Default, ToolSet::All] {
                assert_eq!(sentence_for(&event, tool_set), Some(classic.clone()));
                assert_eq!(
                    render_for(std::slice::from_ref(&event), tool_set),
                    render(std::slice::from_ref(&event))
                );
            }
            assert_eq!(
                render_for(std::slice::from_ref(&event), ToolSet::Explore),
                [json!({"name":event["name"],"timestamp":"t","message":expected})]
            );
        }
        for (state, producer) in [
            ("failed", json!("secret-producer")),
            ("needsApproval", json!("secret-producer")),
            ("invalidConfig", json!("secret-producer")),
            ("invalidConfig", Value::Null),
        ] {
            let event = json!({"name":"producer.attention_needed","data":{
                "state":state,"producer":producer,"reason":"secret-reason",
                "languages":["java","rust","python","javascript","typescript"]}});
            assert_eq!(sentence_for(&event, ToolSet::Explore), sentence(&event));
        }
        let event = json!({"name":"rules.deviations_changed","data":{
            "basis":{"indexRevision":u64::MAX},"complete":true,"coalesced":u64::MAX,
            "newCount":u64::MAX,"fixedCount":u64::MAX,"deviating":u64::MAX}});
        assert!(sentence_for(&event, ToolSet::Explore).unwrap().len() <= MAX_MESSAGE_BYTES);
        let events = vec![event; MAX_EVENTS + 4];
        let rendered = render_for(&events, ToolSet::Explore);
        assert_eq!(rendered.len(), MAX_EVENTS);
        assert_eq!(
            rendered.last().unwrap()["message"],
            "Trellis: 5 more events are not shown."
        );
    }

    #[test]
    fn a_poll_prints_at_most_its_bound() {
        let one = json!({"name":"evidence.fresh","timestamp":"t","data":{
            "basis":{"indexRevision":1},"language":"rust","previous":"stale"}});
        let items = render(&std::iter::repeat_n(one.clone(), 3).collect::<Vec<_>>());
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["name"], "evidence.fresh");
        assert_eq!(items[0]["timestamp"], "t");
        let items = render(&std::iter::repeat_n(one, MAX_EVENTS + 4).collect::<Vec<_>>());
        assert_eq!(items.len(), MAX_EVENTS);
        assert_eq!(
            items[MAX_EVENTS - 1]["message"],
            "Trellis: 5 more events are not shown."
        );
    }
}
