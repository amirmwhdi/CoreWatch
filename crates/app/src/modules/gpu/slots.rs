//! Which graphics page belongs to which card. Pages have fixed ids, for the
//! saved start page and the links to them; a card keeps its page for as long
//! as it is there, whatever other cards come and go.

/// Page ids of the graphics pages. Eight cards get a page each; more are on
/// the overview.
pub(super) const PAGE_IDS: [&str; 8] = [
    "gpu", "gpu-1", "gpu-2", "gpu-3", "gpu-4", "gpu-5", "gpu-6", "gpu-7",
];

/// Snapshots without a card before its page goes: a driver that resets its
/// card takes it away for a moment.
const GONE_AFTER: u32 = 3;

struct Slot {
    page: &'static str,
    card: String,
    /// Snapshots in a row without the card.
    missing: u32,
}

#[derive(Default)]
pub(super) struct Slots(Vec<Slot>);

#[derive(Debug, Default, PartialEq)]
pub(super) struct Changes {
    /// (page id, card id)
    pub(super) added: Vec<(&'static str, String)>,
    pub(super) removed: Vec<&'static str>,
}

impl Slots {
    /// Take in the cards there are now. The page `open` on screen stays,
    /// without its card, until the user leaves it.
    pub(super) fn update(&mut self, cards: &[&str], open: Option<&str>) -> Changes {
        let mut changes = Changes::default();
        self.0.retain_mut(|slot| {
            if cards.contains(&slot.card.as_str()) {
                slot.missing = 0;
                return true;
            }
            slot.missing = slot.missing.saturating_add(1);
            let keep = slot.missing < GONE_AFTER || open == Some(slot.page);
            if !keep {
                changes.removed.push(slot.page);
            }
            keep
        });
        for card in cards {
            if self.page_of(card).is_some() {
                continue;
            }
            // Not a page that goes in this very step: its id is still taken.
            let free = PAGE_IDS.iter().find(|page| {
                !self.0.iter().any(|slot| slot.page == **page) && !changes.removed.contains(page)
            });
            if let Some(page) = free {
                self.0.push(Slot {
                    page,
                    card: (*card).to_owned(),
                    missing: 0,
                });
                changes.added.push((page, (*card).to_owned()));
            }
        }
        changes
    }

    pub(super) fn page_of(&self, card: &str) -> Option<&'static str> {
        self.0.iter().find(|s| s.card == card).map(|s| s.page)
    }

    pub(super) fn first(&self) -> Option<&'static str> {
        self.0.first().map(|s| s.page)
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_keeps_its_page_when_another_comes_first() {
        let mut slots = Slots::default();
        slots.update(&["igpu"], None);
        assert_eq!(slots.page_of("igpu"), Some("gpu"));
        // An eGPU sorts before the integrated card.
        let changes = slots.update(&["egpu", "igpu"], None);
        assert_eq!(changes.added, [("gpu-1", "egpu".to_owned())]);
        assert_eq!(slots.page_of("igpu"), Some("gpu"));
        assert_eq!(slots.page_of("egpu"), Some("gpu-1"));
    }

    #[test]
    fn the_page_of_a_card_that_is_gone_goes_once_nobody_looks() {
        let mut slots = Slots::default();
        slots.update(&["a", "b"], None);
        // Away for a moment: a driver reset.
        assert_eq!(slots.update(&["a"], None), Changes::default());
        assert_eq!(slots.update(&["a", "b"], None), Changes::default());
        for _ in 0..5 {
            let changes = slots.update(&["a"], Some("gpu-1"));
            assert_eq!(changes, Changes::default(), "still open");
        }
        assert_eq!(slots.update(&["a"], Some("cpu")).removed, ["gpu-1"]);
        assert_eq!(slots.page_of("b"), None);
        assert_eq!(slots.len(), 1);
        // Plugged in again.
        assert_eq!(slots.update(&["a", "b"], None).added.len(), 1);
    }

    #[test]
    fn a_ninth_card_has_no_page() {
        let cards: Vec<String> = (0..9).map(|i| i.to_string()).collect();
        let cards: Vec<&str> = cards.iter().map(String::as_str).collect();
        let mut slots = Slots::default();
        assert_eq!(slots.update(&cards, None).added.len(), 8);
        assert_eq!(slots.page_of("8"), None);
    }
}
