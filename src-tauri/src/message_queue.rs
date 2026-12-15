//! Messages the person sends while Juno is still working.
//!
//! A message that arrives mid-turn waits here and is sent when the turn ends,
//! in order. Nothing is injected into the running turn. The queue lives in
//! `AppState`, so it survives any window or pane closing; the UI renders
//! [`Snapshot`] and calls the commands in `commands::message_queue`.
//!
//! Only the person's own messages wait (typed or spoken). Automations, timers,
//! the cloud and the CLI keep replacing the running turn, as before.
//!
//! "Is Juno working?" is the number of submissions currently being run. It is
//! counted here, under the same lock as the queue, because the agent's own
//! execution flag is only set some awaits after a message is accepted: a
//! second message sent in that gap would otherwise replace the first.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tracing::warn;

use crate::constants::{events, ui::window_labels};
use crate::state::AppState;

/// A message waiting to be sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub text: String,
    /// Pictures pasted with it, as data URLs.
    pub images: Vec<String>,
    /// Who sent it. Only a person's own message may write to Juno's memory.
    pub origin: crate::agent::local_intents::QueryOrigin,
}

impl Message {
    pub fn from_origin(mut self, origin: crate::agent::local_intents::QueryOrigin) -> Self {
        self.origin = origin;
        self
    }

    pub fn new(text: String, images: Option<Vec<String>>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            text,
            images: images.unwrap_or_default(),
            origin: crate::agent::local_intents::QueryOrigin::Other,
        }
    }
}

/// Which text box queued text goes back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Composer {
    /// The main window's message box.
    Main,
    /// The floating bar's, whichever look it has.
    Bar,
}

impl Composer {
    pub fn for_window(label: &str) -> Self {
        if label == window_labels::MAIN {
            Composer::Main
        } else {
            Composer::Bar
        }
    }
}

/// One queued message as the UI draws it. Pictures are counted, not sent:
/// data URLs are large and a card only says that they are there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub id: String,
    pub text: String,
    pub image_count: usize,
}

/// What every window is told after any change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// Rises with every change, so a late event never overwrites a newer one.
    pub revision: u64,
    pub items: Vec<Card>,
    /// Set while text taken off the queue waits for this text box to take it.
    pub returned_to: Option<Composer>,
}

/// Text on its way back to a text box.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Draft {
    pub text: String,
    pub images: Vec<String>,
}

impl Draft {
    fn add(&mut self, message: Message) {
        if !message.text.is_empty() {
            if !self.text.is_empty() {
                self.text.push('\n');
            }
            self.text.push_str(&message.text);
        }
        self.images.extend(message.images);
    }
}

#[derive(Debug, Default)]
struct Inner {
    /// Submissions being run right now. More than one only while a newer turn
    /// is replacing an older one.
    running: usize,
    waiting: VecDeque<Message>,
    returned: Option<(Composer, Draft)>,
    revision: u64,
}

impl Inner {
    fn position(&self, id: &str) -> Option<usize> {
        self.waiting.iter().position(|m| m.id == id)
    }

    fn take(&mut self, id: &str) -> Option<Message> {
        let index = self.position(id)?;
        let message = self.waiting.remove(index);
        if message.is_some() {
            self.revision += 1;
        }
        message
    }

    fn hand_back(&mut self, to: Composer, messages: impl IntoIterator<Item = Message>) {
        // Text already waiting to be taken stays ahead of what joins it.
        let mut draft = self.returned.take().map(|(_, d)| d).unwrap_or_default();
        for message in messages {
            draft.add(message);
        }
        self.returned = Some((to, draft));
        self.revision += 1;
    }
}

/// What to do with a message the person just sent.
pub enum Admission {
    /// Juno is working: it waits its turn.
    Queued,
    /// Run this now. Usually the message just sent.
    Run(Turn, Message),
}

#[derive(Debug, Default)]
pub struct MessageQueue {
    inner: Mutex<Inner>,
}

impl MessageQueue {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn turn(self: &Arc<Self>) -> Turn {
        Turn {
            queue: Arc::clone(self),
            open: true,
        }
    }

    /// Is a submission being run?
    pub fn is_busy(&self) -> bool {
        self.lock().running > 0
    }

