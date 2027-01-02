//! Which cards of a thread open expanded, and where focus lands (REQ-RDR-01).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardState {
    Expanded,
    /// One line: sender, snippet, date.
    Collapsed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadLayout {
    /// Oldest first, as drawn top to bottom.
    pub cards: Vec<CardState>,
    /// Index of the focused card.
    pub focus: usize,
}

/// `unread[i]` is the unread state of the i-th message, oldest first.
pub fn layout(unread: &[bool]) -> ThreadLayout {
    layout_of(unread, &vec![true; unread.len()])
}

/// [`layout`], where a message that does not count (`counts[i]` is false: it is
/// in Trash or Spam, decisions.md D249) is collapsed and never focused.
pub fn layout_of(unread: &[bool], counts: &[bool]) -> ThreadLayout {
    let unread: Vec<bool> = unread.iter().zip(counts).map(|(u, c)| *u && *c).collect();
    let n = unread.len();
    if n == 0 {
        return ThreadLayout { cards: vec![], focus: 0 };
    }
    let newest = counts.iter().rposition(|c| *c).unwrap_or(n - 1);
    let cards = unread
        .iter()
        .enumerate()
        .map(|(i, &u)| if u || i == newest { CardState::Expanded } else { CardState::Collapsed })
        .collect();
    let focus = unread.iter().position(|&u| u).unwrap_or(newest);
    ThreadLayout { cards, focus }
}
