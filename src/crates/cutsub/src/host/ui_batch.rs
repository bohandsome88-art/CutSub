// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Concat contributors

//! FIFO completion batches with only one pending event-loop delivery.

use std::collections::VecDeque;
use std::sync::Mutex;

pub(crate) struct UiBatch<T> {
    state: Mutex<(VecDeque<T>, bool)>,
}

impl<T> Default for UiBatch<T> {
    fn default() -> Self {
        Self {
            state: Mutex::new((VecDeque::new(), false)),
        }
    }
}

impl<T> UiBatch<T> {
    /// True only for the producer that must schedule the next delivery.
    pub(crate) fn offer(&self, value: T) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.0.push_back(value);
        if state.1 {
            false
        } else {
            state.1 = true;
            true
        }
    }

    /// At most `limit` results, and whether this delivery must schedule another.
    /// Clearing the pending flag while holding the same lock as offer prevents
    /// a result arriving during application from losing its wake-up.
    pub(crate) fn take(&self, limit: usize) -> (Vec<T>, bool) {
        assert!(limit > 0);
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let count = limit.min(state.0.len());
        let batch = state.0.drain(..count).collect();
        state.1 = !state.0.is_empty();
        (batch, state.1)
    }
}

#[cfg(test)]
mod tests {
    use super::UiBatch;
    use std::sync::{Arc, Barrier};

    #[test]
    fn opening_1216_media_keeps_every_result_with_only_32_per_ui_turn() {
        let queue = UiBatch::default();
        let mut scheduled = 0;
        for id in 0..1216 {
            scheduled += usize::from(queue.offer(id));
        }
        assert_eq!(scheduled, 1);
        let mut received = Vec::new();
        let mut turns = 0;
        loop {
            let (batch, again) = queue.take(32);
            assert!(!batch.is_empty() && batch.len() <= 32);
            received.extend(batch);
            turns += 1;
            if !again {
                break;
            }
        }
        assert_eq!(turns, 38);
        assert_eq!(received, (0..1216).collect::<Vec<_>>());
        assert!(queue.offer(1216));
        assert_eq!(queue.take(32), (vec![1216], false));
    }

    #[test]
    fn an_arrival_during_delivery_has_exactly_one_followup() {
        let queue = UiBatch::default();
        for id in 0..33 {
            queue.offer(id);
        }
        let (first, again) = queue.take(32);
        assert_eq!(first, (0..32).collect::<Vec<_>>());
        assert!(again);
        assert!(!queue.offer(33), "remaining result already has a delivery");
        assert_eq!(queue.take(32), (vec![32, 33], false));
        assert!(queue.offer(34), "a drained queue starts a fresh delivery");
        assert!(!queue.offer(35));
        assert_eq!(queue.take(32), (vec![34, 35], false));
    }

    #[test]
    fn concurrent_artwork_workers_lose_no_results_or_per_worker_order() {
        let queue = Arc::new(UiBatch::default());
        let barrier = Arc::new(Barrier::new(8));
        let threads: Vec<_> = (0..8)
            .map(|worker| {
                let queue = Arc::clone(&queue);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    (0..152).filter(|id| queue.offer((worker, *id))).count()
                })
            })
            .collect();
        let scheduled: usize = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .sum();
        assert_eq!(scheduled, 1);
        let mut received = Vec::new();
        loop {
            let (batch, again) = queue.take(32);
            received.extend(batch);
            if !again {
                break;
            }
        }
        assert_eq!(received.len(), 1216);
        for worker in 0..8 {
            let ids: Vec<_> = received
                .iter()
                .filter_map(|(w, id)| (*w == worker).then_some(*id))
                .collect();
            assert_eq!(ids, (0..152).collect::<Vec<_>>());
        }
    }
}
