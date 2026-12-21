//! Undo and redo history for the file view, and the unsaved check.

use std::collections::VecDeque;
use std::ops::Range;

pub const HISTORY_LIMIT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepKind {
    Typing,
    Deleting,
    Other,
    Reload,
}

impl StepKind {
    fn groups(self) -> bool {
        matches!(self, StepKind::Typing | StepKind::Deleting)
    }
}

/// One change at one place in the document. `range` is in document bytes before the change is
/// applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub range: Range<usize>,
    pub old: String,
    pub new: String,
}

impl Change {
    fn bytes(&self) -> usize {
        self.old.len() + self.new.len()
    }
}

/// One undo step. `changes` are in the order applied to the document (from the later ranges). The
/// cursor is (anchor, head) in document bytes.
#[derive(Clone, Debug)]
pub struct Step {
    id: u64,
    kind: StepKind,
    pub changes: Vec<Change>,
    pub before: (usize, usize),
    pub after: (usize, usize),
}

impl Step {
    fn bytes(&self) -> usize {
        self.changes.iter().map(Change::bytes).sum()
    }
}

/// Numbers the document's states and judges unsaved by comparing the saved state's number with the
/// current one. The number of the oldest state after steps are dropped is `base`.
pub struct History {
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    saved: Option<u64>,
    base: u64,
    next_id: u64,
    bytes: usize,
    limit: usize,
    open: bool,
}

impl Default for History {
    fn default() -> Self {
        History::with_limit(HISTORY_LIMIT_BYTES)
    }
}

impl History {
    pub fn with_limit(limit: usize) -> History {
        History {
            undo: VecDeque::new(),
            redo: Vec::new(),
            saved: Some(0),
            base: 0,
            next_id: 1,
            bytes: 0,
            limit,
            open: false,
        }
    }

    pub fn close(&mut self) {
        self.open = false;
    }

    fn current_id(&self) -> u64 {
        self.undo.back().map_or(self.base, |step| step.id)
    }

    pub fn is_dirty(&self) -> bool {
        self.saved != Some(self.current_id())
    }

    pub fn mark_saved(&mut self) {
        self.saved = Some(self.current_id());
    }

    /// The number of the current state. Passed to `mark_saved_at` as the state when the save
    /// started.
    pub fn state(&self) -> u64 {
        self.current_id()
    }

    pub fn mark_saved_at(&mut self, state: u64) {
        self.saved = Some(state);
    }

    #[cfg(test)]
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    #[cfg(test)]
    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    /// Records an applied change. Consecutive typing and deletions are merged into the last step.
    /// Redo steps are cleared.
    pub fn record(
        &mut self,
        kind: StepKind,
        changes: Vec<Change>,
        before: (usize, usize),
        after: (usize, usize),
    ) {
        if changes.is_empty() {
            return;
        }
        self.bytes -= self.redo.iter().map(Step::bytes).sum::<usize>();
        self.redo.clear();
        let merged = self.open
            && self
                .undo
                .back_mut()
                .is_some_and(|last| last.kind == kind && merge(last, kind, &changes));
        if merged {
            let last = self.undo.back_mut().expect("there is a step to merge into");
            last.after = after;
            self.bytes += changes.iter().map(Change::bytes).sum::<usize>();
        } else {
            let step = Step {
                id: self.next_id,
                kind,
                changes,
                before,
                after,
            };
            self.next_id += 1;
            self.bytes += step.bytes();
            self.undo.push_back(step);
        }
        self.open = kind.groups();
        self.trim();
    }

    /// Drops the amount over `limit`, from the oldest step. The last step is never dropped.
    fn trim(&mut self) {
        while self.bytes > self.limit && self.undo.len() > 1 {
            let Some(dropped) = self.undo.pop_front() else {
                return;
            };
            self.bytes -= dropped.bytes();
            if self.saved == Some(dropped.id) || self.saved == Some(self.base) {
                self.saved = None;
            }
            self.base = dropped.id;
        }
    }

    /// Merges the last two steps (deleting the selection and inserting at that position) into one
    /// replacement step. Does nothing unless the two steps are one deletion and one insertion at
    /// its start.
    pub fn join_last_two(&mut self) {
        let len = self.undo.len();
        if len < 2 {
            return;
        }
        let (first, second) = (&self.undo[len - 2], &self.undo[len - 1]);
        let ([deletion], [insertion]) = (first.changes.as_slice(), second.changes.as_slice())
        else {
            return;
        };
        if !deletion.new.is_empty()
            || !insertion.old.is_empty()
            || insertion.range != (deletion.range.start..deletion.range.start)
        {
            return;
        }
        let change = Change {
            range: deletion.range.clone(),
            old: deletion.old.clone(),
            new: insertion.new.clone(),
        };
        let (before, after, dropped, id) = (first.before, second.after, first.id, second.id);
        self.undo.pop_back();
        self.undo.pop_back();
        let joined = Step {
            id,
            kind: StepKind::Other,
            changes: vec![change],
            before,
            after,
        };
        self.undo.push_back(joined);
        if self.saved == Some(dropped) {
            self.saved = None;
        }
        self.recount();
    }

