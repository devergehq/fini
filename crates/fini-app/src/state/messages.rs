//! The window's messages, shared with the triage model they were mirrored
//! from. Reading never copies one; a window that edits a message gets its own
//! copy of that message, so the model's stays as it was.

use fini_core::{Message, MessageId};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Messages(BTreeMap<MessageId, Arc<Message>>);

impl Messages {
    pub fn get(&self, id: &MessageId) -> Option<&Message> {
        self.0.get(id).map(|m| &**m)
    }

    /// To edit: the message stops being shared.
    pub fn get_mut(&mut self, id: &MessageId) -> Option<&mut Message> {
        self.0.get_mut(id).map(Arc::make_mut)
    }

    pub fn insert(&mut self, id: MessageId, m: Message) {
        self.0.insert(id, Arc::new(m));
    }

    /// Take a message as the model has it, without copying it.
    pub fn share(&mut self, m: &Arc<Message>) {
        self.0.insert(m.id.clone(), m.clone());
    }

    pub fn remove(&mut self, id: &MessageId) {
        self.0.remove(id);
    }

    pub fn values(&self) -> impl Iterator<Item = &Message> {
        self.0.values().map(|m| &**m)
    }

    /// To edit: each message reached stops being shared.
    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Message> {
        self.0.values_mut().map(Arc::make_mut)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

impl std::ops::Index<&MessageId> for Messages {
    type Output = Message;
    fn index(&self, id: &MessageId) -> &Message {
        &self.0[id]
    }
}