    /// A message from the person: run it, or make it wait.
    pub fn admit(self: &Arc<Self>, message: Message) -> Admission {
        let mut inner = self.lock();
        inner.waiting.push_back(message);
        inner.revision += 1;
        if inner.running > 0 {
            return Admission::Queued;
        }
        // Idle. Anything left over from a run that ended without handing on
        // goes first, so order holds.
        match inner.waiting.pop_front() {
            Some(next) => {
                inner.running = 1;
                drop(inner);
                Admission::Run(self.turn(), next)
            }
            None => Admission::Queued,
        }
    }

    /// Run something now whatever else is running (it replaces that turn).
    pub fn claim(self: &Arc<Self>) -> Turn {
        self.lock().running += 1;
        self.turn()
    }

    /// Take one message out of the line to run it now.
    pub fn send_now(self: &Arc<Self>, id: &str) -> Option<(Turn, Message)> {
        let mut inner = self.lock();
        let message = inner.take(id)?;
        inner.running += 1;
        drop(inner);
        Some((self.turn(), message))
    }

    pub fn remove(&self, id: &str) -> bool {
        self.lock().take(id).is_some()
    }

    /// Move a message one place earlier.
    pub fn move_up(&self, id: &str) -> bool {
        let mut inner = self.lock();
        match inner.position(id) {
            Some(index) if index > 0 => {
                inner.waiting.swap(index, index - 1);
                inner.revision += 1;
                true
            }
            _ => false,
        }
    }

    /// Take one message back into a text box to change it.
    pub fn edit(&self, id: &str, to: Composer) -> bool {
        let mut inner = self.lock();
        match inner.take(id) {
            Some(message) => {
                inner.hand_back(to, [message]);
                true
            }
            None => false,
        }
    }

    /// Everything waiting goes back to a text box: a stop must not drop it,
    /// and must not let it send. Returns whether there was anything.
    pub fn return_all(&self, to: Composer) -> bool {
        let mut inner = self.lock();
        if inner.waiting.is_empty() {
            return false;
        }
        let all: Vec<Message> = inner.waiting.drain(..).collect();
        inner.hand_back(to, all);
        true
    }

    /// Everything waiting, and any text not yet taken back by a box, as one
    /// draft for the chat the person is moving to (LAC-10151). Taken here, so
    /// no box can save it into the chat being left first.
    pub fn take_all(&self) -> Option<Draft> {
        let mut inner = self.lock();
        if inner.waiting.is_empty() && inner.returned.is_none() {
            return None;
        }
        let all: Vec<Message> = inner.waiting.drain(..).collect();
        let mut draft = inner.returned.take().map(|(_, d)| d).unwrap_or_default();
        for message in all {
            draft.add(message);
        }
        inner.revision += 1;
        Some(draft)
    }

    /// A message that cannot be sent or queued goes back to a text box, so
    /// its words and pictures are not lost.
    pub fn give_back(&self, to: Composer, message: Message) {
        self.lock().hand_back(to, [message]);
    }

    /// The returned text, once, and only to the text box it was meant for.
    pub fn take_returned(&self, composer: Composer) -> Option<Draft> {
        let mut inner = self.lock();
        if inner.returned.as_ref().map(|(to, _)| *to) != Some(composer) {
            return None;
        }
        inner.revision += 1;
        inner.returned.take().map(|(_, draft)| draft)
    }

    pub fn snapshot(&self) -> Snapshot {
        let inner = self.lock();
        Snapshot {
            revision: inner.revision,
            items: inner
                .waiting
                .iter()
                .map(|m| Card {
                    id: m.id.clone(),
                    text: m.text.clone(),
                    image_count: m.images.len(),
                })
                .collect(),
            returned_to: inner.returned.as_ref().map(|(to, _)| *to),
        }
    }
}

/// One submission's claim that Juno is working. Dropping it releases the
/// claim, so a run that ends any other way cannot leave the queue stuck.
pub struct Turn {
    queue: Arc<MessageQueue>,
    open: bool,
}

