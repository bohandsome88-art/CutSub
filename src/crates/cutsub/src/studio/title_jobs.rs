// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah and Concat contributors

//! Which preview painting a completion belongs to, without owning the document.

use std::collections::HashSet;

pub(super) struct PaintRequest {
    pub id: u64,
    pub keys: Vec<u64>,
}

#[derive(Default)]
struct Slot {
    tried: HashSet<u64>,
    wanted: Vec<u64>,
    active: Option<PaintRequest>,
}

#[derive(Default)]
pub(super) struct TitleJobs {
    scope: Option<(u64, u64)>,
    next: u64,
    slots: [Slot; 2],
}

impl TitleJobs {
    pub fn plan(
        &mut self,
        epoch: u64,
        generation: u64,
        visible: &[u64],
        missing: &[u64],
    ) -> [Option<PaintRequest>; 2] {
        let changed = self.scope != Some((epoch, generation));
        if changed {
            self.scope = Some((epoch, generation));
        }
        let background: Vec<_> = missing
            .iter()
            .copied()
            .filter(|key| !visible.contains(key))
            .collect();
        let wanted = [visible, background.as_slice()];
        std::array::from_fn(|lane| {
            let slot = &mut self.slots[lane];
            let replace = changed || (lane == 0 && slot.wanted != wanted[lane]);
            let mut cancel = false;
            if replace {
                if let Some(old) = slot.active.take() {
                    cancel = true;
                    for key in old.keys {
                        slot.tried.remove(&key);
                    }
                }
            }
            if changed {
                slot.tried.clear();
            }
            slot.wanted = wanted[lane].to_vec();
            if slot.active.is_some() {
                return None;
            }
            let keys: Vec<_> = wanted[lane]
                .iter()
                .copied()
                .filter(|key| !slot.tried.contains(key))
                .collect();
            if keys.is_empty() && !cancel {
                return None;
            }
            self.next += 1;
            let id = self.next;
            if !keys.is_empty() {
                slot.tried.extend(&keys);
                slot.active = Some(PaintRequest {
                    id,
                    keys: keys.clone(),
                });
            }
            Some(PaintRequest { id, keys })
        })
    }

    /// A failed painting consumes its attempt; cancellation leaves it retryable.
    pub fn finish_current(
        &mut self,
        lane: usize,
        id: u64,
        scope: (u64, u64),
        consumed: bool,
    ) -> bool {
        self.scope == Some(scope) && self.finish(lane, id, consumed)
    }

    pub fn finish(&mut self, lane: usize, id: u64, consumed: bool) -> bool {
        let slot = &mut self.slots[lane];
        if slot.active.as_ref().is_none_or(|active| active.id != id) {
            return false;
        }
        let active = slot.active.take().expect("checked");
        if !consumed {
            for key in active.keys {
                slot.tried.remove(&key);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_work_replaces_itself_without_restarting_the_background() {
        let mut jobs = TitleJobs::default();
        let first = jobs.plan(1, 10, &[20], &[10, 20, 30]);
        let visible = first[0].as_ref().unwrap();
        let background = first[1].as_ref().unwrap();
        assert_eq!(visible.keys, vec![20]);
        assert_eq!(background.keys, vec![10, 30]);
        let next = jobs.plan(1, 10, &[30], &[10, 20, 30]);
        assert_eq!(next[0].as_ref().unwrap().keys, vec![30]);
        assert!(next[1].is_none());
        assert!(!jobs.finish(0, visible.id, false));
        assert!(jobs.finish(1, background.id, true));
    }

    #[test]
    fn old_project_and_pixel_generation_cannot_finish_a_new_request() {
        let mut jobs = TitleJobs::default();
        let old = jobs.plan(1, 10, &[7], &[7]);
        let old_id = old[0].as_ref().unwrap().id;
        let fresh = jobs.plan(2, 10, &[7], &[7]);
        let new_id = fresh[0].as_ref().unwrap().id;
        assert!(!jobs.finish(0, old_id, true));
        assert!(jobs.finish(0, new_id, true));
        assert!(jobs.plan(2, 10, &[7], &[7])[0].is_none());
        assert!(jobs.plan(2, 11, &[7], &[7])[0].is_some());
    }

    #[test]
    fn failed_attempt_is_not_repeated_but_a_cancelled_request_can_be_retried() {
        let mut jobs = TitleJobs::default();
        let first = jobs.plan(1, 1, &[7], &[7]);
        let id = first[0].as_ref().unwrap().id;
        assert!(jobs.finish(0, id, true));
        assert!(jobs.plan(1, 1, &[7], &[7])[0].is_none());
        let fresh = jobs.plan(1, 2, &[7], &[7]);
        assert!(jobs.finish(0, fresh[0].as_ref().unwrap().id, false));
        assert!(jobs.plan(1, 2, &[7], &[7])[0].is_some());
    }

    #[test]
    fn a_busy_monitor_cannot_accept_pixels_for_a_document_that_changed() {
        let mut jobs = TitleJobs::default();
        let old = jobs.plan(1, 10, &[7], &[7]);
        assert!(!jobs.finish_current(0, old[0].as_ref().unwrap().id, (1, 11), true));
        assert!(jobs.plan(1, 11, &[8], &[8])[0].is_some());
    }
}