    fn recount(&mut self) {
        self.bytes = self.undo.iter().chain(&self.redo).map(Step::bytes).sum();
    }

    pub fn pop_undo(&mut self) -> Option<Step> {
        let step = self.undo.pop_back()?;
        self.bytes -= step.bytes();
        self.open = false;
        Some(step)
    }

    pub fn push_redo(&mut self, step: Step) {
        self.bytes += step.bytes();
        self.redo.push(step);
    }

    pub fn pop_redo(&mut self) -> Option<Step> {
        let step = self.redo.pop()?;
        self.bytes -= step.bytes();
        self.open = false;
        Some(step)
    }

    pub fn push_undo(&mut self, step: Step) {
        self.bytes += step.bytes();
        self.undo.push_back(step);
        self.trim();
    }
}

/// If `next` (one change of `kind`) continues `last`, merges it into `last` and returns true.
fn merge(last: &mut Step, kind: StepKind, next: &[Change]) -> bool {
    let ([prev], [next]) = (last.changes.as_mut_slice(), next) else {
        return false;
    };
    match kind {
        StepKind::Typing => {
            let continues = next.range.is_empty()
                && next.range.start == prev.range.start + prev.new.len()
                && !starts_new_word(&prev.new, &next.new);
            if continues {
                prev.new.push_str(&next.new);
            }
            continues
        }
        StepKind::Deleting if prev.new.is_empty() && next.new.is_empty() => {
            if next.range.is_empty() {
                false
            } else if next.range.end == prev.range.start {
                prev.old.insert_str(0, &next.old);
                prev.range.start = next.range.start;
                true
            } else if next.range.start == prev.range.start {
                prev.old.push_str(&next.old);
                prev.range.end += next.range.len();
                true
            } else {
                false
            }
        }
        StepKind::Deleting | StepKind::Other | StepKind::Reload => false,
    }
}