impl Turn {
    /// End this turn if no message would start because of it. Otherwise
    /// hands the claim back, so the caller can wait before calling
    /// [`Turn::finish`]. One lock, so nothing can join the line in between.
    pub fn finish_unless_next(mut self) -> Option<Turn> {
        {
            let mut inner = self.queue.lock();
            if inner.running != 1 || inner.waiting.is_empty() {
                inner.running = inner.running.saturating_sub(1);
                self.open = false;
            }
        }
        self.open.then_some(self)
    }

    /// End this turn. If it was the last one running and a message waits,
    /// returns that message with the claim to run it under.
    pub fn finish(mut self) -> Option<(Turn, Message)> {
        self.open = false;
        let mut inner = self.queue.lock();
        inner.running = inner.running.saturating_sub(1);
        if inner.running > 0 {
            return None;
        }
        let next = inner.waiting.pop_front()?;
        inner.running = 1;
        inner.revision += 1;
        drop(inner);
        Some((self.queue.turn(), next))
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        if self.open {
            let mut inner = self.queue.lock();
            inner.running = inner.running.saturating_sub(1);
        }
    }
}

/// Tell every window what the queue holds now.
pub fn publish(app_handle: &AppHandle) {
    let Some(state) = app_handle.try_state::<AppState>() else {
        return;
    };
    let snapshot = state.message_queue.snapshot();
    if let Err(e) = app_handle.emit(events::messages::QUEUE_CHANGED, snapshot) {
        warn!("Failed to emit the message queue: {}", e);
    }
}

/// The text box the person can see.
fn visible_composer(app_handle: &AppHandle) -> Composer {
    if crate::window_management::WindowManager::is_window_visible(app_handle, window_labels::MAIN) {
        Composer::Main
    } else {
        Composer::Bar
    }
}

/// Hand everything waiting back to the text box the person can see.
pub fn return_to_composer(app_handle: &AppHandle) {
    let Some(state) = app_handle.try_state::<AppState>() else {
        return;
    };
    if state.message_queue.return_all(visible_composer(app_handle)) {
        publish(app_handle);
    }
}

/// Take everything queued, for the chat the person is moving to.
pub fn take_all(app_handle: &AppHandle) -> Option<Draft> {
    let state = app_handle.try_state::<AppState>()?;
    let carried = state.message_queue.take_all();
    if carried.is_some() {
        publish(app_handle);
    }
    carried
}