fn starts_new_word(typed: &str, next: &str) -> bool {
    typed.chars().last().is_some_and(|c| !c.is_whitespace())
        && next.chars().next().is_some_and(char::is_whitespace)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert(at: usize, text: &str) -> Vec<Change> {
        vec![Change {
            range: at..at,
            old: String::new(),
            new: text.to_owned(),
        }]
    }

    fn remove(range: Range<usize>, text: &str) -> Vec<Change> {
        vec![Change {
            range,
            old: text.to_owned(),
            new: String::new(),
        }]
    }

    fn type_chars(history: &mut History, start: usize, text: &str) {
        for (index, c) in text.char_indices() {
            let at = start + index;
            history.record(
                StepKind::Typing,
                insert(at, &c.to_string()),
                (at, at),
                (at + 1, at + 1),
            );
        }
    }

    // Summary: A deletion of the selection and an insertion at that position merge into one
    // replacement step, with the before cursor ahead of the deletion and the after cursor past the
    // insertion.
    #[test]
    fn join_last_two_makes_one_replacement_step() {
        // Arrange: From the state with range 1..3 selected, record a deletion and an insertion at
        // that position.
        let mut history = History::default();
        history.record(StepKind::Other, remove(1..3, "bc"), (1, 3), (1, 1));
        history.record(StepKind::Other, insert(1, "X"), (1, 1), (2, 2));

        // Act: Merge the two steps.
        history.join_last_two();

        // Assert: It is one step replacing "bc" with "X", and the cursor is before the deletion and
        // after the insertion.
        assert_eq!(history.undo_len(), 1);
        let step = history.pop_undo().unwrap();
        assert_eq!(
            step.changes,
            [Change {
                range: 1..3,
                old: "bc".to_owned(),
                new: "X".to_owned(),
            }]
        );
        assert_eq!((step.before, step.after), ((1, 3), (2, 2)));
    }

    // Summary: Characters typed in a row merge into one step, whose before cursor is the first
    // position and whose after cursor is the last position.
    #[test]
    fn consecutive_typing_is_one_step() {
        // Arrange: An empty history.
        let mut history = History::default();

        // Act: Type three characters in a row.
        type_chars(&mut history, 0, "abc");

        // Assert: It is one step inserting "abc", and the cursor goes from 0 to 3.
        assert_eq!(history.undo_len(), 1);
        let step = history.pop_undo().unwrap();
        assert_eq!(step.changes, insert(0, "abc"));
        assert_eq!((step.before, step.after), ((0, 0), (3, 3)));
    }

    // Summary: If the typing position does not continue from the end of the last step, it becomes a
    // separate step.
    #[test]
    fn typing_away_from_the_last_step_starts_a_new_one() {
        // Arrange: A history in which "ab" was typed.
        let mut history = History::default();
        type_chars(&mut history, 0, "ab");

        // Act: Type one character at the distant position 5.
        type_chars(&mut history, 5, "c");

        // Assert: There are two steps.
        assert_eq!(history.undo_len(), 2);
    }

    // Summary: Typing a blank after a non-blank character makes a separate step, and characters
    // after the blank merge into that step.
    #[test]
    fn typing_a_space_after_a_word_starts_a_new_step() {
        // Arrange: An empty history.
        let mut history = History::default();

        // Act: Type "ab cd" in a row.
        type_chars(&mut history, 0, "ab cd");

        // Assert: There are two steps, "ab" and " cd".
        assert_eq!(history.undo_len(), 2);
        let last = history.pop_undo().unwrap();
        assert_eq!(last.changes, insert(2, " cd"));
    }

    // Summary: After `close` from a cursor move or the like, typing that continues is still a
    // separate step.
    #[test]
    fn closing_splits_typing() {
        // Arrange: A history in which "ab" was typed.
        let mut history = History::default();
        type_chars(&mut history, 0, "ab");

        // Act: Close, then type at the continuing position.
        history.close();
        type_chars(&mut history, 2, "c");

        // Assert: There are two steps.
        assert_eq!(history.undo_len(), 2);
    }

    // Summary: When the kind changes, such as typing then deleting, it becomes a separate step.
    #[test]
    fn changing_the_kind_starts_a_new_step() {
        // Arrange: A history in which "ab" was typed.
        let mut history = History::default();
        type_chars(&mut history, 0, "ab");

        // Act: Delete "b" with Backspace right after.
        history.record(StepKind::Deleting, remove(1..2, "b"), (2, 2), (1, 1));

        // Assert: There are two steps.
        assert_eq!(history.undo_len(), 2);
    }

    // Summary: `Other` changes such as Enter and paste stay one step each, even in a row.
    #[test]
    fn other_steps_never_merge() {
        // Arrange: An empty history.
        let mut history = History::default();

        // Act: Record `Other` twice at the continuing position.
        history.record(StepKind::Other, insert(0, "a"), (0, 0), (1, 1));
        history.record(StepKind::Other, insert(1, "b"), (1, 1), (2, 2));

        // Assert: There are two steps.
        assert_eq!(history.undo_len(), 2);
    }

    // Summary: Consecutive Backspaces merge into one step, and consecutive Deletes merge into one
    // step.
    #[test]
    fn consecutive_deletions_are_one_step() {
        // Arrange: An empty history.
        let mut history = History::default();

        // Act: Delete two characters from the end of "abc" with Backspace.
        history.record(StepKind::Deleting, remove(2..3, "c"), (3, 3), (2, 2));
        history.record(StepKind::Deleting, remove(1..2, "b"), (2, 2), (1, 1));

        // Assert: It is one step deleting "bc" (1..3).
        assert_eq!(history.undo_len(), 1);
        let step = history.pop_undo().unwrap();
        assert_eq!(step.changes, remove(1..3, "bc"));
        assert_eq!((step.before, step.after), ((3, 3), (1, 1)));

        // Act: Record a Delete at the same position twice.
        let mut history = History::default();
        history.record(StepKind::Deleting, remove(1..2, "b"), (1, 1), (1, 1));
        history.record(StepKind::Deleting, remove(1..2, "c"), (1, 1), (1, 1));

        // Assert: It is one step deleting "bc" (1..3).
        assert_eq!(history.undo_len(), 1);
        assert_eq!(history.pop_undo().unwrap().changes, remove(1..3, "bc"));
    }

    // Summary: Deletions at distant positions are separate steps, even in a row.
    #[test]
    fn deleting_somewhere_else_starts_a_new_step() {
        // Arrange: A history in which one character was deleted.
        let mut history = History::default();
        history.record(StepKind::Deleting, remove(5..6, "x"), (6, 6), (5, 5));

        // Act: Delete at a distant position.
        history.record(StepKind::Deleting, remove(1..2, "y"), (2, 2), (1, 1));

        // Assert: There are two steps.
        assert_eq!(history.undo_len(), 2);
    }

    // Summary: Adding a new step clears the redo steps.
    #[test]
    fn recording_clears_the_redo_steps() {
        // Arrange: A history in which one step was undone and moved to redo.
        let mut history = History::default();
        history.record(StepKind::Other, insert(0, "a"), (0, 0), (1, 1));
        let step = history.pop_undo().unwrap();
        history.push_redo(step);
        assert_eq!(history.redo_len(), 1);

        // Act: Record a new step.
        history.record(StepKind::Other, insert(0, "b"), (0, 0), (1, 1));

        // Assert: There are no redo steps.
        assert_eq!(history.redo_len(), 0);
    }

    // Summary: Returning to the saved state is no longer unsaved, while edits after the save and
    // undoing before the save become unsaved.
    #[test]
    fn dirty_means_the_state_differs_from_the_saved_one() {
        // Arrange: A history just after loading is not unsaved.
        let mut history = History::default();
        assert!(!history.is_dirty());

        // Act: Edit.
        history.record(StepKind::Other, insert(0, "a"), (0, 0), (1, 1));

        // Assert: It becomes unsaved.
        assert!(history.is_dirty());

        // Act: Save, edit one more step, and undo.
        history.mark_saved();
        assert!(!history.is_dirty());
        history.record(StepKind::Other, insert(1, "b"), (1, 1), (2, 2));
        assert!(history.is_dirty());
        let step = history.pop_undo().unwrap();
        history.push_redo(step);

        // Assert: It returns to the saved state and is not unsaved.
        assert!(!history.is_dirty());

        // Act: Undo to before the save.
        let step = history.pop_undo().unwrap();
        history.push_redo(step);

        // Assert: It becomes unsaved.
        assert!(history.is_dirty());
    }

    // Summary: If the state at the start of a save is recorded and the save finishes, edits made in
    // between stay unsaved.
    #[test]
    fn edits_during_a_save_stay_dirty() {
        // Arrange: Edit one step, and keep the state at the start of the save.
        let mut history = History::default();
        history.record(StepKind::Other, insert(0, "a"), (0, 0), (1, 1));
        let state = history.state();

        // Act: Edit during the save, and finish the save afterward.
        history.record(StepKind::Other, insert(1, "b"), (1, 1), (2, 2));
        history.mark_saved_at(state);

        // Assert: It is unsaved because of the edit after the save.
        assert!(history.is_dirty());
    }

    // Summary: When the size exceeds the limit, the oldest steps are dropped, and the last step
    // stays even if it exceeds the limit.
    #[test]
    fn oldest_steps_are_dropped_over_the_limit_but_the_last_one_stays() {
        // Arrange: A history with a limit of 10 bytes.
        let mut history = History::with_limit(10);

        // Act: Record three steps of 4 bytes.
        for index in 0..3 {
            history.record(StepKind::Other, insert(index, "abcd"), (0, 0), (0, 0));
        }

        // Assert: The oldest step is dropped, leaving two steps.
        assert_eq!(history.undo_len(), 2);

        // Act: Record a step larger than the limit.
        history.record(StepKind::Other, insert(0, "0123456789abc"), (0, 0), (0, 0));

        // Assert: Only that one step remains.
        assert_eq!(history.undo_len(), 1);
        assert_eq!(
            history.pop_undo().unwrap().changes,
            insert(0, "0123456789abc")
        );
    }

    // Summary: If the saved state's step is dropped, it stays unsaved no matter how far undo goes.
    #[test]
    fn dropping_the_saved_step_keeps_the_history_dirty() {
        // Arrange: A history with a limit of 10 bytes, where the first step is recorded and saved.
        let mut history = History::with_limit(10);
        history.record(StepKind::Other, insert(0, "abcd"), (0, 0), (0, 0));
        history.mark_saved();

        // Act: Add steps so that the saved step is dropped.
        history.record(StepKind::Other, insert(0, "efgh"), (0, 0), (0, 0));
        history.record(StepKind::Other, insert(0, "ijkl"), (0, 0), (0, 0));
        assert_eq!(history.undo_len(), 2);

        // Assert: It is unsaved now, and still unsaved after undoing all the remaining steps.
        assert!(history.is_dirty());
        while let Some(step) = history.pop_undo() {
            history.push_redo(step);
            assert!(history.is_dirty());
        }
    }

    // Summary: Even after the saved state's step is dropped, saving again afterward makes it not
    // unsaved.
    #[test]
    fn saving_again_after_dropping_makes_it_clean() {
        // Arrange: A history in which the saved step was dropped.
        let mut history = History::with_limit(10);
        history.record(StepKind::Other, insert(0, "abcd"), (0, 0), (0, 0));
        history.mark_saved();
        history.record(StepKind::Other, insert(0, "efgh"), (0, 0), (0, 0));
        history.record(StepKind::Other, insert(0, "ijkl"), (0, 0), (0, 0));

        // Act: Save.
        history.mark_saved();

        // Assert: It is not unsaved.
        assert!(!history.is_dirty());
    }
}