/// Hand one refused message back to the text box the person can see. The
/// queue and the running turn are left as they are.
pub fn return_message(app_handle: &AppHandle, message: Message) {
    let Some(state) = app_handle.try_state::<AppState>() else {
        return;
    };
    state
        .message_queue
        .give_back(visible_composer(app_handle), message);
    publish(app_handle);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue() -> Arc<MessageQueue> {
        Arc::new(MessageQueue::default())
    }

    fn message(text: &str) -> Message {
        Message::new(text.to_string(), None)
    }

    fn run(queue: &Arc<MessageQueue>, text: &str) -> Option<(Turn, Message)> {
        match queue.admit(message(text)) {
            Admission::Run(turn, message) => Some((turn, message)),
            Admission::Queued => None,
        }
    }

    fn texts(queue: &MessageQueue) -> Vec<String> {
        queue.snapshot().items.into_iter().map(|c| c.text).collect()
    }

    fn id_of(queue: &MessageQueue, text: &str) -> String {
        queue
            .snapshot()
            .items
            .into_iter()
            .find(|c| c.text == text)
            .map(|c| c.id)
            .unwrap_or_default()
    }

    #[test]
    fn a_person_message_queued_behind_a_turn_comes_out_person() {
        use crate::agent::local_intents::QueryOrigin;
        let queue = queue();
        let first = run(&queue, "one");
        assert!(first.is_some());

        let queued = message("remember that I use bun").from_origin(QueryOrigin::Person);
        assert!(matches!(queue.admit(queued), Admission::Queued));

        let (turn, _) = first.expect("first turn runs");
        let (_, next) = turn.finish().expect("the queued message runs next");
        assert_eq!(next.origin, QueryOrigin::Person);

        // Message::new alone is Other: origin is never inferred.
        assert_eq!(message("x").origin, QueryOrigin::Other);
    }

    #[test]
    fn messages_sent_mid_turn_wait_and_go_in_order() {
        let queue = queue();
        let first = run(&queue, "one");
        assert!(first.is_some(), "an idle Juno runs the message at once");
        assert!(run(&queue, "two").is_none());
        assert!(run(&queue, "three").is_none());
        assert_eq!(texts(&queue), ["two", "three"]);

        let second = first.and_then(|(turn, _)| turn.finish());
        assert_eq!(second.as_ref().map(|(_, m)| m.text.as_str()), Some("two"));
        let third = second.and_then(|(turn, _)| turn.finish());
        assert_eq!(third.as_ref().map(|(_, m)| m.text.as_str()), Some("three"));
        assert!(third.and_then(|(turn, _)| turn.finish()).is_none());
        assert!(!queue.is_busy());
    }

    #[test]
    fn a_replaced_turn_ending_does_not_send_the_next_message() {
        let queue = queue();
        let old = run(&queue, "one");
        assert!(run(&queue, "two").is_none());
        let replacement = queue.claim();

        assert!(old.and_then(|(turn, _)| turn.finish()).is_none());
        assert_eq!(texts(&queue), ["two"]);

        let next = replacement.finish();
        assert_eq!(next.map(|(_, m)| m.text), Some("two".to_string()));
    }

    #[test]
    fn send_now_takes_one_message_out_of_line() {
        let queue = queue();
        let running = run(&queue, "one");
        assert!(run(&queue, "two").is_none());
        assert!(run(&queue, "three").is_none());

        let now = queue.send_now(&id_of(&queue, "three"));
        assert_eq!(now.as_ref().map(|(_, m)| m.text.as_str()), Some("three"));
        // The turn it replaced ends without starting anything.
        assert!(running.and_then(|(turn, _)| turn.finish()).is_none());
        assert_eq!(
            now.and_then(|(turn, _)| turn.finish()).map(|(_, m)| m.text),
            Some("two".to_string())
        );
        assert!(queue.send_now("gone").is_none());
    }

    #[test]
    fn delete_and_reorder() {
        let queue = queue();
        let _running = run(&queue, "one");
        for text in ["two", "three", "four"] {
            assert!(run(&queue, text).is_none());
        }
        assert!(queue.move_up(&id_of(&queue, "four")));
        assert_eq!(texts(&queue), ["two", "four", "three"]);
        assert!(!queue.move_up(&id_of(&queue, "two")), "already first");
        assert!(queue.remove(&id_of(&queue, "four")));
        assert!(!queue.remove("gone"));
        assert_eq!(texts(&queue), ["two", "three"]);
    }

    #[test]
    fn stop_returns_everything_to_one_text_box_and_sends_nothing() {
        let queue = queue();
        let running = run(&queue, "one");
        assert!(run(&queue, "two").is_none());
        queue.admit(Message::new(
            "three".to_string(),
            Some(vec!["data:image/png;base64,AA==".to_string()]),
        ));

        assert!(queue.return_all(Composer::Bar));
        assert!(running.and_then(|(turn, _)| turn.finish()).is_none());
        assert_eq!(queue.snapshot().returned_to, Some(Composer::Bar));
        assert_eq!(queue.take_returned(Composer::Main), None);

        let draft = queue.take_returned(Composer::Bar);
        assert_eq!(draft.as_ref().map(|d| d.text.as_str()), Some("two\nthree"));
        assert_eq!(draft.map(|d| d.images.len()), Some(1));
        assert_eq!(queue.take_returned(Composer::Bar), None, "taken once");
        assert!(!queue.return_all(Composer::Bar), "nothing left");
    }

    /// New Chat carries the queue into the new chat (LAC-10151): text a box
    /// has not taken yet comes first, then every waiting card, and no box can
    /// take any of it afterwards into the chat being left.
    #[test]
    fn new_chat_takes_everything_so_no_box_keeps_it_in_the_old_chat() {
        let queue = queue();
        let running = run(&queue, "one");
        assert!(run(&queue, "two").is_none());
        assert!(queue.edit(&id_of(&queue, "two"), Composer::Bar));
        assert!(run(&queue, "Lima: name one tree.").is_none());
        queue.admit(Message::new(
            "Mike: name one bird.".to_string(),
            Some(vec!["data:image/png;base64,AA==".to_string()]),
        ));
        let before = queue.snapshot().revision;

        let draft = queue.take_all();
        assert_eq!(
            draft.as_ref().map(|d| d.text.as_str()),
            Some("two\nLima: name one tree.\nMike: name one bird.")
        );
        assert_eq!(draft.map(|d| d.images.len()), Some(1));
        assert!(queue.snapshot().revision > before);
        assert_eq!(queue.take_returned(Composer::Bar), None);
        assert!(
            !queue.return_all(Composer::Bar),
            "a stop after finds nothing"
        );
        assert!(running.and_then(|(turn, _)| turn.finish()).is_none());
        assert_eq!(queue.take_all(), None, "nothing twice");
    }

    #[test]
    fn edit_takes_one_card_back_and_keeps_the_rest() {
        let queue = queue();
        let _running = run(&queue, "one");
        assert!(run(&queue, "two").is_none());
        assert!(run(&queue, "three").is_none());

        assert!(queue.edit(&id_of(&queue, "two"), Composer::Main));
        assert_eq!(texts(&queue), ["three"]);
        assert_eq!(
            queue.take_returned(Composer::Main).map(|d| d.text),
            Some("two".to_string())
        );
    }

    #[test]
    fn a_dropped_turn_never_strands_the_queue() {
        let queue = queue();
        let running = run(&queue, "one");
        assert!(run(&queue, "two").is_none());
        drop(running);
        assert!(!queue.is_busy());

        // The next message runs the stranded one first.
        let next = run(&queue, "three");
        assert_eq!(next.map(|(_, m)| m.text), Some("two".to_string()));
    }

    #[test]
    fn a_turn_is_held_only_while_a_message_waits_behind_it() {
        let queue = queue();
        let alone = run(&queue, "one");
        assert!(alone.and_then(|(t, _)| t.finish_unless_next()).is_none());
        assert!(!queue.is_busy());

        let running = run(&queue, "two");
        assert!(run(&queue, "three").is_none());
        let held = running.and_then(|(t, _)| t.finish_unless_next());
        assert!(
            queue.is_busy(),
            "still Juno's turn while she finishes speaking"
        );
        assert_eq!(
            held.and_then(Turn::finish).map(|(_, m)| m.text),
            Some("three".to_string())
        );
    }

    #[test]
    fn a_replaced_turn_is_not_held_while_the_newer_one_runs() {
        let queue = queue();
        let old = run(&queue, "one");
        assert!(run(&queue, "two").is_none());
        let replacement = queue.claim();

        assert!(old.and_then(|(t, _)| t.finish_unless_next()).is_none());
        assert_eq!(texts(&queue), ["two"]);
        assert_eq!(
            replacement.finish().map(|(_, m)| m.text),
            Some("two".to_string())
        );
    }

    #[test]
    fn a_refused_message_goes_back_without_touching_the_run_or_the_line() {
        let queue = queue();
        let running = run(&queue, "one");
        assert!(run(&queue, "two").is_none());
        queue.give_back(
            Composer::Main,
            Message::new(
                "three".to_string(),
                Some(vec!["data:image/png;base64,AA==".to_string()]),
            ),
        );

        assert!(queue.is_busy());
        assert_eq!(texts(&queue), ["two"]);
        let draft = queue.take_returned(Composer::Main);
        assert_eq!(draft.as_ref().map(|d| d.text.as_str()), Some("three"));
        assert_eq!(draft.map(|d| d.images.len()), Some(1));
        assert_eq!(
            running.and_then(|(t, _)| t.finish()).map(|(_, m)| m.text),
            Some("two".to_string())
        );
    }

    #[test]
    fn every_change_raises_the_revision() {
        let queue = queue();
        let _running = run(&queue, "one");
        let before = queue.snapshot().revision;
        assert!(run(&queue, "two").is_none());
        let queued = queue.snapshot().revision;
        assert!(queued > before);
        assert!(queue.remove(&id_of(&queue, "two")));
        assert!(queue.snapshot().revision > queued);
    }
}
